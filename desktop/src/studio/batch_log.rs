//! Optional per-queue log. Keep the open file separate from the session
//! journal and never include its file names in the diagnostic report.
use super::*;
use std::{
    fs::File,
    io::{self, Write},
};

pub(super) struct BatchLog {
    file: File,
    started: Instant,
    stage: String,
}

impl BatchLog {
    pub fn start(command: &Command, film: Film) -> io::Result<Self> {
        let Command::Scan {
            folder,
            jobs,
            output,
            ..
        } = command
        else {
            unreachable!()
        };
        let mut number = 1;
        let file = loop {
            let path = folder.join(format!("Scan log {number}.txt"));
            match File::create_new(path) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => number += 1,
                result => break result?,
            }
        };
        let mut log = Self {
            file,
            started: Instant::now(),
            stage: String::new(),
        };
        log.line(format!(
            "{} · {} · {} queued",
            film_name(film),
            output.label(),
            jobs.len()
        ))?;
        for job in jobs {
            let s = &job.settings;
            let channels = if s.captures_infrared(film, *output) {
                "RGB + IR"
            } else {
                "RGB"
            };
            let mut exposure = s
                .exposure_label()
                .map(|label| format!(" · {label}"))
                .unwrap_or_default();
            if s.independent_rgb {
                exposure.push_str(" · Independent RGB");
            }
            log.line(format!(
                "Frame {} · {} dpi · {}× · {channels}{exposure} · TIFF ICE {}",
                job.index + 1,
                s.dpi,
                s.samples,
                ice_name(output.tiff_ice(film, s.ice))
            ))?;
        }
        Ok(log)
    }

    fn line(&mut self, message: String) -> io::Result<()> {
        writeln!(
            self.file,
            "{:7.1}s  {}",
            self.started.elapsed().as_secs_f64(),
            message.replace(['\r', '\n'], " ")
        )
    }

    pub fn record(&mut self, event: &Event) -> io::Result<()> {
        let line = match event {
            Event::ScanStarted(i) => format!("Frame {} started", i + 1),
            Event::ScanReadout(i, lines) => format!("Frame {} · {lines}-line readout", i + 1),
            Event::Progress(stage, _) | Event::FinishingFile(stage) if *stage != self.stage => {
                self.stage.clone_from(stage);
                stage.clone()
            }
            Event::Archived(i, path) => format!("Frame {} archived · {}", i + 1, file_name(path)),
            Event::Saved(i, path) => format!("Frame {} saved · {}", i + 1, file_name(path)),
            Event::FrameProblem(i, problem) => {
                let reason = match problem {
                    FrameProblem::BaseOnly(reason) => format!("base exposure only · {reason}"),
                    FrameProblem::Failed(reason) => format!("failed · {reason}"),
                    FrameProblem::Stopped => "stopped".to_string(),
                };
                format!("Frame {} {reason}", i + 1)
            }
            Event::Failed(message) => format!("Failed · {message}"),
            Event::Done(message) => message.clone(),
            _ => return Ok(()),
        };
        self.line(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_log_per_queue_and_logging_failure_does_not_block_scans() {
        let folder = tempfile::tempdir().unwrap();
        let mut studio = Studio::default();
        let command = Command::Scan {
            layout: roll::Layout::Split,
            jobs: vec![Job {
                index: 2,
                settings: Settings::default(),
                crop: preview::FULL,
                focus: None,
            }],
            folder: folder.path().into(),
            prefix: "Frame".into(),
            number_from: None,
            lock_exposure: false,
            output: Output::MasterAndTiff,
            gamma: TiffGamma::Linear,
        };
        studio.start(&command, Film::Positive, &[]);
        assert!(studio.log.is_none());
        studio.journal.data.preferences.batch_log = true;
        let name = folder.path().join("Scan log 1.txt");
        std::fs::write(&name, "keep").unwrap();
        studio.start(&command, Film::Positive, &[]);
        for event in [
            Event::ScanStarted(2),
            Event::ScanReadout(2, 1),
            Event::Progress("Metering".into(), 0.1),
            Event::Progress("Metering".into(), 0.5),
            Event::Archived(2, folder.path().join("Frame_6.dng")),
            Event::FrameProblem(2, FrameProblem::Failed("No space".into())),
            Event::Failed("Stopped".into()),
        ] {
            studio.record(&event);
        }
        assert!(studio.log.is_none());
        assert_eq!(std::fs::read_to_string(name).unwrap(), "keep");
        let text = std::fs::read_to_string(folder.path().join("Scan log 2.txt")).unwrap();
        assert_eq!(text.matches("Metering").count(), 1);
        assert!(text.contains("Frame 3 · 1-line readout"));
        assert!(
            text.contains("Frame 3 archived · Frame_6.dng") && text.contains("failed · No space")
        );
        assert!(!studio.journal.diagnostics().contains("Frame_6.dng"));
        folder.close().unwrap();
        studio.start(&command, Film::Positive, &[]);
        assert!(studio.log.is_none() && studio.log_error.is_some());
        assert!(studio.journal.data.last.unwrap().pending());
    }
}
