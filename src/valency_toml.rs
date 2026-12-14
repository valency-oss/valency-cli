use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, Table, Value};

use crate::answers::{Answers, Author, HubPointer, ReviewChoice, StalePdf};

const HEADER: &str = "# valency.toml: written by `valency init`; edit freely\n";
const HUB_COMMENT: &str = " # written by `valency submit`; delete it to submit as a new paper";

#[derive(Debug)]
pub enum FileError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Parse {
        path: PathBuf,
        line: usize,
        column: usize,
        message: String,
    },
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileError::Io { path, source } => write!(f, "{}: {source}", path.display()),
            FileError::Parse {
                path,
                line,
                column,
                message,
            } => write!(f, "{}:{line}:{column}: {message}", path.display()),
        }
    }
}

impl std::error::Error for FileError {}

pub fn read(path: &Path) -> Result<Answers, FileError> {
    parse(path)
}

/// An interactive interview can replace incomplete answers and still keep the paper selection.
pub fn read_paper(path: &Path) -> Result<(Option<String>, Option<String>), FileError> {
    #[derive(serde::Deserialize)]
    struct OnlyPaper {
        pdf: Option<String>,
        tex: Option<String>,
    }
    parse::<OnlyPaper>(path).map(|file| (file.pdf, file.tex))
}

pub fn read_review_choice(path: &Path) -> Result<Option<ReviewChoice>, FileError> {
    #[derive(serde::Deserialize)]
    struct OnlyChoice {
        review_choice: Option<ReviewChoice>,
    }
    parse::<OnlyChoice>(path).map(|file| file.review_choice)
}

pub fn read_stale_pdf(path: &Path) -> Result<Option<StalePdf>, FileError> {
    #[derive(serde::Deserialize)]
    struct OnlyStalePdf {
        stale_pdf: Option<StalePdf>,
    }
    parse::<OnlyStalePdf>(path).map(|file| file.stale_pdf)
}

pub fn read_hub(path: &Path) -> Result<Option<HubPointer>, FileError> {
    #[derive(serde::Deserialize)]
    struct OnlyHub {
        hub: Option<HubPointer>,
    }
    parse::<OnlyHub>(path).map(|file| file.hub)
}

/// Read a prepared byline even when the rest of the submission is not filled in yet.
pub fn read_authors(path: &Path) -> Result<Vec<Author>, FileError> {
    #[derive(serde::Deserialize)]
    struct Byline {
        #[serde(default)]
        authors: Vec<Author>,
    }
    parse::<Byline>(path).map(|file| file.authors)
}

pub fn is_author_draft(path: &Path) -> Result<bool, FileError> {
    let file: toml::Value = parse(path)?;
    Ok(file.as_table().is_some_and(|table| {
        table.contains_key("authors")
            && table
                .keys()
                .all(|key| matches!(key.as_str(), "schema_version" | "authors"))
    }))
}

/// Replace only the byline; preserve other answers, the Hub pointer, and comments.
pub fn set_authors(path: &Path, authors: &[Author]) -> io::Result<()> {
    #[derive(serde::Serialize)]
    struct Byline<'a> {
        authors: &'a [Author],
    }
    let mut doc: DocumentMut = if path.exists() {
        fs::read_to_string(path)?
            .parse()
            .map_err(io::Error::other)?
    } else {
        "# Author draft: run valency init to complete the submission.\nschema_version = 1\n"
            .parse()
            .map_err(io::Error::other)?
    };
    let mut byline: DocumentMut = toml::to_string(&Byline { authors })
        .map_err(io::Error::other)?
        .parse()
        .map_err(io::Error::other)?;
    inline_affiliations(&mut byline);
    doc.insert(
        "authors",
        byline
            .remove("authors")
            .ok_or_else(|| io::Error::other("No author list to write"))?,
    );
    write_atomic(path, doc.to_string().as_bytes())
}

pub(crate) fn parse<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, FileError> {
    let text = fs::read_to_string(path).map_err(|source| FileError::Io {
        path: path.to_owned(),
        source,
    })?;
    toml::from_str(&text).map_err(|err| {
        let offset = err.span().map_or(0, |span| span.start);
        let (line, column) = line_and_column(&text, offset);
        FileError::Parse {
            path: path.to_owned(),
            line,
            column,
            message: err.message().trim_end().to_owned(),
        }
    })
}

fn line_and_column(text: &str, offset: usize) -> (usize, usize) {
    let before = &text[..offset.min(text.len())];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let line = before.matches('\n').count() + 1;
    let column = before[line_start..].chars().count() + 1;
    (line, column)
}

pub fn write_new(path: &Path, answers: &Answers) -> io::Result<()> {
    let body = toml::to_string(answers).map_err(io::Error::other)?;
    let mut doc: DocumentMut = body.parse().map_err(io::Error::other)?;
    inline_affiliations(&mut doc);
    if let Some(hub) = doc.get_mut("hub").and_then(Item::as_table_mut) {
        hub.decor_mut().set_suffix(HUB_COMMENT);
    }
    let text = format!("{HEADER}{doc}");
    toml::from_str::<Answers>(&text)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.message().to_owned()))?;
    write_atomic(path, text.as_bytes())
}

fn inline_affiliations(doc: &mut DocumentMut) {
    let Some(authors) = doc
        .get_mut("authors")
        .and_then(Item::as_array_of_tables_mut)
    else {
        return;
    };
    for author in authors.iter_mut() {
        let Some(tables) = author
            .remove("affiliations")
            .and_then(|item| item.into_array_of_tables().ok())
        else {
            continue;
        };
        let mut array = tables.into_array();
        array.fmt();
        author.insert("affiliations", Item::Value(Value::Array(array)));
    }
}

/// Sets `[hub]` to `hub`: present keys are written, absent keys removed, and
/// the table removed when both are absent. Everything else in the file, and
/// the comments on keys it rewrites, stays byte-identical.
pub fn set_hub(path: &Path, hub: &HubPointer) -> io::Result<()> {
    edit(path, |doc| set_hub_in(doc, hub))
}

/// Sets the top-level `review_choice`, keeping the rest of the file byte-identical.
pub fn set_review_choice(path: &Path, choice: ReviewChoice) -> io::Result<()> {
    edit(path, |doc| {
        set_keeping_decor(doc.as_table_mut(), "review_choice", choice.key());
        Ok(())
    })
}

/// Sets `pdf` or `tex` to the chosen file and removes the other, keeping the rest of the file
/// byte-identical.
pub fn set_paper(path: &Path, choice: &crate::paper::Choice) -> io::Result<()> {
    let other = match choice {
        crate::paper::Choice::Pdf(_) => "tex",
        crate::paper::Choice::Tex(_) => "pdf",
    };
    edit(path, |doc| {
        doc.remove(other);
        set_keeping_decor(doc.as_table_mut(), choice.key(), choice.path());
        Ok(())
    })
}

fn edit(path: &Path, change: impl FnOnce(&mut DocumentMut) -> io::Result<()>) -> io::Result<()> {
    let original = fs::read_to_string(path)?;
    let mut doc: DocumentMut = original
        .parse()
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    change(&mut doc)?;
    let mut text = doc.to_string();
    if uses_crlf(&original) {
        text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    write_atomic(path, text.as_bytes())
}

fn set_hub_in(doc: &mut DocumentMut, hub: &HubPointer) -> io::Result<()> {
    let entries = [
        ("submission", hub.submission.map(|id| id.to_string())),
        ("work", hub.work.map(|id| id.to_string())),
    ];
    if entries.iter().all(|(_, value)| value.is_none()) {
        doc.remove("hub");
    } else {
        let item = doc.entry("hub").or_insert_with(|| {
            let mut table = Table::new();
            table.decor_mut().set_suffix(HUB_COMMENT);
            Item::Table(table)
        });
        let table = item.as_table_like_mut().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "`hub` in valency.toml is not a table",
            )
        })?;
        for (key, value) in entries {
            match value {
                Some(value) => set_keeping_decor(table, key, &value),
                None => {
                    table.remove(key);
                }
            }
        }
    }
    Ok(())
}

/// toml_edit writes `\n` throughout, so a file written on Windows would
/// otherwise come back with every line ending changed.
fn uses_crlf(text: &str) -> bool {
    text.contains("\r\n") && text.matches('\n').count() == text.matches("\r\n").count()
}

fn set_keeping_decor(table: &mut dyn toml_edit::TableLike, key: &str, value: &str) {
    match table.get_mut(key).and_then(Item::as_value_mut) {
        Some(old) => {
            let decor = old.decor().clone();
            *old = Value::from(value);
            *old.decor_mut() = decor;
        }
        None => {
            table.insert(key, Item::Value(Value::from(value)));
        }
    }
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let path = &resolve_symlink(path)?;
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let temp = dir.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let existing = fs::metadata(path).ok().map(|meta| meta.permissions());
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(permissions) = &existing {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(permissions.mode() & 0o7777);
    }
    let result = (|| {
        let mut file = options.open(&temp)?;
        if let Some(permissions) = existing {
            file.set_permissions(permissions)?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// The file a symlink points at, which may not exist yet.
fn resolve_symlink(path: &Path) -> io::Result<PathBuf> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => match fs::canonicalize(path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let target = fs::read_link(path)?;
                Ok(path.parent().unwrap_or(Path::new("")).join(target))
            }
            resolved => resolved,
        },
        _ => Ok(path.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::answers::{AiUse, Author};

    fn uuid(text: &str) -> uuid::Uuid {
        text.parse().unwrap()
    }

    const EXAMPLE: &str = include_str!("../tests/fixtures/answers/example.toml");

    fn dir_with(contents: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("valency.toml");
        fs::write(&path, contents).unwrap();
        (dir, path)
    }

    #[test]
    fn answers_round_trip_the_example() {
        let (_dir, path) = dir_with(EXAMPLE);
        let answers = read(&path).unwrap();
        assert_eq!(answers.authors.len(), 3);
        assert!(matches!(&answers.authors[2], Author::Organization { .. }));
        assert_eq!(answers.ai, AiUse::None);

        write_new(&path, &answers).unwrap();
        let written = fs::read_to_string(&path).unwrap();
        assert_eq!(
            written,
            include_str!("../tests/fixtures/answers/written.toml")
        );
        assert_eq!(read(&path).unwrap(), answers);
    }

    #[test]
    fn answers_round_trip_every_optional_table() {
        let full = r#"
            schema_version = 1
            license = "CC-BY-4.0"
            title = "Ocean heat from Argo floats"
            abstract = "We measure it."
            version_notes = "Adds the 2025 floats."
            attested = true

            [[related]]
            scheme = "doi"
            value = "10.1234/example"
            attested_relation = "isPreprintOf"

            [fields]
            primary = "oceanography"
            secondary = ["climatology"]
            topics = ["argo"]

            [[authors]]
            given_names = "Ada"
            me = true

            [ai]
            [[ai.contributors]]
            template_id = "2b7e0c9a-1d3f-4e5a-8b6c-7d8e9f0a1b2c"
            component_ids = ["3c8f1d0b-2e4a-4f6b-9c7d-8e9f0a1b2c3d"]
            credit_roles = ["Software"]
            attribution_level = "AUTHOR"

            [ancillary]
            answer = "yes"
            [[ancillary.items]]
            role = "formal_proof"
            proof_system = "lean4"
            url = "https://github.com/example/proofs"
        "#;
        let (_dir, path) = dir_with(full);
        let answers = read(&path).unwrap();
        write_new(&path, &answers).unwrap();
        assert_eq!(read(&path).unwrap(), answers);
    }

    #[test]
    fn set_hub_adds_only_the_hub_table() {
        let without_hub = EXAMPLE.split("\n[hub]").next().unwrap();
        let (_dir, path) = dir_with(without_hub);
        let hub = HubPointer {
            submission: Some(uuid("7c1e2f0a-5b0d-4c61-9a59-2f4d8f0e6b11")),
            work: None,
        };
        set_hub(&path, &hub).unwrap();
        let after = fs::read_to_string(&path).unwrap();
        assert_eq!(
            after,
            format!(
                "{without_hub}\n[hub]{HUB_COMMENT}\nsubmission = \"7c1e2f0a-5b0d-4c61-9a59-2f4d8f0e6b11\"\n"
            )
        );
        assert_eq!(read(&path).unwrap().hub, Some(hub));
    }

    #[test]
    fn set_hub_keeps_comments_and_order() {
        let (_dir, path) = dir_with(EXAMPLE);
        let hub = HubPointer {
            submission: Some(uuid("7c1e2f0a-5b0d-4c61-9a59-2f4d8f0e6b11")),
            work: Some(uuid("11111111-2222-3333-4444-555555555555")),
        };
        set_hub(&path, &hub).unwrap();
        let after = fs::read_to_string(&path).unwrap();
        let expected = EXAMPLE
            .replace(
                "work       = \"0b6f3c2e-8d1a-4f5b-9c7e-2a4d6f8b0c1e\"",
                "work       = \"11111111-2222-3333-4444-555555555555\"",
            )
            .replace(
                "submission = \"7c1e2f0a-5b0d-4c61-9a59-2f4d8f0e6b10\"",
                "submission = \"7c1e2f0a-5b0d-4c61-9a59-2f4d8f0e6b11\"",
            );
        assert_ne!(expected, EXAMPLE);
        assert_eq!(after, expected);
    }

    #[test]
    fn set_hub_removes_absent_keys_and_an_empty_table() {
        let (_dir, path) = dir_with(EXAMPLE);
        set_hub(
            &path,
            &HubPointer {
                submission: None,
                work: Some(uuid("0b6f3c2e-8d1a-4f5b-9c7e-2a4d6f8b0c1e")),
            },
        )
        .unwrap();
        let after = fs::read_to_string(&path).unwrap();
        assert!(!after.contains("submission ="), "{after}");
        assert!(after.contains("work       = \"0b6f"), "{after}");

        set_hub(&path, &HubPointer::default()).unwrap();
        let after = fs::read_to_string(&path).unwrap();
        assert!(!after.contains("[hub]"), "{after}");
        assert_eq!(read(&path).unwrap().hub, None);
    }

    #[test]
    fn set_hub_keeps_crlf_line_endings() {
        let crlf = EXAMPLE.replace('\n', "\r\n");
        let (_dir, path) = dir_with(&crlf);
        set_hub(
            &path,
            &HubPointer {
                submission: None,
                work: Some(uuid("0b6f3c2e-8d1a-4f5b-9c7e-2a4d6f8b0c1e")),
            },
        )
        .unwrap();
        let after = fs::read_to_string(&path).unwrap();
        let expected: String = crlf
            .lines()
            .filter(|line| !line.starts_with("submission ="))
            .map(|line| format!("{line}\r\n"))
            .collect();
        assert_eq!(after, expected);
    }

    #[test]
    fn write_new_refuses_answers_it_could_not_read_back() {
        let (_dir, path) = dir_with(EXAMPLE);
        let mut answers = read(&path).unwrap();
        answers.ai = AiUse::Contributors(Vec::new());
        let err = write_new(&path, &answers).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read_to_string(&path).unwrap(), EXAMPLE);
    }

    #[test]
    fn read_reports_an_unknown_key_with_line_and_column() {
        let typo = EXAMPLE.replacen("email        = \"cb@", "emial        = \"cb@", 1);
        let (_dir, path) = dir_with(&typo);
        let FileError::Parse {
            line,
            column,
            message,
            ..
        } = read(&path).unwrap_err()
        else {
            panic!("expected a parse error");
        };
        let expected_line = typo.lines().position(|l| l.starts_with("emial")).unwrap() + 1;
        assert_eq!((line, column), (expected_line, 1));
        assert!(message.contains("unknown field `emial`"), "{message}");
    }

    #[test]
    fn read_refuses_attested_false() {
        let (_dir, path) = dir_with(&EXAMPLE.replace("attested = true", "attested = false"));
        let err = read(&path).unwrap_err().to_string();
        assert!(err.contains("set `attested = true`"), "{err}");
    }

    #[test]
    fn read_refuses_a_bad_orcid_where_it_is() {
        let (_dir, path) = dir_with(&EXAMPLE.replace("1825-0097", "1825-0098"));
        let err = read(&path).unwrap_err();
        assert!(err.to_string().contains("check digit"), "{err}");
        assert!(matches!(err, FileError::Parse { line, .. } if line > 1));
    }

    #[test]
    fn read_refuses_a_hub_work_that_is_not_a_uuid() {
        let (_dir, path) = dir_with(&EXAMPLE.replace("0b6f3c2e-8d1a", "0b6f3c2e-8d1x"));
        let FileError::Parse { line, .. } = read(&path).unwrap_err() else {
            panic!("expected a parse error");
        };
        let expected_line = EXAMPLE.lines().position(|l| l.starts_with("work")).unwrap() + 1;
        assert_eq!(line, expected_line);
    }

    #[test]
    fn read_refuses_a_newer_schema_version() {
        let (_dir, path) = dir_with(&EXAMPLE.replace("schema_version = 1", "schema_version = 2"));
        let err = read(&path).unwrap_err().to_string();
        assert!(err.contains("update valency"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_writes_through_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("managed.json");
        let link = dir.path().join("authors.json");
        fs::write(&real, "old").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_atomic(&link, b"new").unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&real).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_creates_the_target_of_a_dangling_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("authors.json");
        std::os::unix::fs::symlink("managed.json", &link).unwrap();
        write_atomic(&link, b"new").unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("managed.json")).unwrap(),
            "new"
        );
    }

    #[test]
    fn write_atomic_keeps_permissions_and_leaves_no_temp_file() {
        let (dir, path) = dir_with("old");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        }
        write_atomic(&path, b"new").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o640);
        }
        let names: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn stale_pdf_is_read_and_a_value_it_doesnt_know_is_refused() {
        let example = EXAMPLE.replacen(
            "schema_version = 1\n",
            "schema_version = 1\nstale_pdf = \"latex\"\n",
            1,
        );
        let (_dir, path) = dir_with(&example);
        assert_eq!(
            read(&path).unwrap().stale_pdf,
            Some(crate::answers::StalePdf::Latex)
        );
        let bad = EXAMPLE.replacen(
            "schema_version = 1\n",
            "schema_version = 1\nstale_pdf = \"never\"\n",
            1,
        );
        let (_dir, path) = dir_with(&bad);
        let err = read(&path).unwrap_err().to_string();
        assert!(
            err.contains("stale_pdf") || err.contains("unknown variant"),
            "{err}"
        );
    }

    #[test]
    fn set_paper_writes_one_of_pdf_and_tex_and_keeps_the_rest() {
        use crate::paper::Choice;
        let original = "# mine\nschema_version = 1\ntex = \"main.tex\"\nlicense = \"CC-BY-4.0\"\n\n[fields]\nprimary = \"x\"\n";
        let (_dir, path) = dir_with(original);
        set_paper(&path, &Choice::Pdf("build/main.pdf".into())).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# mine\nschema_version = 1\n"), "{text}");
        assert!(text.contains("pdf = \"build/main.pdf\""), "{text}");
        assert!(!text.contains("tex ="), "{text}");
        assert!(text.contains("[fields]\nprimary = \"x\"\n"), "{text}");
        assert_eq!(
            read_paper(&path).unwrap(),
            (Some("build/main.pdf".into()), None)
        );
        set_paper(&path, &Choice::Tex("main.tex".into())).unwrap();
        assert_eq!(read_paper(&path).unwrap(), (None, Some("main.tex".into())));
    }
}
