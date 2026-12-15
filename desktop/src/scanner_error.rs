//! The footer shows the first line. Details and Copy retain the full error chain.
use nkscan::{
    error::Error,
    protocol::sense::{Contention, Failure, Fault, Intervention, Refusal},
    transport::{self, Sense, usb::UnexpectedPhase},
};
use std::io::ErrorKind;

pub fn message(error: &anyhow::Error) -> String {
    if let Some(summary) = summary(error) {
        format!("{summary}\n\n{error:#}")
    } else {
        format!("{error:#}")
    }
}

pub fn summary(error: &anyhow::Error) -> Option<String> {
    let scanner = error.downcast_ref::<Error>()?;
    let summary = describe(scanner);
    // Preserve the operation, saved count and frame number on wrapped errors.
    let context = error.chain().next().filter(|cause| !cause.is::<Error>());
    let prefix = context
        .map(|cause| {
            let text = cause.to_string();
            format!("{} · ", text.lines().next().unwrap_or_default())
        })
        .unwrap_or_default();
    Some(format!("{prefix}{summary}"))
}

pub fn describe(error: &Error) -> String {
    match error {
        Error::Transport(transport::Error::Timeout(time)) => {
            return if time.as_secs_f64() < 0.5 {
                "The scanner timed out.".into()
            } else {
                format!("The scanner timed out after {:.0} s.", time.as_secs_f64())
            };
        }
        Error::Transport(transport::Error::Io(err)) => match err.kind() {
            ErrorKind::NotConnected | ErrorKind::NotFound | ErrorKind::ConnectionReset => {
                "Scanner disconnected. Check the cable and power."
            }
            ErrorKind::PermissionDenied => "Access denied. Check scanner permissions.",
            ErrorKind::WouldBlock | ErrorKind::ResourceBusy => {
                "Scanner in use. Close other scanning apps."
            }
            ErrorKind::InvalidData => match err.get_ref().and_then(|e| e.downcast_ref::<UnexpectedPhase>()) {
                Some(UnexpectedPhase::DataIn(_)) => "The scanner tried to send unexpected data. Wait for it to go idle before retrying.",
                Some(UnexpectedPhase::DataOut(_)) => "The scanner requested unexpected data. Wait for it to go idle before retrying.",
                None => "Unexpected scanner response. Wait for the scanner to go idle before retrying.",
            },
            ErrorKind::TimedOut => "The scanner timed out.",
            _ => "Communication with the scanner failed. Check the connection.",
        },
        Error::Busy(Contention::Busy) => "Scanner busy. Wait for it to finish.",
        Error::Busy(Contention::Reserved) => "Scanner in use. Close other scanning apps.",
        Error::NotFound => "Scanner unavailable. Check the connection.",
        Error::Media(reason) => match reason {
            Intervention::AdapterEjected => "Insert a scanner adapter.",
            Intervention::DoorNotOpen => "Open the IA-20 door fully.",
            Intervention::UnknownAdapter => "The scanner did not recognise the adapter.",
            Intervention::FilmGateClosed => "The SA-30 film gate is closed for this strip length.",
            Intervention::AdapterUnlocked => {
                "The adapter moved while locked. Wait for the scanner to stop."
            }
            Intervention::MaskNotSet => "The FH-869GR mask is missing.",
            Intervention::UnknownHolder => "The scanner did not recognise the film holder.",
            Intervention::NoMedium | Intervention::NothingToLoad => "No film or holder detected.",
            Intervention::FilmOutOfStandard => {
                "The adapter could not read the strip length. Check the film and perforations."
            }
            Intervention::Unreported => "Check the film and adapter once the scanner stops.",
        },
        Error::Device(fault) => match fault.as_ref() {
            Fault::Caps(_) => "The scanner returned incomplete or invalid device information.",
            Fault::Reported(failure, sense) => reported(failure, sense.as_ref()),
            Fault::Rejected(reason, _) => match reason {
                Refusal::BadCdbField => "The scanner rejected a command setting.",
                Refusal::BadParamField | Refusal::BadLength => {
                    "The scanner rejected the supplied settings."
                }
                Refusal::UnknownOpcode => "This scanner does not support the requested operation.",
                Refusal::BadLun => "The scanner rejected the device address.",
                Refusal::OutOfSequence => "The scanner received a command out of sequence.",
                Refusal::BadWindowCombo => "The scanner rejected the combination of scan areas.",
                Refusal::FrameOutOfRange => {
                    "This frame is outside the loaded film. Check the frame selection."
                }
            },
        },
        Error::Unsupported {
            op: "window size",
            reason,
        } if reason == "Y is empty" || reason == "X is empty" => {
            "The scan area is empty. Check the film position and framing."
        }
        Error::Unsupported { .. } | Error::Cancelled => return error.to_string(),
    }
    .into()
}

// On the LS-5000 the fourth byte distinguishes abnormal film length
// from other load or eject failures.
fn reported(failure: &Failure, sense: Option<&Sense>) -> &'static str {
    match sense.map(|s| (s.key, s.asc, s.ascq, s.tsc)) {
        Some((0x03 | 0x04, 0x53, 0, Some(3))) => {
            return "Unexpected film length. Check the strip and perforations.";
        }
        Some((0x03 | 0x04, 0x53, 0, _)) => {
            return "Film transport failed. Check the film and perforations once the scanner stops.";
        }
        Some((0x04, 0x4c, 0, _)) => return "The scanner reported a firmware error.",
        Some((0x0b, 0x4b, 0, _)) => return "The scanner stopped during data transfer.",
        _ => {}
    }
    match failure {
        Failure::Mechanism => "The scanner reported a mechanical fault.",
        Failure::Hardware => "The scanner reported a hardware fault.",
        Failure::Feed => "Film feed failed. Check the perforations.",
        Failure::Medium => "The scanner could not read the film.",
        Failure::OutOfFocus => "Autofocus failed. Choose an area with more contrast.",
        Failure::Aborted => "The scanner stopped the operation.",
        Failure::Unrecognized | Failure::UnexpectedStatus(_) => {
            "Unrecognised scanner response. See Details."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nkscan::{
        protocol::sense::interpret,
        transport::{Completion, Status},
    };

    fn reply([key, asc, ascq, tsc]: [u8; 4]) -> anyhow::Error {
        let reply = Completion {
            status: Status::CheckCondition,
            transferred: 0,
            sense: Some(Sense {
                key,
                asc,
                ascq,
                tsc: Some(tsc),
                ili: false,
                information: None,
                raw: vec![2, key, asc, ascq, tsc, 0, 0, 0],
            }),
        };
        Error::from_outcome(interpret(&reply), &reply).into()
    }

    #[test]
    fn scanner_failures_have_a_plain_summary_and_preserve_command_details() {
        for (bytes, phrase) in [
            ([2, 4, 2, 0], "mechanical fault"),
            ([5, 0x24, 0, 0], "command setting"),
            ([1, 0x61, 2, 0], "Autofocus failed"),
            ([3, 0x53, 0, 3], "film length"),
            ([4, 0x53, 0, 0], "Film transport"),
            ([4, 0x4c, 0, 0], "firmware"),
            ([11, 0x4b, 0, 0], "data transfer"),
            ([7, 0x7f, 0, 0], "Unrecognised"),
        ] {
            let e = reply(bytes).context("5 frames saved · stopped at frame 6");
            let msg = message(&e);
            let (status, details) = msg.split_once("\n\n").unwrap();
            assert!(status.starts_with("5 frames saved · stopped at frame 6 · "));
            assert!(
                status.contains(phrase) && !status.contains("raw="),
                "{status}"
            );
            assert_eq!(details, format!("{e:#}"));
            assert!(details.contains("raw="));
        }
    }

    #[test]
    fn timeouts_and_phase_mismatches_keep_precise_values_in_details_only() {
        let e = Error::Transport(transport::Error::Timeout(std::time::Duration::from_nanos(
            29_999_989_917,
        )));
        let text = message(&anyhow::Error::new(e).context("Metering frame 6"));
        assert_eq!(
            text.lines().next(),
            Some("Metering frame 6 · The scanner timed out after 30 s.")
        );
        assert!(text.contains("29.999989917s"));
        let io = std::io::Error::new(
            ErrorKind::InvalidData,
            UnexpectedPhase::DataIn("None".into()),
        );
        let text = message(&Error::Transport(transport::Error::Io(io)).into());
        assert!(
            text.starts_with("The scanner tried to send unexpected data.")
                && text.contains("phase 03h")
                && !text.lines().next().unwrap().contains("03h")
        );
        let file = anyhow::anyhow!("TIFF already exists");
        assert_eq!(message(&file), "TIFF already exists");
    }
}
