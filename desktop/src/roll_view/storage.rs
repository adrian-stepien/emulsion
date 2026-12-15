use super::*;
use anyhow::{Context, Result, ensure};
use image::{ImageEncoder, codecs::png::PngEncoder};
use std::{fs, io::Write};
use tempfile::NamedTempFile;

const INDEX: &str = "index.json";

#[derive(Default)]
pub(super) struct Library {
    pub dir: PathBuf,
    pub output_mode: Option<Output>,
    pub strips: Vec<Strip>,
    revision: u64,
    pub dirty: bool,
    pub error: Option<String>,
    pub thumbnails: HashMap<String, TextureHandle>,
    pub large: Option<(String, TextureHandle)>,
}

#[derive(Serialize, Deserialize)]
struct Index {
    version: u8,
    revision: u64,
    strips: Vec<Strip>,
}

pub(super) fn valid_output(path: &Path) -> bool {
    path.components().count() <= 2
        && path.components().all(|c| matches!(c, Component::Normal(_)))
        && path.extension().is_some_and(|e| {
            ["dng", "tif", "tiff"]
                .iter()
                .any(|s| e.eq_ignore_ascii_case(s))
        })
}

fn valid_name(name: &str) -> bool {
    name.strip_prefix("frame-")
        .and_then(|s| s.strip_suffix(".png"))
        .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn read_index(dir: &Path) -> Result<Option<Index>> {
    let path = dir.join(INDEX);
    if !path.try_exists()? {
        return Ok(None);
    }
    ensure!(
        fs::metadata(&path)?.len() <= 32 << 20,
        "Roll index too large"
    );
    let index: Index = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(index.version == 1, "Unsupported roll view version");
    Ok(Some(index))
}

impl Library {
    pub fn load(dir: PathBuf) -> Self {
        let output_mode = dir
            .parent()
            .and_then(|root| project::Project::read(root).ok().flatten())
            .map(|p| p.output);
        let mut library = Self {
            dir,
            output_mode,
            ..Default::default()
        };
        if let Err(e) = library.read() {
            library.error = Some(format!("Could not open roll previews. {e}"));
        }
        library
    }

    fn read(&mut self) -> Result<()> {
        ensure!(
            !self.dir.is_symlink(),
            "Preview directory is a symbolic link"
        );
        let Some(index) = read_index(&self.dir)? else {
            return Ok(());
        };
        for strip in &index.strips {
            ensure!(!strip.frames.is_empty(), "Empty strip");
            for f in &strip.frames {
                let job = &f.job;
                ensure!(
                    job.settings.dpi > 0
                        && matches!(job.settings.samples, 1 | 2 | 4 | 8 | 16)
                        && job
                            .crop
                            .iter()
                            .chain(job.focus.iter())
                            .flatten()
                            .all(|x| (0.0..=1.0).contains(x))
                        && (0..2).all(|i| job.crop[1][i] > job.crop[0][i])
                        && (f.signature.is_empty() || f.signature.len() == recognition::CELLS)
                        && f.paths().all(valid_name)
                        && f.master.iter().chain(&f.saved).all(|p| valid_output(p)),
                    "Invalid frame in roll index"
                );
            }
        }
        self.strips = index.strips;
        self.revision = index.revision;
        Ok(())
    }

    pub fn flush(&mut self) {
        if !self.dirty || self.dir.as_os_str().is_empty() || self.error.is_some() {
            return;
        }
        if let Err(e) = self.write() {
            self.error = Some(format!("Roll edits could not be saved. {e}"));
        }
    }

    fn write(&mut self) -> Result<()> {
        self.prepare()?;
        let old = read_index(&self.dir)?;
        ensure!(
            old.as_ref().map_or(0, |idx| idx.revision) == self.revision,
            "Roll changed in another window. Reopen it to continue."
        );
        let mut file = NamedTempFile::new_in(&self.dir)?;
        let revision = self
            .revision
            .checked_add(1)
            .context("Invalid roll revision")?;
        let data = Index {
            version: 1,
            revision,
            strips: self.strips.clone(),
        };
        file.write_all(&serde_json::to_vec(&data)?)?;
        file.persist(self.dir.join(INDEX))?;
        // Retire only the images that this successful write superseded.
        if let Some(old) = old {
            let current = self
                .strips
                .iter()
                .flat_map(|s| &s.frames)
                .flat_map(FrameRecord::paths)
                .collect::<HashSet<_>>();
            for name in old
                .strips
                .iter()
                .flat_map(|s| &s.frames)
                .flat_map(FrameRecord::paths)
            {
                if valid_name(name) && !current.contains(name) {
                    self.thumbnails.remove(name);
                    let _ = fs::remove_file(self.dir.join(name));
                }
            }
        }
        self.revision = revision;
        self.dirty = false;
        Ok(())
    }

    fn prepare(&self) -> Result<()> {
        ensure!(
            self.dir.parent().is_some_and(Path::is_dir),
            "Roll folder unavailable"
        );
        if !self.dir.try_exists()? {
            fs::create_dir(&self.dir)?;
        }
        ensure!(
            !self.dir.is_symlink(),
            "Preview directory is a symbolic link"
        );
        Ok(())
    }

    // Immutable images first, then atomically replace the small index. A
    // failed preview must never replace the last readable copy.
    pub fn save_image(&self, image: &egui::ColorImage) -> Result<String> {
        self.prepare()?;
        let mut file = tempfile::Builder::new()
            .prefix("frame-")
            .rand_bytes(16)
            .suffix(".png")
            .tempfile_in(&self.dir)?;
        let [w, h] = image.resolution();
        let bytes = image
            .pixels()
            .iter()
            .flat_map(|p| [p.r(), p.g(), p.b()])
            .collect::<Vec<_>>();
        PngEncoder::new(&mut file).write_image(
            &bytes,
            w as u32,
            h as u32,
            image::ExtendedColorType::Rgb8,
        )?;
        let (_, path) = file.keep()?;
        Ok(path.file_name().unwrap().to_string_lossy().into_owned())
    }

    pub fn texture(
        &mut self,
        ctx: &egui::Context,
        name: &str,
        large: bool,
    ) -> Option<TextureHandle> {
        if let Some(tex) = self.thumbnails.get(name) {
            return Some(tex.clone());
        }
        if let Some((key, tex)) = &self.large
            && key == name
        {
            return Some(tex.clone());
        }
        if !valid_name(name) || self.dir.join(name).is_symlink() {
            return None;
        }
        let mut reader = image::ImageReader::open(self.dir.join(name)).ok()?;
        reader.set_format(image::ImageFormat::Png);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(if large { 10000 } else { 2048 });
        limits.max_image_height = limits.max_image_width;
        limits.max_alloc = Some(if large { 192 << 20 } else { 16 << 20 });
        reader.limits(limits);
        let image = reader.decode().ok()?.into_rgb8();
        let size = [image.width() as usize, image.height() as usize];
        let tex = ctx.load_texture(
            name,
            egui::ColorImage::from_rgb(size, image.as_raw()),
            TextureOptions::LINEAR,
        );
        if large {
            self.large = Some((name.into(), tex.clone()));
        } else {
            self.thumbnails.insert(name.into(), tex.clone());
        }
        Some(tex)
    }

    pub fn local_file(&self, path: &Path) -> Option<PathBuf> {
        let root = self.dir.parent()?.canonicalize().ok()?;
        let file = root.join(path).canonicalize().ok()?;
        (file.starts_with(&root) && file.is_file() && valid_output(file.strip_prefix(root).ok()?))
            .then_some(file)
    }

    pub fn output(&self, frame: &FrameRecord) -> Option<PathBuf> {
        frame
            .master
            .iter()
            .chain(&frame.saved)
            .find_map(|p| self.local_file(p))
    }
}
