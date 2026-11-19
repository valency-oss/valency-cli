use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::answers::{Affiliation, Author, Email, Orcid, Person};
use crate::valency_toml::write_atomic;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BookEntry {
    pub given_names: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appears_as: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<Email>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orcid: Option<Orcid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affiliations: Vec<Affiliation>,
}

impl BookEntry {
    fn from_person(person: &Person) -> Self {
        BookEntry {
            given_names: person.given_names.clone(),
            family_name: person.family_name.clone(),
            appears_as: person.appears_as.clone(),
            email: person.email.clone(),
            orcid: person.orcid.clone(),
            affiliations: person.affiliations.clone(),
        }
    }

    /// A co-author from the book. `appears_as` stays behind: it is how an earlier paper
    /// printed the name.
    pub fn person(&self) -> Person {
        Person {
            given_names: self.given_names.clone(),
            family_name: self.family_name.clone(),
            appears_as: None,
            email: self.email.clone(),
            orcid: self.orcid.clone(),
            submitter: false,
            affiliations: self.affiliations.clone(),
        }
    }

    fn same_person(&self, other: &BookEntry) -> bool {
        let email = |entry: &BookEntry| entry.email.as_ref().map(|e| e.as_str().to_lowercase());
        name_key(self) == name_key(other) && email(self) == email(other)
    }
}

fn name_key(entry: &BookEntry) -> String {
    person_key(&entry.given_names, entry.family_name.as_deref())
}

pub fn person_key(given_names: &str, family_name: Option<&str>) -> String {
    let name = format!("{given_names} {}", family_name.unwrap_or(""));
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct BookFile {
    authors: Vec<BookEntry>,
}

#[derive(Debug)]
pub struct AuthorsBook {
    path: PathBuf,
    entries: Vec<BookEntry>,
}

impl AuthorsBook {
    pub fn open() -> io::Result<Self> {
        let base = ConfigBase::THIS_PLATFORM;
        Self::open_at(base.book_path(std::env::var_os(base.var()))?)
    }

    pub fn open_at(path: PathBuf) -> io::Result<Self> {
        let entries = load(&path)?;
        Ok(AuthorsBook { path, entries })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn entries(&self) -> &[BookEntry] {
        &self.entries
    }

    /// Merges into the book as it is on disk now, under a lock, so two `init`
    /// runs at once both keep their authors.
    pub fn add_confirmed(&mut self, authors: &[Author]) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut lock_path = self.path.clone().into_os_string();
        lock_path.push(".lock");
        let lock = fs::File::create(lock_path)?;
        lock.lock()?;
        self.entries = load(&self.path)?;
        for author in authors {
            let Author::Person(person) = author else {
                continue;
            };
            let mut entry = BookEntry::from_person(person);
            match self.entries.iter_mut().find(|e| e.same_person(&entry)) {
                Some(existing) => {
                    if entry.appears_as.is_none() {
                        entry.appears_as = existing.appears_as.take();
                    }
                    *existing = entry;
                }
                None => self.entries.push(entry),
            }
        }
        let file = BookFile {
            authors: self.entries.clone(),
        };
        let mut json = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
        json.push(b'\n');
        write_atomic(&self.path, &json)
    }
}

fn load(path: &Path) -> io::Result<Vec<BookEntry>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<BookFile>(&bytes)
            .map(|file| file.authors)
            .map_err(|err| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: {err}", path.display()),
                )
            }),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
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

    fn book_path(self, value: Option<OsString>) -> io::Result<PathBuf> {
        let value = value.filter(|value| !value.is_empty()).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "{} is not set, so valency can't find its author book",
                    self.var()
                ),
            )
        })?;
        let config = match self {
            ConfigBase::Home => PathBuf::from(value).join(".config"),
            ConfigBase::AppData => PathBuf::from(value),
        };
        Ok(config.join("valency").join("authors.json"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(given: &str, family: &str, email: Option<&str>, orcid: Option<&str>) -> Author {
        Author::Person(Person {
            given_names: given.into(),
            family_name: Some(family.into()),
            appears_as: None,
            email: email.map(|e| e.parse().unwrap()),
            orcid: orcid.map(|o| o.parse().unwrap()),
            submitter: false,
            affiliations: Vec::new(),
        })
    }

    #[test]
    fn confirming_a_person_keeps_how_an_earlier_paper_printed_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("authors.json");
        let mut printed = person("Charles", "Babbage", Some("cb@example.org"), None);
        if let Author::Person(p) = &mut printed {
            p.appears_as = Some("C. Babbage".into());
        }
        let mut book = AuthorsBook::open_at(path.clone()).unwrap();
        book.add_confirmed(&[printed]).unwrap();

        book.add_confirmed(&[person("Charles", "Babbage", Some("cb@example.org"), None)])
            .unwrap();

        let book = AuthorsBook::open_at(path).unwrap();
        assert_eq!(book.entries()[0].appears_as.as_deref(), Some("C. Babbage"));
    }

    #[test]
    fn add_dedupes_by_name_and_email_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("valency").join("authors.json");

        let mut book = AuthorsBook::open_at(path.clone()).unwrap();
        assert!(book.entries().is_empty());
        book.add_confirmed(&[
            person("Ada", "Lovelace", Some("ada@example.edu"), None),
            person("Charles", "Babbage", Some("cb@example.org"), None),
            Author::Organization {
                organization: crate::answers::OrgId("O_7f3k2m9q".into()),
            },
        ])
        .unwrap();

        let mut book = AuthorsBook::open_at(path.clone()).unwrap();
        book.add_confirmed(&[
            person(
                "ada ",
                "LOVELACE",
                Some("Ada@Example.edu"),
                Some("0000-0002-1825-0097"),
            ),
            person("Charles", "Babbage", Some("charles@example.com"), None),
        ])
        .unwrap();

        let book = AuthorsBook::open_at(path).unwrap();
        let names: Vec<_> = book
            .entries()
            .iter()
            .map(|e| (e.given_names.as_str(), e.email.as_ref().unwrap().as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("ada ", "Ada@Example.edu"),
                ("Charles", "cb@example.org"),
                ("Charles", "charles@example.com"),
            ]
        );
        assert_eq!(
            book.entries()[0].orcid.as_ref().map(Orcid::as_str),
            Some("0000-0002-1825-0097")
        );
    }

    #[test]
    fn the_book_lives_under_dot_config_or_appdata() {
        let home = ConfigBase::Home
            .book_path(Some("/home/ada".into()))
            .unwrap();
        assert_eq!(home, Path::new("/home/ada/.config/valency/authors.json"));
        let appdata = ConfigBase::AppData
            .book_path(Some("C:/Users/ada/AppData/Roaming".into()))
            .unwrap();
        assert_eq!(
            appdata,
            Path::new("C:/Users/ada/AppData/Roaming/valency/authors.json")
        );
        let err = ConfigBase::Home.book_path(Some("".into())).unwrap_err();
        assert!(err.to_string().contains("HOME is not set"), "{err}");
    }

    #[test]
    fn overlapping_sessions_keep_each_others_authors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("authors.json");
        let mut first = AuthorsBook::open_at(path.clone()).unwrap();
        let mut second = AuthorsBook::open_at(path.clone()).unwrap();
        first
            .add_confirmed(&[person("Ada", "Lovelace", Some("ada@example.edu"), None)])
            .unwrap();
        second
            .add_confirmed(&[person("Charles", "Babbage", Some("cb@example.org"), None)])
            .unwrap();
        let names: Vec<_> = AuthorsBook::open_at(path)
            .unwrap()
            .entries()
            .iter()
            .map(|e| e.given_names.clone())
            .collect();
        assert_eq!(names, ["Ada", "Charles"]);
        assert_eq!(second.entries().len(), 2);
    }

    #[test]
    fn a_corrupt_book_is_an_error_not_an_empty_book() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("authors.json");
        fs::write(&path, "{not json").unwrap();
        let err = AuthorsBook::open_at(path).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
