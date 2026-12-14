use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use crate::answers::StalePdf;
use crate::valency_toml::FileError;

pub fn file(name: &str) -> io::Result<PathBuf> {
    let base = ConfigBase::THIS_PLATFORM;
    base.file(std::env::var_os(base.var()), name)
}

pub const CONFIG_FILE: &str = "config.toml";

/// `stale_pdf` in the user's `config.toml`, beside `authors.json`. No file, or no home folder
/// to find it in, sets nothing.
pub fn stale_pdf() -> Result<Option<StalePdf>, FileError> {
    match file(CONFIG_FILE) {
        Ok(path) => stale_pdf_at(&path),
        Err(_) => Ok(None),
    }
}

pub fn stale_pdf_at(path: &Path) -> Result<Option<StalePdf>, FileError> {
    #[derive(serde::Deserialize)]
    struct Config {
        stale_pdf: Option<StalePdf>,
    }
    match crate::valency_toml::parse::<Config>(path) {
        Ok(config) => Ok(config.stale_pdf),
        Err(FileError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

#[derive(Clone, Copy)]
enum ConfigBase {
    Home,
    AppData,
}

impl ConfigBase {
    const THIS_PLATFORM: ConfigBase = if cfg!(windows) {
        ConfigBase::AppData
    } else {
        ConfigBase::Home
    };

    fn var(self) -> &'static str {
        match self {
            ConfigBase::Home => "HOME",
            ConfigBase::AppData => "APPDATA",
        }
    }

    fn file(self, value: Option<OsString>, name: &str) -> io::Result<PathBuf> {
        let value = value.filter(|value| !value.is_empty()).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} is not set, so valency can't find {name}", self.var()),
            )
        })?;
        let config = match self {
            ConfigBase::Home => PathBuf::from(value).join(".config"),
            ConfigBase::AppData => PathBuf::from(value),
        };
        Ok(config.join("valency").join(name))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn files_live_under_dot_config_or_appdata() {
        let home = ConfigBase::Home
            .file(Some("/home/ada".into()), "authors.json")
            .unwrap();
        assert_eq!(home, Path::new("/home/ada/.config/valency/authors.json"));
        let appdata = ConfigBase::AppData
            .file(Some("C:/Users/ada/AppData/Roaming".into()), "authors.json")
            .unwrap();
        assert_eq!(
            appdata,
            Path::new("C:/Users/ada/AppData/Roaming/valency/authors.json")
        );
        let err = ConfigBase::Home
            .file(Some("".into()), "authors.json")
            .unwrap_err();
        assert!(err.to_string().contains("HOME is not set"), "{err}");
    }

    #[test]
    fn stale_pdf_comes_from_config_toml_and_a_missing_file_sets_nothing() {
        use crate::answers::StalePdf;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(stale_pdf_at(&path).unwrap(), None);
        std::fs::write(&path, "stale_pdf = \"stop\"\nsomething_newer = 1\n").unwrap();
        assert_eq!(stale_pdf_at(&path).unwrap(), Some(StalePdf::Stop));
        std::fs::write(&path, "# nothing set\n").unwrap();
        assert_eq!(stale_pdf_at(&path).unwrap(), None);
        std::fs::write(&path, "stale_pdf = \"sometimes\"\n").unwrap();
        let err = stale_pdf_at(&path).unwrap_err().to_string();
        assert!(err.contains("config.toml:1:"), "{err}");
    }
}
