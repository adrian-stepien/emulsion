//! File layout shared by capture, review and TIFF recovery.
use crate::scanner::Output;
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

const DNG: &str = "DNG";
const TIFF: &str = "TIFF";

/// The layout is frozen when a queue starts. Once a DNG exists, its
/// own path determines where to recover or update its TIFF.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    #[default]
    Split,
    Flat,
}

impl Layout {
    fn dir(self, folder: &Path, kind: &str) -> PathBuf {
        match self {
            Self::Split => folder.join(kind),
            Self::Flat => folder.to_owned(),
        }
    }

    pub fn master(self, folder: &Path, filename: &str) -> PathBuf {
        self.dir(folder, DNG).join(filename)
    }
}

fn named(folder: &Path, name: &str) -> bool {
    folder
        .file_name()
        .is_some_and(|s| s.eq_ignore_ascii_case(name))
}

/// Selecting either output directory should never result in DNG/DNG.
pub fn root(folder: &Path) -> &Path {
    if (named(folder, DNG) || named(folder, TIFF))
        && let Some(parent) = folder.parent().filter(|p| !p.as_os_str().is_empty())
    {
        return parent;
    }
    folder
}

pub fn master_dir(folder: &Path) -> PathBuf {
    folder.join(DNG)
}

/// Directory listing and the next-name preview must stay read-only.
pub fn entries(folder: &Path, mut visit: impl FnMut(fs::DirEntry) -> Result<()>) -> Result<()> {
    for dir in [folder.to_owned(), master_dir(folder), folder.join(TIFF)] {
        let entries = match fs::read_dir(&dir) {
            Err(e)
                if dir != folder
                    && matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                continue;
            }
            result => result.with_context(|| format!("Cannot read folder: {}", dir.display()))?,
        };
        for entry in entries {
            visit(entry?)?;
        }
    }
    Ok(())
}

fn create_dir(dir: &Path) -> Result<()> {
    match fs::create_dir(dir) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists && dir.is_dir() => Ok(()),
        result => {
            result.with_context(|| format!("Cannot write to output folder: {}", dir.display()))
        }
    }
}

/// Check the real output directories before the first exposure. Never recreate
/// a missing roll root (for instance, a disconnected external drive).
pub fn prepare(folder: &Path, output: Output, layout: Layout) -> Result<()> {
    ensure!(
        folder.is_dir(),
        "Cannot write to output folder: {}",
        folder.display()
    );
    for (name, needed) in [
        (DNG, output != Output::TiffOnly),
        (TIFF, output != Output::MasterOnly),
    ] {
        if needed {
            let dir = layout.dir(folder, name);
            if layout == Layout::Split {
                create_dir(&dir)?;
            }
            tempfile::NamedTempFile::new_in(&dir)
                .and_then(tempfile::NamedTempFile::close)
                .with_context(|| format!("Cannot write to output folder: {}", dir.display()))?;
            if layout == Layout::Flat {
                break;
            }
        }
    }
    Ok(())
}

pub fn tiff_path(master: &Path) -> PathBuf {
    if let Some(dir) = master.parent().filter(|p| named(p, DNG))
        && let Some(parent) = dir.parent()
        && let Some(name) = master.file_name()
    {
        return parent.join(TIFF).join(name).with_extension("tiff");
    }
    master.with_extension("tiff")
}

/// Older rolls may still have a TIFF next to the master. Resolve those files
/// before proposing an export, including the short .tif extension.
pub fn matching_tiff(master: &Path) -> Result<PathBuf> {
    let target = tiff_path(master);
    let adjacent = master.with_extension("tiff");
    for base in std::iter::once(&target).chain((adjacent != target).then_some(&adjacent)) {
        for ext in ["tiff", "tif", "TIFF", "TIF"] {
            let path = base.with_extension(ext);
            match path.symlink_metadata() {
                Ok(_) => return Ok(path),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(e).with_context(|| format!("Cannot check {}", path.display()));
                }
            }
        }
    }
    Ok(target)
}

pub fn ensure_tiff_dir(master: &Path, tiff: &Path) -> Result<()> {
    if tiff.parent() != master.parent()
        && let Some(dir) = tiff.parent()
    {
        create_dir(dir)?;
    }
    Ok(())
}

pub fn paired(master: &Path, tiff: &Path) -> bool {
    tiff.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("tiff") || s.eq_ignore_ascii_case("tif"))
        && master.file_stem() == tiff.file_stem()
        && (master.parent() == tiff.parent() || tiff_path(master).parent() == tiff.parent())
}

fn sort_key(path: &Path) -> (String, usize) {
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let prefix = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    let number = stem[prefix.len()..].parse().unwrap_or(0);
    (prefix.to_owned(), number)
}

/// Review each photograph once. Opening the TIFF directory directly shows
/// the processed copies instead of the masters.
pub fn frames(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let mut paired_tiffs = HashSet::new();
    entries(folder, |entry| {
        let path = entry.path();
        if entry.file_name().as_encoded_bytes().starts_with(b".") {
            return Ok(());
        }
        let Some(ext) = path.extension() else {
            return Ok(());
        };
        let master = ext.eq_ignore_ascii_case("dng");
        if !(master || ext.eq_ignore_ascii_case("tif") || ext.eq_ignore_ascii_case("tiff"))
            || !entry.file_type()?.is_file()
        {
            return Ok(());
        }
        if master {
            paired_tiffs.insert(tiff_path(&path).with_extension(""));
            paired_tiffs.insert(path.with_extension(""));
        } else {
            let name = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase();
            if name.ends_with("_ir") || name.ends_with("_thumbnail") {
                return Ok(());
            }
        }
        paths.push(path);
        Ok(())
    })?;
    paths.retain(|path| {
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("dng"))
            || !paired_tiffs.contains(&path.with_extension(""))
    });
    paths.sort();
    paths.sort_by_cached_key(|path| sort_key(path));
    Ok(paths)
}
