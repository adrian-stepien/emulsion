use crate::scanner::Output;
use anyhow::Result;
use nkscan::scan::profile::Film;
use serde::{Deserialize, Serialize};
use std::{
    env,
    ffi::OsString,
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

#[derive(Deserialize, Serialize)]
#[serde(remote = "Film", rename_all = "snake_case")]
pub enum FilmType {
    Negative,
    Positive,
    Kodachrome,
    MonochromeNegative,
}

#[derive(Deserialize, Serialize)]
#[serde(default)]
pub struct SavePreferences {
    pub layout: crate::roll::Layout,
    pub output: Output,
    pub rgb_only: bool,
    pub linear_tiff: bool,
    pub folder: Option<OsString>,
    #[serde(with = "FilmType")]
    pub film: Film,
    pub slide_multi_exposure: bool,
    pub adaptive_exposure: bool,
    pub independent_rgb: bool,
}

impl Default for SavePreferences {
    fn default() -> Self {
        Self {
            layout: Default::default(),
            output: Output::default(),
            rgb_only: false,
            linear_tiff: false,
            folder: None,
            film: Film::Negative,
            slide_multi_exposure: false,
            adaptive_exposure: false,
            independent_rgb: false,
        }
    }
}

pub fn path() -> Option<PathBuf> {
    use eframe::egui::os::OperatingSystem;

    let config = match OperatingSystem::from_target_os() {
        OperatingSystem::Mac => env::home_dir()?.join("Library").join("Application Support"),
        OperatingSystem::Windows => PathBuf::from(env::var_os("APPDATA")?),
        OperatingSystem::Nix => env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| env::home_dir().map(|home| home.join(".config")))?,
        _ => return None,
    };
    config.is_absolute().then(|| import_preferences(&config))
}

fn import_preferences(config: &Path) -> PathBuf {
    let path = config.join("Emulsion").join("save.json");
    let legacy = config.join("nkscan").join("save.json");
    if !path.exists()
        && legacy.is_file()
        && let Ok(old) = SavePreferences::read(&legacy)
    {
        let _ = old.write(&path);
    }
    path
}

impl SavePreferences {
    pub fn read(path: &Path) -> Result<Self> {
        match File::open(path) {
            Ok(file) => Ok(serde_json::from_reader(std::io::BufReader::new(file))?),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn write(&self, path: &Path) -> Result<()> {
        let directory = path
            .parent()
            .filter(|directory| !directory.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(directory)?;
        let mut pending = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer_pretty(&mut pending, self)?;
        pending.write_all(b"\n")?;
        pending.as_file().sync_all()?;
        pending.persist(path)?;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn imports_once_and_leaves_the_legacy_file_in_place() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("nkscan/save.json");
        SavePreferences {
            film: Film::Positive,
            slide_multi_exposure: true,
            ..Default::default()
        }
        .write(&old)
        .unwrap();
        let bytes = fs::read(&old).unwrap();
        let path = import_preferences(root.path());
        let current = SavePreferences::read(&path).unwrap();
        assert_eq!(current.film, Film::Positive);
        assert!(current.slide_multi_exposure);
        SavePreferences::default().write(&path).unwrap();
        assert_eq!(
            SavePreferences::read(&import_preferences(root.path()))
                .unwrap()
                .film,
            Film::Negative
        );
        assert_eq!(bytes, fs::read(&old).unwrap());
    }

    #[test]
    fn keeps_non_unicode_output_folder_names() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("save.json");
        let folder = OsString::from_vec(b"/scans/roll-\xff".to_vec());
        SavePreferences {
            output: Output::TiffOnly,
            linear_tiff: true,
            folder: Some(folder.clone()),
            ..Default::default()
        }
        .write(&path)
        .unwrap();
        let restored = SavePreferences::read(&path).unwrap();
        assert!(restored.output == Output::TiffOnly && restored.linear_tiff);
        assert_eq!(restored.folder.as_ref(), Some(&folder));
    }
}
