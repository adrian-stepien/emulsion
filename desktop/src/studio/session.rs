use super::*;
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, fs};

pub mod quality {
    use super::*;
    // Existing roll files store Off, Normal and Fine as null, false and true.
    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Fine(bool),
        Named(Mode),
    }

    pub fn serialize<S: serde::Serializer>(mode: &Option<Mode>, s: S) -> Result<S::Ok, S::Error> {
        mode.map(|mode| match mode {
            Mode::Normal => Stored::Fine(false),
            Mode::Fine => Stored::Fine(true),
            Mode::Hybrid => Stored::Named(mode),
        })
        .serialize(s)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Mode>, D::Error> {
        Ok(
            Option::<Stored>::deserialize(d)?.map(|stored| match stored {
                Stored::Fine(false) => Mode::Normal,
                Stored::Fine(true) => Mode::Fine,
                Stored::Named(mode) => mode,
            }),
        )
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct History {
    pub preferences: super::preferences::Preferences,
    pub recent: Vec<PathBuf>,
    pub last: Option<Queue>,
    times: HashMap<String, f64>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Queue {
    #[serde(default)]
    pub layout: roll::Layout,
    pub folder: PathBuf,
    pub prefix: String,
    pub number: Option<NonZeroUsize>,
    #[serde(with = "save_preferences::FilmType")]
    pub film: Film,
    pub output: Output,
    pub linear: bool,
    pub locked: bool,
    pub frames: usize,
    pub signature: Vec<u8>,
    pub entries: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Entry {
    pub job: Job,
    pub offset: i32,
    pub key: String,
    pub master: Option<PathBuf>,
    pub saved: Option<PathBuf>,
    pub failed: bool,
}

impl Entry {
    pub fn remaining(&self) -> bool {
        self.saved.is_none() && self.master.is_none()
    }
}

impl Queue {
    pub fn pending(&self) -> bool {
        // A saved base exposure still carries a warning in the summary.
        // It needs an explicit rescan, never an automatic retry.
        self.entries.iter().any(|e| e.saved.is_none())
    }
}

#[derive(Default)]
pub(super) struct Journal {
    path: Option<PathBuf>,
    pub data: History,
    pub signature: Vec<u8>,
    running: bool,
    started: Option<(usize, Instant)>,
    pub problem: bool,
    events: VecDeque<String>,
    clock: Option<Instant>,
    scanner: String,
}

fn signature(image: &egui::ColorImage) -> Vec<u8> {
    let [w, h] = image.resolution();
    if w < 48 || h < 4 {
        return Vec::new();
    }
    // Coarse column means suffice to reject a different strip. Never store a thumbnail.
    (0..48)
        .map(|i| {
            let mut sum = 0u64;
            let mut count = 0;
            for y in h / 4..h * 3 / 4 {
                for x in i * w / 48..(i + 1) * w / 48 {
                    let p = image.pixels()[y * w + x];
                    sum += u64::from(p.r()) + u64::from(p.g()) + u64::from(p.b());
                    count += 3;
                }
            }
            (sum / count) as u8
        })
        .collect()
}

fn timing_key(job: &Job, film: Film, output: Output, locked: bool, lines: u8) -> String {
    let s = &job.settings;
    format!(
        "{} dpi, {}x, {lines}-line, {}, ICE {:?}, {}, {}, {}, {}",
        s.dpi,
        s.samples,
        s.exposure_label().unwrap_or("single exposure"),
        output.tiff_ice(film, s.ice),
        film_name(film),
        output.label(),
        if s.captures_infrared(film, output) {
            "RGB + IR"
        } else {
            "RGB"
        },
        if locked {
            "locked"
        } else if s.independent_rgb {
            "independent RGB"
        } else {
            "auto"
        }
    )
}

impl Journal {
    pub fn load(&mut self, path: PathBuf) {
        self.data = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        self.path = Some(path);
    }
    fn write(&self) -> anyhow::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut tmp, &self.data)?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
        Ok(())
    }
    pub fn save(&mut self) {
        self.problem = self.write().is_err();
    }
    pub fn recent(&mut self, path: &Path) {
        if self.path.is_none() || !path.is_absolute() || path.to_str().is_none() {
            return;
        }
        let recent = &mut self.data.recent;
        if recent.first().is_some_and(|v| v == path) {
            return;
        }
        recent.retain(|p| p != path);
        recent.insert(0, path.to_owned());
        recent.truncate(6);
        self.save();
    }
    fn note(&mut self, what: impl std::fmt::Display) {
        let t = self
            .clock
            .get_or_insert_with(Instant::now)
            .elapsed()
            .as_secs();
        if self.events.len() == 96 {
            self.events.pop_front();
        }
        self.events.push_back(format!("+{t:>4}s  {what}"));
    }
    pub fn diagnostics(&self) -> String {
        format!(
            "Emulsion {}\n{} / {}\n{}\n\n{}\n",
            version(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            self.scanner,
            self.events.iter().cloned().collect::<Vec<_>>().join("\n")
        )
    }
    pub fn start(&mut self, command: &Command, film: Film, frames: &[FilmFrame]) {
        self.note(match command {
            Command::Connect(_) => "Connect",
            Command::Disconnect => "Disconnect",
            Command::Discover { .. } => "Find frames",
            Command::Scan { .. } => "Scan queue",
            Command::Preview { .. } => "Preview",
            Command::ReviewIce(..) => "ICE preview",
            Command::CheckFocus(_) | Command::Autofocus(_) => "Focus",
            Command::Calibrate => "Calibrate",
            Command::ReadShading => "Read calibration",
            Command::OpenScan { .. } => "Open file",
            Command::SetStripOffset { .. } => "Frame adjustment",
            Command::CheckFrame(_) => "Check holder",
            Command::Eject => "Eject",
            Command::UpdateTiff(_) => "Update TIFF",
            _ => "Other operation",
        });
        self.running = false;
        self.started = None;
        if let Command::Scan {
            layout,
            jobs,
            folder,
            prefix,
            number_from,
            lock_exposure,
            output,
            gamma,
        } = command
        {
            self.recent(folder);
            let entries = jobs
                .iter()
                .map(|job| {
                    let frame = frames.get(job.index);
                    Entry {
                        // Wait for the worker to check the actual frame edges.
                        key: String::new(),
                        job: job.clone(),
                        offset: frame
                            .and_then(|f| f.offset.as_ref())
                            .map_or(0, |o| o.applied),
                        master: frame
                            .filter(|f| f.awaiting_tiff())
                            .and_then(|f| f.master.clone()),
                        saved: None,
                        failed: false,
                    }
                })
                .collect();
            self.data.last = Some(Queue {
                layout: *layout,
                folder: folder.clone(),
                prefix: prefix.clone(),
                number: *number_from,
                film,
                output: *output,
                linear: *gamma == TiffGamma::Linear,
                locked: *lock_exposure,
                frames: frames.len(),
                signature: self.signature.clone(),
                entries,
            });
            self.running = true;
            self.save();
        }
    }
    pub fn record(&mut self, event: &Event) {
        // Only allow known labels and numeric data in the export. Errors can contain paths.
        match event {
            Event::Connected { info, mount, .. } => {
                let label = info.label();
                let dpi = info.optical_dpi[0];
                let model = label
                    .split_whitespace()
                    .next()
                    .filter(|s| {
                        matches!(
                            *s,
                            "LS-5000" | "LS-4000" | "LS-50" | "LS-9000" | "LS-8000" | "LS-40"
                        )
                    })
                    .unwrap_or("Coolscan");
                let adapter = ["SA-21", "SA-30", "MA-21", "MA-20", "SF-210"]
                    .into_iter()
                    .find(|a| label.contains(a))
                    .unwrap_or(if *mount { "manual" } else { "other" });
                self.scanner = format!("{model} / {adapter} / {dpi} dpi");
                self.note("Connected");
            }
            Event::AutoEjectOff(off) => self.note(if *off {
                "Automatic eject disabled"
            } else {
                "Automatic eject unconfirmed"
            }),
            Event::Filmstrip { image, frames } => {
                self.signature = image.as_ref().map(signature).unwrap_or_default();
                self.note(format!("{} frames", frames.len()));
            }
            Event::NoAdapter | Event::StripCleared | Event::Disconnected => {
                self.signature.clear();
                self.note(match event {
                    Event::NoAdapter => "No adapter",
                    Event::Disconnected => "Disconnected",
                    _ => "Strip cleared",
                });
            }
            Event::Failed(message) => {
                let lower = message.to_ascii_lowercase();
                let category = [
                    "timed out",
                    "no medium",
                    "mechanical error",
                    "invalid field",
                    "not enough space",
                    "permission denied",
                    "cancelled",
                    "phase 03h",
                    "film changed",
                    "base exposure only",
                ]
                .into_iter()
                .find(|s| lower.contains(s))
                .unwrap_or("other");
                self.note(format!("Operation failed ({category})"));
                self.running = false;
                self.started = None;
            }
            Event::Done(_) => {
                self.note("Done");
                self.running = false;
                self.started = None;
            }
            Event::PlannedReadout(index, lines) | Event::ScanReadout(index, lines) => {
                if let Some(q) = &mut self.data.last
                    && let Some(entry) = q.entries.iter_mut().find(|e| e.job.index == *index)
                {
                    // Predict from the checked plan, then time the returned layout.
                    // Keep the user's original readout preference for queue recovery.
                    entry.key = timing_key(&entry.job, q.film, q.output, q.locked, *lines);
                    if matches!(event, Event::ScanReadout(..)) {
                        let message = format!("Frame {} · {}", index + 1, entry.key);
                        self.note(message);
                    }
                }
            }
            Event::ScanStarted(index) => {
                if let Some(q) = &self.data.last
                    && q.entries
                        .iter()
                        .any(|e| e.job.index == *index && e.master.is_none())
                {
                    self.started = Some((*index, Instant::now()));
                    self.note(format!("Frame {} started", index + 1));
                }
            }
            Event::ExportedTiff(path) => {
                if let Some(entry) = self.data.last.as_mut().and_then(|q| {
                    q.entries
                        .iter_mut()
                        .find(|e| e.master.as_ref() == Some(path) && e.saved.is_none())
                }) {
                    entry.saved = roll::matching_tiff(path).ok();
                    entry.failed = false;
                    self.save();
                }
            }
            Event::Archived(i, _) | Event::Saved(i, _) | Event::FrameProblem(i, _) => {
                let elapsed = self
                    .started
                    .filter(|(index, _)| index == i)
                    .map(|(_, t)| t.elapsed().as_secs_f64());
                let Some(entry) = self
                    .data
                    .last
                    .as_mut()
                    .and_then(|q| q.entries.iter_mut().find(|e| e.job.index == *i))
                else {
                    return;
                };
                let label = match event {
                    Event::Archived(_, p) if self.running => {
                        entry.master = Some(p.clone());
                        "Archived"
                    }
                    Event::Saved(_, p)
                        if self.running
                            || entry.master.as_ref().is_some_and(|m| roll::paired(m, p)) =>
                    {
                        entry.saved = Some(p.clone());
                        entry.failed = false;
                        if !entry.key.is_empty()
                            && let Some(duration) = elapsed.filter(|v| *v > 0.5 && *v < 7200.)
                        {
                            let average =
                                self.data.times.entry(entry.key.clone()).or_insert(duration);
                            *average = 0.7 * *average + 0.3 * duration;
                        }
                        self.started = None;
                        "Saved"
                    }
                    Event::FrameProblem(_, FrameProblem::Failed(_) | FrameProblem::BaseOnly(_))
                        if self.running =>
                    {
                        entry.failed = true;
                        "Failed"
                    }
                    _ => return,
                };
                self.note(format!("{label} frame {}", i + 1));
                self.save();
            }
            _ => {}
        }
    }
    pub fn eta(&self) -> String {
        let Some(q) = self.data.last.as_ref().filter(|_| self.running) else {
            return String::new();
        };
        let mut secs = 0.;
        for e in q.entries.iter().filter(|e| e.saved.is_none()) {
            let Some(avg) = self.data.times.get(&e.key) else {
                return String::new();
            };
            let elapsed = self
                .started
                .filter(|(i, _)| *i == e.job.index)
                .map_or(0., |(_, t)| t.elapsed().as_secs_f64());
            secs += (avg - elapsed).max(1.);
        }
        match secs.round() as u64 {
            0 => String::new(),
            s @ 1..60 => format!(" · ~{s}s left"),
            s => format!(" · ~{}m {:02}s left", s / 60, s % 60),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scanner_serial_stays_out_of_diagnostics() {
        let mut journal = Journal::default();
        journal.record(&Event::Connected {
            info: Box::new(ScannerInfo::example()),
            mount: false,
            watch_adapter: true,
            resolutions: vec![4000],
            focus_range: None,
            can_calibrate: true,
            can_multisample: true,
            can_multi_expose: true,
            can_scan_two_lines: true,
            eject_media: Some("strip"),
        });
        let report = journal.diagnostics();
        assert!(report.contains("LS-5000 / SA-21 / 4000 dpi"));
        assert!(!report.contains("00123456"));
    }

    #[test]
    fn fallback_uses_single_line_times_and_keeps_the_roll_preference() {
        let mut journal = Journal::default();
        let job = Job {
            index: 0,
            settings: Settings::default(),
            crop: preview::FULL,
            focus: None,
        };
        let film = Film::Positive;
        let output = Output::MasterOnly;
        let single = timing_key(&job, film, output, false, 1);
        let paired = timing_key(&job, film, output, false, 2);
        journal.data.times.insert(single.clone(), 40.);
        journal.data.times.insert(paired.clone(), 20.);
        journal.start(
            &Command::Scan {
                layout: roll::Layout::Flat,
                jobs: vec![job],
                folder: "roll".into(),
                prefix: "Frame".into(),
                number_from: None,
                lock_exposure: false,
                output,
                gamma: TiffGamma::Linear,
            },
            film,
            &[],
        );
        assert!(journal.eta().is_empty());
        journal.record(&Event::PlannedReadout(0, 2));
        assert!(journal.eta().contains("20s"));
        journal.record(&Event::ScanStarted(0));
        journal.record(&Event::ScanReadout(0, 1));
        assert!(journal.eta().contains("40s"));
        journal.started = Some((0, Instant::now() - Duration::from_secs(30)));
        journal.record(&Event::Saved(0, "frame.dng".into()));
        assert!(journal.diagnostics().contains("1-line"));
        assert_eq!(journal.data.times[&paired], 20.);
        assert!((journal.data.times[&single] - 37.).abs() < 0.5);
        let entry = &journal.data.last.as_ref().unwrap().entries[0];
        assert!(entry.job.settings.two_line);
        assert_eq!(entry.key, single);
    }

    #[test]
    fn recovery_uses_only_unfinished_frames_and_diagnostics_omit_private_data() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("session.json");
        let folder = tmp.path().join("secret roll");
        let mut journal = Journal::default();
        journal.load(path.clone());
        let jobs = (0..3)
            .map(|index| Job {
                index,
                settings: Settings {
                    ice: Some(Mode::Fine),
                    ..Default::default()
                },
                crop: preview::FULL,
                focus: None,
            })
            .collect();
        journal.start(
            &Command::Scan {
                layout: roll::Layout::Flat,
                jobs,
                folder: folder.clone(),
                prefix: "private".to_string(),
                number_from: NonZeroUsize::new(6),
                lock_exposure: false,
                output: Output::MasterAndTiff,
                gamma: TiffGamma::Linear,
            },
            Film::Negative,
            &[],
        );
        for index in 0..3 {
            journal.record(&Event::PlannedReadout(index, 2));
        }
        journal.record(&Event::ScanStarted(0));
        journal.record(&Event::ScanReadout(0, 2));
        journal.started = Some((0, Instant::now() - Duration::from_secs(10)));
        journal.record(&Event::Saved(0, folder.join("private_6.tiff")));
        assert!(journal.eta().contains("20s"));
        journal.record(&Event::Archived(1, folder.join("private_7.dng")));
        journal.record(&Event::FrameProblem(
            2,
            FrameProblem::Failed("private".into()),
        ));
        journal.record(&Event::Failed(
            "timed out writing /secret roll/private_8.dng".into(),
        ));
        let diagnostics = journal.diagnostics();
        assert!(
            diagnostics.contains("timed out")
                && !diagnostics.contains("secret")
                && !diagnostics.contains("private")
        );
        let mut restarted = Journal::default();
        restarted.load(path);
        let queue = restarted.data.last.as_ref().unwrap();
        assert_eq!(queue.folder, folder);
        assert!(queue.pending() && queue.linear);
        assert_eq!(queue.layout, roll::Layout::Flat);
        assert_eq!(queue.entries[0].job.settings.ice, Some(Mode::Fine));
        assert_eq!(
            queue
                .entries
                .iter()
                .filter(|e| e.remaining())
                .map(|e| e.job.index)
                .collect::<Vec<_>>(),
            [2]
        );
        assert_eq!(restarted.data.recent.len(), 1);

        let mut studio = Studio {
            journal: restarted,
            restore_hint: true,
            ..Default::default()
        };
        let q = studio.journal.data.last.as_mut().unwrap();
        q.entries[2].saved = Some(folder.join("private_8.tiff"));
        // This entry was saved as base only. The missing TIFF for frame 2
        // should be the sole reason to retain the interrupted queue hint.
        assert!(q.entries[2].failed && q.pending());
        studio.record(&Event::ExportedTiff(folder.join("private_7.dng")));
        assert!(!studio.restore_hint);
        assert!(!studio.journal.data.last.as_ref().unwrap().pending());
    }
}
