use super::*;

pub(super) async fn handle(
    connection: &mut Option<Connection>,
    command: Command,
    report: &Reporter,
) -> Result<String> {
    match command {
        Command::LoadBlank(slot, path) => {
            let blank = calibration::Blank::load(&path)?;
            report.check()?;
            report.emit(Event::Blank(slot, blank));
            Ok("Blank scan loaded".into())
        }
        Command::Connect(device) => connect(connection, device, report).await,
        Command::Disconnect => {
            if let Some(previous) = connection.take() {
                report.emit(Event::Disconnected);
                previous.session.close().await?;
            }
            Ok("Scanner disconnected".into())
        }
        Command::OpenScan { path, selection } => open_scans(path, selection, report),
        Command::UpdateTiff(update) => {
            let target = update.write(|| report.check())?;
            let status = format!(
                "Saved {} · ICE {}",
                update.path.display(),
                update.mode.name()
            );
            report.emit(Event::UpdatedTiff(update, target));
            Ok(status)
        }
        Command::ReviewIce(path, mode, version) => {
            report.check()?;
            let image = preview::review_ice(&path, mode, version)?;
            report.check()?;
            report.emit(Event::ReviewedIce(path, image, mode));
            Ok(format!("{} ICE preview ready", mode.quality().name()))
        }
        Command::ExportTiff(path) => {
            let tiff = roll::matching_tiff(&path)?;
            export_matching_tiff(connection, path, report)?;
            Ok(format!("Saved {}", tiff.display()))
        }
        Command::ExportTiffCopy {
            source,
            version,
            folder,
            ice,
        } => export_copy(source, version, folder, ice, report),
        Command::ExportBatchIce {
            sources,
            folder,
            mode,
        } => {
            let jobs = sources
                .iter()
                .map(|path| (path.as_path(), BatchTiff::Nkscan(mode)));
            export_tiff_batch(&folder, &sources, jobs, Vec::new(), report)
        }
        Command::ExportMissingTiffs(paths) => export_missing(connection, paths, report),
        Command::ResumeTiffs(jobs) => resume_tiffs(connection, jobs, report),
        Command::ExportHdri {
            tiff_inputs,
            sources,
            selection,
            folder,
            gamma,
        } => export_hdri(tiff_inputs, sources, selection, folder, gamma, report),
        command => {
            let connection = connection.as_mut().context("Connect a scanner first.")?;
            scanner_command(connection, command, report).await
        }
    }
}

async fn scanner_command(
    connection: &mut Connection,
    command: Command,
    report: &Reporter,
) -> Result<String> {
    if matches!(
        command,
        Command::CheckAdapter
            | Command::PollFilm
            | Command::Autofocus(_)
            | Command::CheckFrame(_)
            | Command::Discover { .. }
            | Command::Eject
            | Command::ReadShading
            | Command::Calibrate
            | Command::Preview { .. }
            | Command::CheckFocus(_)
            | Command::Scan { .. }
            | Command::SetStripOffset { .. }
    ) && connection.refresh_adapter(report).await?
        && !matches!(command, Command::CheckAdapter | Command::PollFilm)
    {
        return Ok("Adapter changed. Check the capture settings.".into());
    }
    match command {
        Command::CheckAdapter | Command::PollFilm => {
            let presence = if is_manual_mount(connection.session.capabilities()) {
                let loaded = connection.manual_frame_loaded(report).await?;
                if !loaded
                    || connection.strip.as_ref().is_some_and(|strip| {
                        strip.generation != connection.session.medium_changes()
                    })
                {
                    connection.staged = None;
                    connection.clear_strip(report);
                }
                Some(loaded)
            } else if matches!(command, Command::PollFilm)
                && watches_strip(connection.session.capabilities())
            {
                Some(connection.session.media_loaded().await?)
            } else {
                None
            };
            report.emit(Event::AdapterChecked(presence));
            Ok(String::new())
        }
        Command::ReadShading => {
            let tables = calibration::Tables::read(&mut connection.session).await?;
            report.emit(Event::Shading(calibration::View::Current, tables));
            Ok("Shading tables read".into())
        }
        Command::Calibrate => connection.calibrate(report).await,
        Command::CheckFrame(film) => connection.check_frame(film, report).await,
        Command::Discover { film, .. } if is_manual_mount(connection.session.capabilities()) => {
            connection.check_frame(film, report).await
        }
        Command::Discover {
            film,
            format,
            on_insert,
        } => connection.discover(film, format, on_insert, report).await,
        Command::Autofocus(job) => autofocus(connection, job, report).await,
        Command::ClearRollExposure => {
            connection.roll_exposure = None;
            Ok("Exposure unlocked".into())
        }
        Command::StartNewRoll => {
            connection.roll_exposure = None;
            if let Some(strip) = &mut connection.strip {
                strip
                    .previews
                    .iter_mut()
                    .for_each(|preview| *preview = None);
                strip.preview_exposures.fill(None);
                strip.scan_exposures.fill(None);
            }
            Ok("New roll ready".into())
        }
        Command::SetStripOffset { index, offset } => {
            connection.set_strip_offset(index, offset, report).await
        }
        Command::Preview {
            job,
            output,
            infrared,
        } => connection.preview(&job, output, infrared, report).await,
        Command::CheckFocus(job) => connection.check_focus(&job, report).await,
        Command::Scan {
            layout,
            jobs,
            folder,
            prefix,
            number_from,
            lock_exposure,
            output,
            gamma,
        } => {
            report.check()?;
            connection
                .scan(
                    jobs,
                    ScanNaming {
                        layout,
                        basename: folder.join(prefix),
                        number_from,
                    },
                    lock_exposure,
                    output,
                    gamma,
                    report,
                )
                .await
        }
        Command::Eject => {
            if !connection.session.eject().await? {
                bail!("This adapter has no motorised eject.");
            }
            connection.strip = None;
            connection.staged = None;
            report.emit(Event::StripCleared);
            let media = eject_media(connection.session.capabilities());
            Ok(format!("Ejected. Remove the {media} from the scanner."))
        }
        _ => unreachable!(),
    }
}

fn focus_request(job: &Job) -> nkscan::scan::focus::Focus {
    preview::focus(job.focus, preview::FULL, FocusMode::Auto)
}

async fn autofocus(connection: &mut Connection, job: Job, report: &Reporter) -> Result<String> {
    connection.check_strip(report).await?;
    let strip = connection.strip.as_ref().context("Find frames first.")?;
    let rect = *strip
        .frames
        .get(job.index)
        .context("Frame no longer available.")?;
    report.check()?;
    let (focused, position) =
        frame::focus_frame(&mut connection.session, rect, focus_request(&job)).await?;
    ensure!(
        strip.generation == connection.session.medium_changes(),
        "Film changed during autofocus."
    );
    report.check()?;
    report.emit(Event::CaptureFocus(
        job.index,
        focused,
        position,
        FocusMode::Auto,
    ));
    ensure!(focused == Focused::Yes, "Autofocus did not reach focus.");
    Ok(format!("Frame {} focused", job.index + 1))
}

fn open_scans(path: PathBuf, selection: Vec<PathBuf>, report: &Reporter) -> Result<String> {
    let mut nkscan_paths = Vec::new();
    let mut hdri_paths = Vec::new();
    let mut tiff_inputs = HashMap::new();
    for source in &selection {
        report.check()?;
        if raw_tiff::is_tiff(source) {
            if let Ok(mut raw) = raw_tiff::Source::open(source) {
                tiff_inputs.insert(source.clone(), raw.input());
                hdri_paths.push(source.clone());
            }
            continue;
        }
        match dng_source(source) {
            Ok(DngSource::Nkscan) => nkscan_paths.push(source.clone()),
            Ok(DngSource::SilverFast) => hdri_paths.push(source.clone()),
            _ => {}
        }
    }
    if !nkscan_paths.is_empty() {
        report.emit(Event::ArchiveSelection(nkscan_paths));
    }
    if !hdri_paths.is_empty() {
        report.emit(Event::HdriSelection(hdri_paths, tiff_inputs));
    }
    let image = preview::open_scan(&path)
        .map_err(|error| anyhow::anyhow!("Couldn’t open this scan.\n{error:#}"))?;
    report.emit(Event::Opened(path, image));
    Ok("Scan opened".into())
}

fn export_copy(
    source: PathBuf,
    version: preview::ScanVersion,
    folder: PathBuf,
    ice: TiffIce,
    report: &Reporter,
) -> Result<String> {
    report.check()?;
    let name = ice.filename(&source)?;
    let tiff = folder.join(&name);
    ensure!(
        !tiff_already_saved(&tiff)?,
        "{} already exists.",
        tiff.display()
    );
    let (scan, info, _) = preview::read_dng(&source, Some(version))?;
    export_capture(
        MasterScan { scan, info },
        &tiff,
        ice,
        format!("Exporting {}", name.to_string_lossy()),
        report,
    )?;
    Ok(format!("Saved {}", tiff.display()))
}

fn export_missing(
    connection: &mut Option<Connection>,
    paths: Vec<PathBuf>,
    report: &Reporter,
) -> Result<String> {
    let (mut saved, mut kept, mut skipped) = (0, 0, 0);
    let mut failures = Vec::new();
    for path in paths {
        report.check()?;
        let filename = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let result = match archive_tiff(&path) {
            Ok(ArchiveTiff::Missing) => export_matching_tiff(connection, path, report),
            Ok(ArchiveTiff::Exists) => {
                kept += 1;
                report.emit(Event::ExportedTiff(path));
                continue;
            }
            Ok(ArchiveTiff::OtherFormat) => {
                skipped += 1;
                continue;
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => saved += 1,
            Err(error) => {
                report.check()?;
                failures.push(format!("{filename} · {error:#}"));
            }
        }
    }
    let mut summary = if saved == 1 {
        "1 TIFF saved".to_owned()
    } else {
        format!("{saved} TIFFs saved")
    };
    if kept > 0 {
        summary.push_str(&format!(" · {kept} existing kept"));
    }
    if skipped > 0 {
        summary.push_str(&format!(" · {skipped} from other formats skipped"));
    }
    finish_tiff_exports(summary, failures)
}

fn resume_tiffs(
    connection: &mut Option<Connection>,
    jobs: Vec<(usize, PathBuf)>,
    report: &Reporter,
) -> Result<String> {
    let mut saved = 0;
    let mut failures = Vec::new();
    for (index, path) in jobs {
        report.check()?;
        let mut archive = Some(path);
        let tracked = connection
            .as_mut()
            .and_then(|connection| connection.strip.as_mut())
            .and_then(|strip| strip.pending_masters.get_mut(index))
            .filter(|pending| **pending == archive);
        match finish_frame_tiff(index, tracked.unwrap_or(&mut archive), None, report)? {
            FrameResult::Saved => saved += 1,
            FrameResult::BaseOnly(error) => return Err(error),
            FrameResult::TiffPending(error) => {
                failures.push(format!("Frame {} · {error:#}", index + 1));
            }
        }
    }
    let summary = if saved == 1 {
        "TIFF saved".to_owned()
    } else {
        format!("{saved} TIFFs saved")
    };
    finish_tiff_exports(summary, failures)
}

fn export_hdri(
    tiff_inputs: HashMap<PathBuf, raw_tiff::Input>,
    sources: Vec<(PathBuf, HdriSettings)>,
    selection: Vec<PathBuf>,
    folder: PathBuf,
    gamma: hdri::TiffGamma,
    report: &Reporter,
) -> Result<String> {
    let mut failures = Vec::new();
    let mut hdri_sources = Vec::new();
    for (source, settings) in &sources {
        report.check()?;
        if raw_tiff::is_tiff(source) {
            if let Some(input) = tiff_inputs.get(source) {
                hdri_sources.push((
                    source.as_path(),
                    BatchTiff::Imported(*settings, gamma, Some(*input)),
                ));
            } else {
                failures.push(format!(
                    "{} · Open the original TIFF with infrared",
                    source.display()
                ));
            }
            continue;
        }
        match dng_source(source) {
            Ok(DngSource::Nkscan) => {}
            Ok(DngSource::SilverFast) => hdri_sources.push((
                source.as_path(),
                BatchTiff::Imported(*settings, gamma, None),
            )),
            Ok(DngSource::Other) => failures.push(format!(
                "{} · Missing capture DPI in HDRi metadata",
                source.display()
            )),
            Err(error) => failures.push(format!("{} · {error:#}", source.display())),
        }
    }
    export_tiff_batch(
        &folder,
        &selection,
        hdri_sources.into_iter(),
        failures,
        report,
    )
}

async fn connect(
    connection: &mut Option<Connection>,
    device: Device,
    report: &Reporter,
) -> Result<String> {
    if let Some(previous) = connection.take() {
        previous.session.close().await?;
    }
    let mut transport = device.open().await?;
    let usb = transport.read_usb_info().await;
    let mut session = Session::open_unstaged(transport).await?;
    let observer = report.clone();
    session.on_activity(move |activity| {
        observer.emit(Event::Activity(activity.map(|state| match state {
            Activity::Initializing => "Starting scanner",
            Activity::MovingMechanism => "Adapter moving",
            Activity::MeasuringCorrection => "Measuring correction data",
            Activity::AutoShadingOrWb => "Measuring shading or white balance",
            Activity::ActivatingOperation => "Scanner working",
            Activity::TargetBusy => "Scanner busy",
            Activity::Unreported => "Waiting for scanner",
        })));
    });
    let message = connected(session.capabilities(), usb.clone(), report);
    *connection = Some(Connection {
        usb,
        staged: None,
        roll_exposure: None,
        session,
        strip: None,
    });
    Ok(message.into())
}
