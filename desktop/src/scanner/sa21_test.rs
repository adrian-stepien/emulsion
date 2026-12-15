//! Opt-in test on a physical LS-5000, using the same command path as the GUI.
use super::*;

#[test]
#[ignore = "requires the SA-21 with slides loaded and NKSCAN_TEST_OUTPUT set to a test directory"]
fn sa21_multi_exposure_ice() -> Result<()> {
    scan_slide(0, SA21_FRAME_LENGTH)
}

#[test]
#[ignore = "requires the SA-21 with slides loaded and NKSCAN_TEST_OUTPUT set to a test directory"]
fn sa21_fine_position_multi_exposure_ice() -> Result<()> {
    scan_slide(1, SA21_FINE_LENGTH)
}

fn scan_slide(offset: i32, expected_width: u32) -> Result<()> {
    let output =
        PathBuf::from(std::env::var_os("NKSCAN_TEST_OUTPUT").context("set NKSCAN_TEST_OUTPUT")?);
    let output = if offset == 0 {
        output
    } else {
        output.join("Fine position")
    };
    fs::create_dir_all(&output)?;
    let folder = output.join("Slide");
    fs::create_dir(&folder)?;
    let (send, events) = mpsc::channel();
    let report = Reporter {
        send,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let observer = std::thread::spawn(move || {
        let start = Instant::now();
        let mut prior = String::new();
        let mut archived = None;
        for event in events {
            match event {
                Event::Archived(_, path) => archived = Some(path),
                Event::Progress(label, _) | Event::FinishingFile(label) if label != prior => {
                    eprintln!("{:.3} s   {label}", start.elapsed().as_secs_f64());
                    prior = label;
                }
                Event::CaptureFocus(_, _, pos, _) => eprintln!("Focus {pos:?}"),
                Event::Saved(_, path) => eprintln!(
                    "{:.3} s   Saved {}",
                    start.elapsed().as_secs_f64(),
                    path.display()
                ),
                _ => {}
            }
        }
        archived
    });
    pollster::block_on(async {
        let device = device::list()
            .await
            .into_iter()
            .find(|d| d.model == Some(Model::Ls5000))
            .context("No LS-5000")?;
        let mut conn = None;
        handle(&mut conn, Command::Connect(device), &report).await?;
        let result = async {
            let s = &mut conn.as_mut().unwrap().session;
            ensure!(matches!(
                s.capabilities().adapter.as_deref(),
                Some("Strip" | "6Strip")
            ));
            ensure!(s.media_loaded().await? && s.disable_auto_unload().await?);
            eprintln!("SA-21 loaded, automatic unload disabled");
            let discover = Command::Discover {
                film: Film::Positive,
                format: None,
                on_insert: false,
            };
            eprintln!("{}", handle(&mut conn, discover, &report).await?);
            if offset != 0 {
                let adjust = Command::SetStripOffset { index: 0, offset };
                eprintln!("{}", handle(&mut conn, adjust, &report).await?);
            }
            let job = Job {
                index: 0,
                settings: Settings {
                    multi_exposure: true,
                    ice: Some(Mode::Normal),
                    ..Default::default()
                },
                crop: preview::FULL,
                focus: None,
            };
            let command = Command::Scan {
                layout: crate::roll::Layout::Split,
                jobs: vec![job],
                folder,
                prefix: "Frame".into(),
                number_from: None,
                lock_exposure: true,
                output: Output::MasterAndTiff,
                gamma: hdri::TiffGamma::Gamma22,
            };
            let start = Instant::now();
            let status = handle(&mut conn, command, &report).await?;
            eprintln!(
                "{status} in {:.3}s including focus, metering, both scans and export",
                start.elapsed().as_secs_f64()
            );
            let c = conn.as_mut().unwrap();
            let base = &c.roll_exposure.as_ref().context("Missing base exposure")?.1;
            let long = Exposures::read(&c.session.windows().await?);
            eprintln!("Locked base {base:?}, last window {long:?}");
            for ch in [Channel::Red, Channel::Green, Channel::Blue] {
                ensure!(base.get(ch).unwrap() * 4 == long.get(ch).unwrap());
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let loaded = conn.as_mut().unwrap().session.media_loaded().await;
        eprintln!("Film loaded at release {loaded:?}");
        handle(&mut conn, Command::Disconnect, &report).await?;
        result?;
        ensure!(loaded?);
        Ok::<_, anyhow::Error>(())
    })?;
    drop(report);
    let master = observer.join().unwrap().context("Missing DNG")?;
    let (scan, info, version) = preview::read_dng(&master, None)?;
    let metadata = scan.metadata.as_ref().context("Missing metadata")?;
    ensure!(
        info.multi_exposure == Some(hdri::ExposureStep::Two)
            && metadata.ice == Some(Quality::Normal)
            && metadata.calibration.is_some()
    );
    ensure!(
        scan.dpi == 4000 && scan.ir.len() == scan.rgb[0].len() && scan.ir.iter().any(|&v| v != 0)
    );
    let readout = info.readout.context("Missing scanner readout")?;
    ensure!(
        readout.lines == 2 && readout.samples == 1 && scan.dimensions == (expected_width, 3946),
        "Expected a {expected_width}-pixel two-line scan at 1×, got {readout:?} at {:?}",
        scan.dimensions
    );
    eprintln!("Read back {:?} RGB+IR, {:?}", scan.dimensions, info);
    drop(scan);
    let (send, _events) = mpsc::channel();
    let report = Reporter {
        send,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    ensure!(pending_tiff_matches(
        read_master(&master)?,
        &roll::matching_tiff(&master)?,
        &report
    )?);
    eprintln!("Normal ICE re-export matches original TIFF byte for byte");
    for quality in [None, Some(Quality::Fine)] {
        let ice = TiffIce::Override(quality.map(Into::into));
        let file = output.join(ice.filename(&master)?);
        export_capture(
            read_master(&master)?,
            &file,
            ice,
            "Testing ICE".into(),
            &report,
        )?;
        eprintln!("Exported {}", file.display());
    }
    ensure!(preview::ScanVersion::read(&File::open(&master)?)? == version);
    Ok(())
}
