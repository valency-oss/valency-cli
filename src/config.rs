use std::ffi::OsString;
use std::io;
use std::path::PathBuf;

/// `~/.config/valency/<name>`, or `%APPDATA%\valency\<name>` on Windows.
pub fn file(name: &str) -> io::Result<PathBuf> {
    let base = ConfigBase::THIS_PLATFORM;
    base.file(std::env::var_os(base.var()), name)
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
}
