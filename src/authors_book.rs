//! The author book: people the researcher has confirmed as authors before, so
//! `init` can fill in a co-author's email and ORCID on the next paper.
//!
//! It lives at `~/.config/valency/authors.json` (`%APPDATA%\valency\authors.json`
//! on Windows), and only the CLI writes it.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::PathBuf;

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

    /// The same person: the same name, ignoring case and spacing, and the same
    /// email, ignoring case.
    fn same_person(&self, other: &BookEntry) -> bool {
        let email = |entry: &BookEntry| entry.email.as_ref().map(|e| e.as_str().to_lowercase());
        name_key(self) == name_key(other) && email(self) == email(other)
    }
}

fn name_key(entry: &BookEntry) -> String {
    let name = format!(
        "{} {}",
        entry.given_names,
        entry.family_name.as_deref().unwrap_or("")
    );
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
    /// Opens the book at its usual place. A missing book is an empty one.
    pub fn open() -> io::Result<Self> {
        let var = if cfg!(windows) { "APPDATA" } else { "HOME" };
        Self::open_at(default_path(var, std::env::var_os(var))?)
    }

    pub fn open_at(path: PathBuf) -> io::Result<Self> {
        let entries = match fs::read(&path) {
            Ok(bytes) => {
                let file: BookFile = serde_json::from_slice(&bytes).map_err(|err| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("{}: {err}", path.display()),
                    )
                })?;
                file.authors
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(err),
        };
        Ok(AuthorsBook { path, entries })
    }

    pub fn entries(&self) -> &[BookEntry] {
        &self.entries
    }

    /// Adds every person in `authors` and saves the book. A person already in
    /// it is updated with what was just confirmed. Organizations are not kept:
    /// they come from the submitter's Hub memberships.
    pub fn add_confirmed(&mut self, authors: &[Author]) -> io::Result<()> {
        for author in authors {
            let Author::Person(person) = author else {
                continue;
            };
            let entry = BookEntry::from_person(person);
            match self.entries.iter_mut().find(|e| e.same_person(&entry)) {
                Some(existing) => *existing = entry,
                None => self.entries.push(entry),
            }
        }
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let file = BookFile {
            authors: self.entries.clone(),
        };
        let mut json = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
        json.push(b'\n');
        write_atomic(&self.path, &json)
    }
}

/// `base` is the value of `var`: `HOME`, or `APPDATA` on Windows.
fn default_path(var: &str, base: Option<OsString>) -> io::Result<PathBuf> {
    let base = base.filter(|value| !value.is_empty()).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("{var} is not set, so valency can't find its author book"),
        )
    })?;
    let dir = PathBuf::from(base);
    let dir = if var == "HOME" {
        dir.join(".config")
    } else {
        dir
    };
    Ok(dir.join("valency").join("authors.json"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn person(given: &str, family: &str, email: Option<&str>, orcid: Option<&str>) -> Author {
        Author::Person(Person {
            given_names: given.into(),
            family_name: Some(family.into()),
            appears_as: None,
            email: email.map(|e| e.parse().unwrap()),
            orcid: orcid.map(|o| o.parse().unwrap()),
            me: false,
            affiliations: Vec::new(),
        })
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
            // The same person: case and spacing differ, and now with an ORCID.
            person(
                "ada ",
                "LOVELACE",
                Some("Ada@Example.edu"),
                Some("0000-0002-1825-0097"),
            ),
            // The same name at another address is kept apart.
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
        let home = default_path("HOME", Some("/home/ada".into())).unwrap();
        assert_eq!(home, Path::new("/home/ada/.config/valency/authors.json"));
        let appdata = default_path("APPDATA", Some("C:/Users/ada/AppData/Roaming".into())).unwrap();
        assert_eq!(
            appdata,
            Path::new("C:/Users/ada/AppData/Roaming/valency/authors.json")
        );
        let err = default_path("HOME", Some("".into())).unwrap_err();
        assert!(err.to_string().contains("HOME is not set"), "{err}");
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
