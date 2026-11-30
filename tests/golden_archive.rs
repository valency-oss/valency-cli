#[path = "../src/archive.rs"]
#[allow(dead_code)]
mod archive;

use std::fs;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, SystemTime};

use archive::{Limits, PackError, Reason, pack, pack_within};
use sha2::Digest;
use tempfile::TempDir;

const GOLDEN: &str = "250c0ee56986a09f41fa374219493674fb8d4cdf8eea6442186b529c176f310d";

const INCLUDED: [&str; 4] = [
    "figs/plot.png",
    "main.tex",
    "refs.bib",
    "sections/intro.tex",
];

fn paper_with_untracked_files() -> TempDir {
    let dir = TempDir::new().unwrap();
    copy_dir(Path::new("tests/fixtures/paper"), dir.path());
    let root = dir.path();
    write(root, "build/main.pdf", "%PDF-1.7");
    write(root, "main.aux", "\\relax");
    write(root, ".env", "SECRET=1");
    write(root, "notes/todo.md", "- finish");
    write(root, "valency.toml", "version = 1\n");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("plot.png", root.join("figs/link.png")).unwrap();
        std::os::unix::fs::symlink("sections", root.join("sections-link")).unwrap();
    }
    dir
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn write(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn paths(packed: &archive::Packed) -> Vec<&str> {
    packed.manifest.iter().map(|e| e.path.as_str()).collect()
}

fn skipped(packed: &archive::Packed) -> Vec<(&str, Reason)> {
    packed
        .skipped
        .iter()
        .map(|s| (s.path.as_str(), s.reason))
        .collect()
}

#[test]
fn golden_sha256() {
    let dir = paper_with_untracked_files();
    let packed = pack(dir.path()).unwrap();
    assert_eq!(paths(&packed), INCLUDED);
    assert_eq!(
        packed.sha256.to_string(),
        GOLDEN,
        "the archive bytes changed, so every unchanged folder would look new to Hub; \
         find out why before you update GOLDEN"
    );
}

#[test]
fn touching_every_file_keeps_the_sha256() {
    let dir = paper_with_untracked_files();
    let before = pack(dir.path()).unwrap().sha256;
    let later = SystemTime::now() + Duration::from_secs(3600);
    for rel in INCLUDED {
        let file = fs::File::options()
            .write(true)
            .open(dir.path().join(rel))
            .unwrap();
        file.set_modified(later).unwrap();
    }
    assert_eq!(pack(dir.path()).unwrap().sha256, before);
}

#[test]
fn skipped_entries_say_why() {
    let dir = paper_with_untracked_files();
    let packed = pack(dir.path()).unwrap();
    let mut expected = vec![
        (".env", Reason::Hidden),
        (".gitignore", Reason::Hidden),
        (".hubignore", Reason::Hidden),
        ("build/", Reason::Ignored),
        ("main.aux", Reason::Ignored),
        ("notes/", Reason::Ignored),
    ];
    if cfg!(unix) {
        expected.insert(4, ("figs/link.png", Reason::Symlink));
        expected.push(("sections-link", Reason::Symlink));
    }
    expected.push(("valency.toml", Reason::Answers));
    assert_eq!(skipped(&packed), expected);
}

#[test]
fn gitignore_applies_without_git_and_parents_do_not() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), ".gitignore", "*\n");
    let root = dir.path().join("paper");
    write(&root, ".gitignore", "*.log\n");
    write(&root, "paper.tex", "x");
    write(&root, "run.log", "x");
    assert!(!root.join(".git").exists());

    let packed = pack(&root).unwrap();
    assert_eq!(paths(&packed), ["paper.tex"]);
    assert!(skipped(&packed).contains(&("run.log", Reason::Ignored)));
}

#[test]
fn a_whitelist_pattern_does_not_bring_hidden_files_back() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(root, ".gitignore", "*\n!*/\n!*.tex\n!.env\n");
    write(root, "paper.tex", "x");
    write(root, ".env", "SECRET=1");
    write(root, ".venv/lib/x.tex", "x");

    let packed = pack(root).unwrap();
    assert_eq!(paths(&packed), ["paper.tex"]);
    assert_eq!(
        skipped(&packed),
        [
            (".env", Reason::Hidden),
            (".gitignore", Reason::Hidden),
            (".venv/", Reason::Hidden),
        ]
    );
}

#[cfg(windows)]
#[test]
fn a_whitelist_pattern_does_not_bring_back_files_with_the_hidden_attribute() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(root, ".gitignore", "*\n!*/\n!*.tex\n");
    write(root, "paper.tex", "x");
    write(root, "draft.tex", "x");
    write(root, "old/x.tex", "x");
    for hidden in ["draft.tex", "old"] {
        let status = std::process::Command::new("attrib")
            .arg("+h")
            .arg(root.join(hidden))
            .status()
            .unwrap();
        assert!(status.success());
    }

    let packed = pack(root).unwrap();
    assert_eq!(paths(&packed), ["paper.tex"]);
    assert_eq!(
        skipped(&packed),
        [
            (".gitignore", Reason::Hidden),
            ("draft.tex", Reason::Hidden),
            ("old/", Reason::Hidden),
        ]
    );
}

#[test]
fn only_the_top_level_valency_toml_is_left_out() {
    let dir = paper_with_untracked_files();
    write(dir.path(), "sections/valency.toml", "x");
    let packed = pack(dir.path()).unwrap();
    let included = paths(&packed);
    assert!(!included.contains(&"valency.toml"));
    assert!(included.contains(&"sections/valency.toml"));
    let skipped = skipped(&packed);
    assert!(skipped.contains(&("valency.toml", Reason::Answers)));
    assert!(
        !skipped
            .iter()
            .any(|(path, _)| path.starts_with("sections/"))
    );
}

#[cfg(unix)]
#[test]
fn a_symlink_to_a_directory_is_not_followed() {
    let dir = paper_with_untracked_files();
    let packed = pack(dir.path()).unwrap();
    assert!(
        !paths(&packed)
            .iter()
            .any(|p| p.starts_with("sections-link"))
    );
    assert!(skipped(&packed).contains(&("sections-link", Reason::Symlink)));
}

#[cfg(target_os = "linux")]
#[test]
fn a_non_utf8_file_name_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let dir = paper_with_untracked_files();
    let name = std::ffi::OsStr::from_bytes(b"fig\xff.png");
    fs::write(dir.path().join("figs").join(name), "x").unwrap();
    match pack(dir.path()) {
        Err(err @ PackError::NonUtf8 { .. }) => {
            assert_eq!(err.code(), "path_not_utf8");
            assert!(err.to_string().starts_with("figs/fig\u{fffd}.png: "));
        }
        other => panic!("expected NonUtf8, got {:?}", other.err()),
    }
}

#[test]
fn the_archive_holds_exactly_the_manifest_with_fixed_metadata_and_no_exec_bits() {
    let dir = paper_with_untracked_files();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        write(dir.path(), "build.sh", "#!/bin/sh\n");
        let script = dir.path().join("build.sh");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o750)).unwrap();
    }
    let packed = pack(dir.path()).unwrap();
    assert_eq!(
        packed.sha256.to_string(),
        hex(&sha2::Sha256::digest(&packed.bytes))
    );

    // gzip header: no FNAME or other flags, MTIME 0, OS 255 (unknown).
    assert_eq!(packed.bytes[3], 0);
    assert_eq!(packed.bytes[4..8], [0, 0, 0, 0]);
    assert_eq!(packed.bytes[9], 255);

    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(packed.bytes.as_slice()));
    let mut seen = Vec::new();
    for entry in tar.entries().unwrap() {
        let mut entry = entry.unwrap();
        let header = entry.header();
        let path = header.path().unwrap().to_str().unwrap().to_owned();
        assert_eq!(header.entry_type(), tar::EntryType::Regular, "{path}");
        assert_eq!(header.mode().unwrap(), 0o644, "{path}");
        assert_eq!(header.mtime().unwrap(), 0, "{path}");
        assert_eq!(header.uid().unwrap(), 0, "{path}");
        assert_eq!(header.gid().unwrap(), 0, "{path}");
        assert_eq!(header.username().unwrap(), Some(""), "{path}");
        assert_eq!(header.groupname().unwrap(), Some(""), "{path}");
        let mut data = Vec::new();
        entry.read_to_end(&mut data).unwrap();
        seen.push((path, data.len() as u64, hex(&sha2::Sha256::digest(&data))));
    }
    let manifest: Vec<_> = packed
        .manifest
        .iter()
        .map(|e| (e.path.clone(), e.size, e.sha256.to_string()))
        .collect();
    assert_eq!(seen, manifest);
    let on_disk = fs::read(dir.path().join("main.tex")).unwrap();
    let main = seen.iter().find(|(p, ..)| p == "main.tex").unwrap();
    assert_eq!(main.2, hex(&sha2::Sha256::digest(&on_disk)));
}

#[test]
fn entries_are_ordered_by_their_archive_path() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), "a/b.tex", "x");
    write(dir.path(), "a.tex", "x");
    write(dir.path(), "a-b.tex", "x");
    let packed = pack(dir.path()).unwrap();
    assert_eq!(paths(&packed), ["a-b.tex", "a.tex", "a/b.tex"]);
}

#[test]
fn an_ignored_answers_file_is_still_named_as_the_answers() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), "paper.pdf", "%PDF");
    write(dir.path(), "valency.toml", "version = 1\n");
    write(dir.path(), ".hubignore", "*\n!paper.pdf\n");
    let packed = pack(dir.path()).unwrap();
    assert_eq!(paths(&packed), ["paper.pdf"]);
    assert!(skipped(&packed).contains(&("valency.toml", Reason::Answers)));
}

#[test]
fn the_answers_file_is_matched_without_case() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), "paper.tex", "x");
    write(dir.path(), "Valency.TOML", "version = 1\n");
    let packed = pack(dir.path()).unwrap();
    assert_eq!(paths(&packed), ["paper.tex"]);
    assert_eq!(skipped(&packed), [("Valency.TOML", Reason::Answers)]);
}

#[test]
fn an_unparsable_ignore_file_stops_the_pack() {
    for (rel, pattern) in [
        (".hubignore", "drafts/*.{aux\n"),
        ("sections/.gitignore", "*.{aux\n"),
    ] {
        let dir = paper_with_untracked_files();
        write(dir.path(), rel, pattern);
        match pack(dir.path()) {
            Err(err @ PackError::IgnoreFile { .. }) => {
                assert_eq!(err.code(), "ignore_file_invalid");
                let shown = rel.replace('/', std::path::MAIN_SEPARATOR_STR);
                assert!(err.to_string().contains(&shown), "{err}");
            }
            other => panic!("{rel}: expected IgnoreFile, got {:?}", other.err()),
        }
    }
}

#[test]
fn the_limits_are_hubs() {
    assert_eq!(Limits::HUB.archive_bytes, 50 * 1024 * 1024);
    assert_eq!(Limits::HUB.file_bytes, 100 * 1024 * 1024);
    assert_eq!(Limits::HUB.files, 1000);
}

#[test]
fn a_file_over_the_per_file_limit_is_refused() {
    let dir = paper_with_untracked_files();
    let limits = |file_bytes| Limits {
        archive_bytes: u64::MAX,
        file_bytes,
        ..Limits::HUB
    };
    assert!(
        pack_within(dir.path(), limits(192)).is_ok(),
        "main.tex is 192 bytes"
    );
    match pack_within(dir.path(), limits(191)) {
        Err(PackError::FileTooLarge {
            path,
            size: 192,
            limit: 191,
        }) => {
            assert_eq!(path, Path::new("main.tex"));
        }
        other => panic!("expected FileTooLarge, got {:?}", other.err()),
    }
}

#[test]
fn an_archive_over_the_limit_is_refused_even_by_its_last_bytes() {
    let dir = paper_with_untracked_files();
    let size = pack(dir.path()).unwrap().bytes.len() as u64;
    let at = |archive_bytes| {
        pack_within(
            dir.path(),
            Limits {
                archive_bytes,
                file_bytes: u64::MAX,
                ..Limits::HUB
            },
        )
    };
    assert_eq!(at(size).unwrap().bytes.len() as u64, size);
    match at(size - 1) {
        Err(PackError::ArchiveTooLarge { limit }) => assert_eq!(limit, size - 1),
        other => panic!("expected ArchiveTooLarge, got {:?}", other.err()),
    }
    assert!(matches!(
        at(64),
        Err(PackError::ArchiveTooLarge { limit: 64 })
    ));
}

#[test]
fn a_file_that_grows_or_shrinks_after_the_walk_stops_the_pack() {
    for (change, contents) in [("grows", "xx"), ("shrinks", "")] {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "z.txt", "x");
        let listing = archive::list(dir.path(), Limits::HUB).unwrap();
        write(dir.path(), "z.txt", contents);
        match archive::write_archive(dir.path(), listing, Limits::HUB) {
            Err(err @ PackError::ChangedWhilePacked { .. }) => {
                assert!(err.to_string().contains("z.txt"), "{err}");
                assert!(err.to_string().contains("changed while"), "{err}");
            }
            Err(other) => panic!("{change}: expected ChangedWhilePacked, got {other:?}"),
            Ok(packed) => panic!("{change}: packed {} bytes", packed.manifest[0].size),
        }
    }
}

#[test]
fn too_many_files_or_folders_stop_the_walk() {
    let limits = Limits {
        files: 3,
        ..Limits::HUB
    };
    let files = TempDir::new().unwrap();
    let folders = TempDir::new().unwrap();
    for name in ["a", "b", "c"] {
        write(files.path(), &format!("{name}.tex"), "x");
        fs::create_dir(folders.path().join(name)).unwrap();
    }
    assert!(pack_within(files.path(), limits).is_ok());
    assert!(pack_within(folders.path(), limits).is_ok());

    write(files.path(), "d.tex", "x");
    fs::create_dir(folders.path().join("d")).unwrap();
    for (dir, want) in [(&files, "files"), (&folders, "folders")] {
        match pack_within(dir.path(), limits) {
            Err(err @ PackError::TooManyFiles { kind, limit: 3 }) => {
                assert_eq!(kind, want);
                assert_eq!(err.code(), "too_many_files");
            }
            other => panic!("{want}: expected TooManyFiles, got {:?}", other.err()),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
