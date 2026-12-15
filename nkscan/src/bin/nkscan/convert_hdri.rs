#[cfg(test)]
mod tests;

use crate::{cancel, cli::ConvertHdri};
use anyhow::{Context, Result, bail, ensure};
use nkscan::scan::{hdri, profile::OutputGamma};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
};

pub fn run(args: ConvertHdri) -> Result<()> {
    if let Some(gamma) = args.gamma {
        ensure!(
            OutputGamma::new(gamma).is_some(),
            "--gamma must be positive and finite"
        );
    }
    let sources = inputs(&args.input)?;
    fs::create_dir_all(&args.output_dir)
        .with_context(|| format!("creating {}", args.output_dir.display()))?;

    let mut destinations = HashSet::new();
    let jobs = sources
        .into_iter()
        .map(|source| {
            let dest = args
                .output_dir
                .join(source.file_name().context("input needs a filename")?)
                .with_extension("tiff");
            ensure!(
                destinations.insert(dest.clone()),
                "more than one input would write {}",
                dest.display()
            );
            match dest.symlink_metadata() {
                Ok(_) => bail!("output already exists: {}", dest.display()),
                Err(err) if err.kind() == ErrorKind::NotFound => Ok((source, dest)),
                Err(err) => Err(err).with_context(|| format!("checking {}", dest.display())),
            }
        })
        .collect::<Result<Vec<_>>>()?;

    for (source, dest) in jobs {
        ensure!(!cancel::requested(), "conversion cancelled");
        println!("Converting {}", source.display());
        let file = File::open(&source).with_context(|| format!("opening {}", source.display()))?;
        let (scan, preview_gain) = hdri::read_with_preview_gain(file)
            .with_context(|| format!("unsupported or unreadable HDRi DNG {}", source.display()))?;
        let film = scan
            .metadata
            .as_ref()
            .map(|metadata| metadata.film)
            .or(args.film)
            .context("specify --film for HDRi masters without saved film settings")?;
        let mut ice = args.ice.map_or_else(
            || scan.metadata.as_ref().and_then(|metadata| metadata.ice),
            |ice| ice.quality(),
        );
        if ice.is_some()
            && let Some(reason) = film.ls5000_ice_warning()
        {
            eprintln!("Digital ICE off. {reason}");
            ice = None;
        }
        let gamma = args.gamma.unwrap_or_else(|| {
            scan.metadata
                .as_ref()
                .map_or(1.0, |metadata| metadata.gamma.value())
        });
        let dpi = scan.dpi;
        ensure!(!cancel::requested(), "conversion cancelled");
        let (width, height) = scan
            .export_tiff_with_master_preview(&dest, film, ice, gamma, preview_gain)
            .with_context(|| format!("converting {}", source.display()))?;
        println!("Wrote {} ({width} × {height}, {dpi} dpi)", dest.display());
    }
    Ok(())
}

fn inputs(input: &Path) -> Result<Vec<PathBuf>> {
    let metadata = input
        .metadata()
        .with_context(|| format!("opening {}", input.display()))?;
    if metadata.is_file() && is_dng(input) {
        return Ok(vec![input.to_owned()]);
    }
    ensure!(
        metadata.is_dir(),
        "expected a DNG file or a folder: {}",
        input.display()
    );
    let entries = fs::read_dir(input).with_context(|| format!("listing {}", input.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if is_dng(&path) && path.is_file() {
            files.push(path);
        }
    }
    files.sort_unstable();
    ensure!(!files.is_empty(), "no DNG files in {}", input.display());
    Ok(files)
}

fn is_dng(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("dng"))
}
