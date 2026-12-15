//! The project owns its previews. A loaded strip is only a temporary link
//! between the scanner's numbered slots and one row in the roll.
use super::*;
use serde::{Deserialize, Serialize};
use storage::Library;

mod recognition;
mod storage;
#[cfg(test)]
mod tests;
mod view;

const DIRECTORY: &str = ".emulsion-previews";

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Strip {
    #[serde(with = "save_preferences::FilmType")]
    film: Film,
    frames: Vec<FrameRecord>,
}

#[derive(Clone, Serialize, Deserialize)]
struct FrameRecord {
    signature: Vec<[u8; 3]>,
    thumbnail: Option<String>,
    preview: Option<Preview>,
    alternate: Option<Preview>,
    job: Job,
    offset: i32,
    queued: bool,
    master: Option<PathBuf>,
    saved: Option<PathBuf>,
    saved_offset: i32,
}

#[derive(Clone, Serialize, Deserialize)]
struct Preview {
    dpi: u32,
    offset: i32,
    #[serde(with = "studio::quality")]
    ice: Option<Mode>,
    rgb: String,
    positive: Option<String>,
    ir: Option<String>,
    before: Option<String>,
    positive_before: Option<String>,
}

impl FrameRecord {
    fn paths(&self) -> impl Iterator<Item = &str> {
        self.thumbnail
            .iter()
            .chain(self.preview.iter().chain(&self.alternate).flat_map(|p| {
                std::iter::once(&p.rgb)
                    .chain(&p.positive)
                    .chain(&p.ir)
                    .chain(&p.before)
                    .chain(&p.positive_before)
            }))
            .map(String::as_str)
    }

    fn from_frame(index: usize, frame: &FilmFrame) -> Self {
        Self {
            signature: frame
                .strip_reference
                .as_ref()
                .map(recognition::fingerprint)
                .unwrap_or_default(),
            thumbnail: None,
            preview: None,
            alternate: None,
            job: frame.job(index),
            offset: frame.offset.as_ref().map_or(0, |o| o.requested),
            queued: frame.queued,
            master: None,
            saved: None,
            saved_offset: 0,
        }
    }

    fn update(&mut self, index: usize, frame: &FilmFrame, root: &Path) -> bool {
        let offset = frame.offset.as_ref().map_or(0, |o| o.requested);
        let mut changed = self.offset != offset
            || self.job.settings != frame.settings
            || self.job.crop != frame.crop
            || self.job.focus != frame.focus
            || self.queued != frame.queued;
        if changed {
            self.job = frame.job(index);
            self.queued = frame.queued;
            self.offset = offset;
        }
        let local = |path: &PathBuf| {
            path.strip_prefix(root)
                .ok()
                .filter(|p| storage::valid_output(p))
                .map(Path::to_owned)
        };
        let master = frame.master.as_ref().and_then(local);
        let saved = frame.saved.as_ref().and_then(local);
        if (master.is_some() || saved.is_some()) && (master != self.master || saved != self.saved) {
            self.master = master;
            self.saved = saved;
            self.saved_offset = frame.offset.as_ref().map_or(0, |o| o.applied);
            changed = true;
        }
        changed
    }
}

#[derive(Default)]
pub(super) struct RollView {
    library: Library,
    // Browsing another folder must never change the scanner destination.
    other: Option<Library>,
    live: Option<usize>,
    restored_preview: Option<usize>,
    pub(super) pending: Option<(Strip, Vec<usize>)>,
    pub open: bool,
    selected: Option<(usize, usize)>,
    detail: view::Detail,
    pub(super) notice: Option<String>,
}

impl RollView {
    fn copy_previews(&mut self, old: &Library, previous: &Strip, new: usize) -> anyhow::Result<()> {
        for (source, target) in previous
            .frames
            .iter()
            .zip(&mut self.library.strips[new].frames)
        {
            if let Some(preview) = &source.preview {
                for name in source
                    .paths()
                    .filter(|s| Some(*s) != source.thumbnail.as_deref())
                {
                    let mut file = std::fs::File::open(old.dir.join(name))?;
                    let mut out = std::fs::OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .open(self.library.dir.join(name))?;
                    std::io::copy(&mut file, &mut out)?;
                }
                target.preview = Some(preview.clone());
                target.alternate = source.alternate.clone();
            }
        }
        Ok(())
    }

    fn snapshot(frames: &[FilmFrame], film: Film) -> Strip {
        Strip {
            film,
            frames: frames
                .iter()
                .enumerate()
                .map(|(i, f)| FrameRecord::from_frame(i, f))
                .collect(),
        }
    }

    pub(super) fn sync(&mut self, frames: &[FilmFrame]) {
        let lib = &mut self.library;
        if let Some(i) = self.live
            && let Some(root) = lib.dir.parent()
        {
            for (j, (record, frame)) in lib.strips[i].frames.iter_mut().zip(frames).enumerate() {
                lib.dirty |= record.update(j, frame, root);
            }
        }
        lib.flush();
        if let Some(other) = &mut self.other {
            other.flush()
        }
    }

    pub fn detach(&mut self, frames: &[FilmFrame]) {
        self.sync(frames);
        self.live = None;
        self.restored_preview = None;
        self.pending = None;
        self.notice = None;
    }

    fn append(&mut self, strip: Strip, frames: &[FilmFrame]) {
        self.live = Some(self.library.strips.len());
        self.library.strips.push(strip);
        self.library.dirty = true;
        for (index, frame) in frames.iter().enumerate() {
            self.thumbnail(index, frame.strip_reference.as_ref());
        }
    }

    pub fn thumbnail(&mut self, index: usize, image: Option<&egui::ColorImage>) {
        let (Some(i), Some(image)) = (self.live, image) else {
            return;
        };
        if self.library.error.is_some() {
            return;
        }
        match self.library.save_image(image) {
            Ok(name) => {
                self.library.strips[i].frames[index].thumbnail = Some(name);
                self.library.dirty = true;
            }
            Err(e) => self.notice = Some(format!("Thumbnail could not be saved. {e}")),
        }
    }

    pub fn preview(
        &mut self,
        j: usize,
        frame: &FilmFrame,
        planes: &preview::Planes,
        before: Option<&preview::Rgb>,
        ice: Option<Quality>,
        dpi: u32,
    ) {
        let Some(i) = self.live else { return };
        let lib = &mut self.library;
        if lib.error.is_some() {
            return;
        }
        let save = |img: &egui::ColorImage| lib.save_image(img);
        let capture = || -> anyhow::Result<Preview> {
            Ok(Preview {
                dpi,
                offset: frame.offset.as_ref().map_or(0, |o| o.applied),
                ice: ice.map(Mode::from),
                rgb: save(&planes.rgb)?,
                positive: planes.positive.as_ref().map(save).transpose()?,
                ir: planes.ir.as_ref().map(save).transpose()?,
                before: before.map(|b| save(&b.image)).transpose()?,
                positive_before: before
                    .and_then(|b| b.positive.as_ref())
                    .map(save)
                    .transpose()?,
            })
        };
        match capture() {
            Ok(p) => {
                let record = &mut lib.strips[i].frames[j];
                // A quick RGB preview and a longer infrared preview can have
                // different resolutions, focus and framing. Keep each intact.
                if record
                    .preview
                    .as_ref()
                    .is_some_and(|last| last.ir.is_some() != p.ir.is_some())
                {
                    record.alternate = record.preview.take();
                }
                record.preview = Some(p);
                lib.dirty = true;
                if lib.strips[i].frames[j].thumbnail.is_none() {
                    let small = thumbnail(&planes.rgb);
                    self.thumbnail(j, Some(&small));
                }
            }
            Err(e) => self.notice = Some(format!("Preview could not be saved. {e}")),
        }
    }
}

fn thumbnail(image: &egui::ColorImage) -> egui::ColorImage {
    let [w, h] = image.resolution();
    let step = w.max(h).div_ceil(384);
    egui::ColorImage::new(
        [w.div_ceil(step), h.div_ceil(step)],
        image
            .pixels()
            .chunks(w)
            .step_by(step)
            .flat_map(|row| row.iter().step_by(step).copied())
            .collect(),
    )
}

impl Desktop {
    pub(super) fn sync_roll_view(&mut self) {
        let dir = self
            .folder
            .as_deref()
            .or_else(|| self.save_preferences_path.as_deref().and_then(Path::parent))
            .map(|p| p.join(DIRECTORY))
            .unwrap_or_default();
        if self.folder.is_none()
            && self.roll_view.library.dir != dir
            && let Some(parent) = dir.parent()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        if self.roll_view.library.dir != dir {
            let view = &mut self.roll_view;
            view.library.flush();
            let old = std::mem::replace(&mut view.library, Library::load(dir));
            let previous = view.live.take().and_then(|i| old.strips.get(i));
            view.selected = None;
            view.pending = None;
            view.notice = None;
            view.restored_preview = None;
            if view
                .other
                .as_ref()
                .is_some_and(|lib| lib.dir == view.library.dir)
            {
                view.other = None;
            }
            let count = view.library.strips.len();
            self.remember_strip();
            // Find frames may have run before a destination was chosen. Only
            // copy previews into a new row, never over edits in a resumed roll.
            if let Some(previous) = previous
                && self.roll_view.live == Some(count)
                && let Err(e) = self.roll_view.copy_previews(&old, previous, count)
            {
                self.roll_view.notice = Some(format!("Could not copy previews. {e}"));
            }
        }
        self.roll_view.sync(&self.frames);
    }

    pub(super) fn remember_strip(&mut self) {
        let view = &mut self.roll_view;
        if view.library.dir.as_os_str().is_empty()
            || self.frames.is_empty()
            || view.library.error.is_some()
        {
            return;
        }
        let incoming = RollView::snapshot(&self.frames, self.film);
        match recognition::identify(&view.library.strips, &incoming) {
            recognition::Match::Certain(index) => self.restore_strip(index),
            recognition::Match::New => view.append(incoming, &self.frames),
            recognition::Match::Check(matches) => view.pending = Some((incoming, matches)),
        }
    }

    pub(super) fn restore_active_preview(&mut self, ctx: &egui::Context) {
        let view = &mut self.roll_view;
        if self.busy || view.open || self.review.is_some() || self.viewed_master.is_some() {
            return;
        }
        let Some(i) = view.live else { return };
        let j = self.active;
        let Some(frame) = self.frames.get_mut(j) else {
            return;
        };
        if frame.image.is_some() || view.restored_preview == Some(j) {
            return;
        }
        let lib = &mut view.library;
        let Some(p) = lib.strips[i].frames[j].preview.clone() else {
            return;
        };
        if frame.offset.as_ref().map_or(0, |o| o.applied) != p.offset {
            return;
        }
        view.restored_preview = Some(j);
        let mut load = |name: &str| lib.texture(ctx, name, true);
        let Some(rgb) = load(&p.rgb) else {
            view.notice = Some("Previous preview unavailable".into());
            return;
        };
        frame.image = Some(Images {
            rgb,
            ir: p.ir.as_deref().and_then(&mut load),
            positive: p.positive.as_deref().and_then(&mut load),
            before_ice: p.before.as_deref().and_then(&mut load),
            positive_before_ice: p.positive_before.as_deref().and_then(&mut load),
            preview_ice: p.ice,
            dpi: Some(p.dpi),
            histogram: None,
            changes: None,
            comparison: None,
        });
        frame.image_bounds = frame.bounds;
        frame.preview_stale = false;
    }

    fn restore_strip(&mut self, i: usize) {
        let view = &mut self.roll_view;
        let lib = &view.library;
        let strip = &lib.strips[i];
        if strip.frames.len() != self.frames.len() || self.film != strip.film {
            return;
        }
        let mut skipped = false;
        for (frame, record) in self.frames.iter_mut().zip(&strip.frames) {
            if frame.awaiting_tiff() {
                skipped = true;
                continue;
            }
            let mut settings = record.job.settings.clone();
            if !self.resolutions.is_empty() && !self.resolutions.contains(&settings.dpi) {
                settings.dpi = self.optical_dpi;
            }
            settings.check_ice_resolution();
            if !self.can_multisample {
                settings.samples = 1
            }
            settings.multi_exposure &=
                self.can_multi_expose && settings.supports_multi_exposure(self.film);
            if self.film.ls5000_ice_warning().is_some()
                || (settings.rgb_only && self.output != Output::TiffOnly)
            {
                settings.ice = None
            }
            if let FocusMode::Manual(p) = settings.focus_mode
                && !self.focus_range.is_some_and(|[a, b]| (a..=b).contains(&p))
            {
                settings.focus_mode = FocusMode::Auto;
            }
            skipped |= settings != record.job.settings;
            frame.settings = settings;
            frame.crop = record.job.crop;
            frame.focus = record.job.focus;
            frame.queued = record.queued;
            if let Some(offset) = &mut frame.offset {
                offset.requested = record.offset;
                if offset.requested_window().is_none() {
                    offset.requested = 0;
                    skipped = true;
                }
            } else if record.offset != 0 {
                skipped = true
            }
            if let Some(output) = record.saved.as_ref().and_then(|p| lib.local_file(p)) {
                let master = record.master.as_ref().and_then(|p| lib.local_file(p));
                if record.saved_offset == 0 {
                    frame.master = master;
                    frame.saved = Some(output);
                } else {
                    frame.previous_save = Some(SavedFramePosition {
                        offset: record.saved_offset,
                        master,
                        output,
                    });
                }
            } else if record.saved.is_some() || record.master.is_some() {
                // An interrupted TIFF belongs to its DNG. Never turn it into
                // a new scanner job just because the film was inserted again.
                frame.queued = false;
            }
        }
        if let Some(j) = self.frames.iter().position(|f| f.queued) {
            self.active = j;
        }
        // Validate the restored set together, including both sides of each
        // neighbouring frame. The scanner worker still applies every shift.
        if self.frames.iter().enumerate().any(|(j, f)| {
            let range = frame_offset_limits(&self.frames, j);
            f.offset
                .as_ref()
                .and_then(FrameOffset::requested_window)
                .is_some_and(|w| {
                    !range.contains(&w.offset)
                        || w.anchor < *range.start()
                        || w.offset + w.inset > *range.end()
                })
        }) {
            for f in &mut self.frames {
                if let Some(o) = &mut f.offset {
                    o.requested = 0
                }
            }
            skipped = true;
        }
        view.live = Some(i);
        view.notice = Some(if skipped {
            format!("Strip {:02} · check framing and capture settings", i + 1)
        } else {
            format!("Strip {:02} restored", i + 1)
        });
    }
}
