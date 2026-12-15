use super::*;
use crate::{
    protocol::caps::other::DataTypes,
    transport::{BoxFuture, Sense, Status},
};
use std::sync::atomic::{AtomicUsize, Ordering};

const SCAN: [u8; 6] = [0x1B, 0, 0, 0, 0, 0];

/// A unit that answers each command through a closure, given the CDB and
/// the buffer of a data-in phase
struct Unit<F>(F);

impl<F: FnMut(&[u8], Data<'_>) -> Completion + Send> Transport for Unit<F> {
    fn max_transfer(&self) -> usize {
        65536
    }

    fn execute<'a>(
        &'a mut self,
        cdb: &'a [u8],
        data: Data<'a>,
        _: Duration,
    ) -> BoxFuture<'a, Result<Completion, transport::Error>> {
        let completion = (self.0)(cdb, data);
        Box::pin(std::future::ready(Ok(completion)))
    }
}

/// A unit whose SCAN asks for each job `next` gives, until it gives none,
/// and whose cooperation record names the job last asked for. The count is
/// how many SCANs it took
fn asking(mut next: impl FnMut() -> Option<u8> + Send + 'static) -> (Session, Arc<AtomicUsize>) {
    let scans = Arc::new(AtomicUsize::new(0));
    let counted = scans.clone();
    let mut job = 0;
    let unit = Unit(
        move |cdb: &[u8], data: Data<'_>| match (cdb[0], cdb.get(2)) {
            (0x1B, _) => {
                counted.fetch_add(1, Ordering::Relaxed);
                match next() {
                    Some(q) => {
                        job = q;
                        Completion {
                            status: Status::CheckCondition,
                            sense: Some(Sense {
                                key: 0x09,
                                asc: 0x80,
                                ascq: q,
                                tsc: None,
                                ili: false,
                                information: None,
                                raw: Vec::new(),
                            }),
                            transferred: 0,
                        }
                    }
                    None => Completion {
                        status: Status::Good,
                        sense: None,
                        transferred: 0,
                    },
                }
            }
            // READ of the cooperation record: the 2-11-6 header, then the record
            (0x28, Some(0x87)) => {
                let Data::In(buf) = data else {
                    panic!("READ should supply an incoming buffer");
                };
                let mut reply = vec![0x87, 8];
                reply.extend((CooperativeAction::LENGTH as u32).to_be_bytes());
                let mut record = [0u8; CooperativeAction::LENGTH];
                record[0] = job;
                reply.extend(record);
                let n = reply.len().min(buf.len());
                buf[..n].copy_from_slice(&reply[..n]);
                Completion {
                    status: Status::Good,
                    sense: None,
                    transferred: n,
                }
            }
            _ => panic!("the unit was not expecting {cdb:02X?}"),
        },
    );

    let mut caps = crate::scan::window::tests::caps();
    caps.features.data_types |= DataTypes::COOP_PARAMS_READ;
    let session = Session {
        divisor: caps.address.x_axis.dpi_range.last,
        caps,
        transport: Box::new(unit),
        frames: None,
        type2_strip_frames: Vec::new(),
        curves: None,
        reserved: false,
        unread: None,
        medium_changes: 0,
        activity_observer: None,
    };
    (session, scans)
}

fn scan(session: &mut Session) -> Result<(Completion, Vec<CooperativeAction>), Error> {
    block_on(session.run_handshake(&SCAN, Data::None, Duration::from_secs(5)))
}

fn ls5000() -> Session {
    use crate::protocol::caps::set_window::{AnalogControl, ScanKind, ScanMode};

    let (mut session, _) = asking(|| None);
    session.caps.identity.product = "LS-5000 ED".into();
    session.caps.adapter = Some("Mount".into());
    session.caps.address.x_axis.dpi_range.start = 285;
    session.caps.address.y_axis.dpi_range.start = 285;
    session.caps.set_window.kind = ScanKind::IMAGE;
    session.caps.set_window.mode = ScanMode::NORMAL_QUALITY | ScanMode::MULTI_READING;
    session.caps.set_window.aic = AnalogControl::EXPOSURE_VALUE;
    session.caps.set_window.exposure = (1..=crate::scan::meter::MAX_EXPOSURE).into();
    session
}

#[test]
fn checking_for_loaded_film_reads_a_pending_mechanical_diagnostic() {
    let mut commands = [0x00, 0x1d].into_iter();
    let mut session = ls5000();
    session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
        assert_eq!(Some(cdb[0]), commands.next());
        assert!(matches!(data, Data::None));
        let (key, asc, ascq) = if cdb[0] == 0x00 {
            (0x02, 0x04, 0x02)
        } else {
            (0x04, 0x53, 0x00)
        };
        Completion {
            status: Status::CheckCondition,
            transferred: 0,
            sense: Some(Sense {
                key,
                asc,
                ascq,
                tsc: Some(0),
                ili: false,
                information: None,
                raw: Vec::new(),
            }),
        }
    }));
    let Err(Error::Device(fault)) = block_on(session.media_loaded()) else {
        panic!("expected the scanner fault");
    };
    assert!(matches!(
        *fault,
        Fault::Reported(Failure::Feed, Some(Sense { asc: 0x53, .. }))
    ));
}

fn reply_with_windows(buf: &mut [u8], windows: &mut Vec<crate::protocol::window::Window>) {
    use crate::protocol::window::{self, SetWindowHeader};

    let mut reply = SetWindowHeader {
        descriptor_length: window::LENGTH as u16,
    }
    .to_bytes()
    .to_vec();
    let length = (reply.len() - 2 + window::LENGTH * windows.len()) as u16;
    reply[..2].copy_from_slice(&length.to_be_bytes());
    for window in windows.iter() {
        reply.extend(window.to_bytes());
    }
    if buf.len() > window::HEADER {
        windows.clear();
    }
    buf.copy_from_slice(&reply[..buf.len()]);
}

#[test]
fn an_unstaged_connection_does_not_reapply_windows_or_move_the_lens() {
    use crate::protocol::window::Window;

    let mut replay = probe::tests::Replay(probe::tests::pages("ls50"));
    let held = Window::try_from(
        include_bytes!("../../tests/fixtures/thumbnail_window/ls50/window_1.bin").as_slice(),
    )
    .unwrap();
    let mut windows = vec![held];
    let unit = Unit(move |cdb: &[u8], data: Data<'_>| {
        let transferred = match (cdb[0], data) {
            (0x12, data) => return replay.answer(cdb, data),
            (0x25, Data::In(buf)) => {
                reply_with_windows(buf, &mut windows);
                buf.len()
            }
            (0x15, Data::Out(list)) => list.len(),
            (0 | 0x16 | 0x17, Data::None) => 0,
            _ => panic!("unexpected command while connecting {cdb:02x?}"),
        };
        Completion {
            status: Status::Good,
            sense: None,
            transferred,
        }
    });
    let mut session = block_on(Session::open_unstaged(Box::new(unit))).unwrap();
    assert!(block_on(session.media_loaded()).unwrap());
    block_on(session.close()).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn checking_film_after_a_failed_abort_closes_the_old_pass_first() {
    let mut session = ls5000();
    session.caps.frames = None;
    let mut replies = [
        (0xC0, false), // The reader's drop could not abort.
        (0xC0, false), // The first retry still cannot abort.
        (0xC0, true),  // The next retry aborts before asking about the film.
        (0x00, true),  // Wait for the abort to finish.
        (0x00, true),  // Check that film is loaded.
    ]
    .into_iter();
    session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
        let (opcode, ok) = replies.next().expect("unexpected command");
        assert_eq!(cdb[0], opcode);
        assert!(matches!(data, Data::None));
        Completion {
            status: if ok {
                Status::Good
            } else {
                Status::CheckCondition
            },
            sense: (!ok).then(|| Sense {
                key: 5,
                asc: 0x24,
                ascq: 0,
                tsc: None,
                ili: false,
                information: None,
                raw: Vec::new(),
            }),
            transferred: 0,
        }
    }));
    let layout = crate::protocol::image::Layout::single_line(8, 8, vec![1, 2, 3]);
    drop(session.image_chunks(&layout).unwrap());
    assert!(session.unread.is_some());
    assert!(block_on(session.media_loaded()).is_err());
    assert!(session.unread.is_some());
    assert!(block_on(session.media_loaded()).unwrap());
    assert!(session.unread.is_none());
}

#[test]
fn disables_the_unload_timer_without_changing_its_delay() {
    use crate::protocol::{caps::other::ExecuteOps, data::Operation};

    let mut session = ls5000();
    session.caps.features.execute = ExecuteOps::of(&[Op::AutoUnloadTimer]);
    let mut expected = [0xe1, 0xe0, 0xc1, 0, 0xe1, 0xe1].into_iter();
    let mut setting = Operation {
        first: 900,
        second: 1,
        ..Default::default()
    };
    session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
        assert_eq!(Some(cdb[0]), expected.next());
        let transferred = match (cdb[0], data) {
            (0xe1, Data::In(buf)) => {
                assert_eq!(cdb, [0xe1, 0, 0xb4, 0, 0, 0, 0, 0, 9, 0]);
                buf.copy_from_slice(&setting.to_bytes());
                buf.len()
            }
            (0xe0, Data::Out(buf)) => {
                assert_eq!(cdb, [0xe0, 0, 0xb4, 0, 0, 0, 0, 0, 9, 0]);
                assert_eq!(
                    Operation::from_bytes(buf).unwrap(),
                    Operation {
                        second: 0,
                        ..setting
                    }
                );
                buf.len()
            }
            (0xc1, Data::None) => {
                setting.second = 0;
                0
            }
            (0, Data::None) => 0,
            _ => panic!("unexpected command {cdb:02x?}"),
        };
        Completion {
            status: Status::Good,
            sense: None,
            transferred,
        }
    }));
    assert!(block_on(session.disable_auto_unload()).unwrap());
    assert!(block_on(session.disable_auto_unload()).unwrap());
}

#[test]
fn setup_shading_follows_nikons_command_order_and_waits_for_completion() {
    for (empty_before, empty_after) in [(false, false), (true, false), (true, true), (false, true)]
    {
        let mut session = ls5000();
        session.caps.adapter = Some("6Strip".into());
        session.caps.features.execute =
            crate::protocol::caps::other::ExecuteOps::of(&[Op::SetupShading]);
        session.frames = Some(FrameTable::Boundary(crate::protocol::data::Boundary {
            frames: vec![],
        }));
        assert!(session.frames().is_some());
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
            let count = counted.fetch_add(1, Ordering::Relaxed);
            let (transferred, sense) = match (count, data) {
                (0 | 3 | 4, Data::None) => {
                    assert_eq!(cdb, &[0; 6]);
                    let sense = match count {
                        0 if empty_before => Some([0x3a, 0, 1]),
                        3 => Some([4, 1, 2]), // Correction data measurement in progress.
                        4 if empty_after => Some([0x3a, 0, 1]),
                        _ => None,
                    };
                    (0, sense)
                }
                (1, Data::Out(bytes)) => {
                    assert_eq!(cdb, &[0xE0, 0, 0xB0, 0, 0, 0, 0, 0, 9, 0]);
                    assert_eq!(bytes, &[0; 9]);
                    (bytes.len(), None)
                }
                (2, Data::None) => {
                    assert_eq!(cdb, &[0xC1, 0, 0, 0, 0, 0]);
                    (0, None)
                }
                _ => panic!("unexpected command {cdb:02X?}"),
            };
            Completion {
                status: if sense.is_some() {
                    Status::CheckCondition
                } else {
                    Status::Good
                },
                sense: sense.map(|[asc, ascq, tsc]| Sense {
                    key: 2,
                    asc,
                    ascq,
                    tsc: Some(tsc),
                    ili: false,
                    information: None,
                    raw: Vec::new(),
                }),
                transferred,
            }
        }));
        let (tx, rx) = std::sync::mpsc::channel();
        session.on_activity(move |activity| tx.send(activity).unwrap());
        let result = block_on(session.setup_shading(Duration::from_secs(5)));
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [Some(Activity::MeasuringCorrection), None]
        );
        if !empty_before && empty_after {
            assert!(matches!(result, Err(Error::Media(Intervention::NoMedium))));
        } else {
            result.unwrap();
        }
        assert_eq!(calls.load(Ordering::Relaxed), 5);
        assert!(session.frames().is_none());
    }
}

/// Before a multi-reading pass, the LS-50 asks for Averaging, Truncate, then
/// Averaging again. Its truncation job clears the averaging flag
#[test]
fn a_job_can_come_back_after_another() {
    let mut jobs = [0x02, 0x06, 0x02].into_iter();
    let (mut session, scans) = asking(move || jobs.next());
    let (_, cooperations) = scan(&mut session).expect("the scan starts");
    let kinds: Vec<Coop> = cooperations.iter().map(CooperativeAction::kind).collect();
    assert_eq!(kinds, [Coop::Averaging, Coop::Truncate, Coop::Averaging]);
    assert_eq!(scans.load(Ordering::Relaxed), 4);
}

/// Reading the record and re-issuing did not satisfy the job, so asking a
/// third time would get the same answer
#[test]
fn the_same_job_straight_back_is_refused() {
    let mut jobs = [0x02, 0x02].into_iter();
    let (mut session, scans) = asking(move || jobs.next());
    assert!(matches!(
        scan(&mut session),
        Err(Error::Unsupported {
            op: "host cooperation",
            ..
        })
    ));
    assert_eq!(scans.load(Ordering::Relaxed), 2);
}

/// Two jobs that alternate with no end stop at the cap
#[test]
fn a_cycle_of_jobs_stops_at_the_cap() {
    let mut jobs = [0x02, 0x06].into_iter().cycle();
    let (mut session, scans) = asking(move || jobs.next());
    assert!(matches!(
        scan(&mut session),
        Err(Error::Unsupported {
            op: "host cooperation",
            ..
        })
    ));
    assert_eq!(scans.load(Ordering::Relaxed), MAX_COOPERATION + 1);
}
