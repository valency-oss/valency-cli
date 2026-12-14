use std::fs;

use tempfile::TempDir;

use super::*;

const ROOT: &str = "\\documentclass{article}\n\\begin{document}\nHi\n\\end{document}\n";
const EXAMPLE: &str = include_str!("../../tests/fixtures/answers/example.toml");

fn folder(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (path, body) in files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    dir
}

fn survey(dir: &TempDir) -> Survey {
    Survey::of(dir.path(), &archive::list(dir.path(), Limits::HUB).unwrap()).unwrap()
}

fn checked(dir: &TempDir, choice: Choice) -> Result<Choice, String> {
    let listing = archive::list(dir.path(), Limits::HUB).unwrap();
    let chosen = Chosen {
        choice,
        by: By::Flag,
    };
    check(dir.path(), &listing, &chosen).map_err(|err| err.to_string())
}

fn answers() -> Answers {
    toml::from_str(EXAMPLE).unwrap()
}

#[test]
fn a_chosen_file_is_named_as_the_archive_names_it() {
    let dir = folder(&[("src/main.tex", ROOT), ("build/paper.pdf", "%PDF")]);
    assert_eq!(
        checked(&dir, Choice::Tex("./src/main.tex".into())),
        Ok(Choice::Tex("src/main.tex".into()))
    );
    assert_eq!(
        checked(&dir, Choice::Pdf("build/paper.pdf".into())),
        Ok(Choice::Pdf("build/paper.pdf".into()))
    );
}

#[test]
fn a_chosen_file_submit_wouldnt_send_as_that_kind_is_refused() {
    let dir = folder(&[
        ("main.tex", ROOT),
        ("chapter.tex", "\\section{One}"),
        ("paper.pdf", "%PDF"),
        ("build/paper.pdf", "%PDF"),
        (".hubignore", "build/\n"),
        (".notes/paper.pdf", "%PDF"),
    ]);
    let refused = |choice: Choice, problem: &str| {
        let err = checked(&dir, choice.clone()).unwrap_err();
        assert!(err.contains(problem), "{choice:?}: {err}");
        assert!(err.ends_with("(paper_file_invalid)."), "{err}");
    };
    refused(
        Choice::Tex("../main.tex".into()),
        "isn't inside the paper's folder",
    );
    refused(
        Choice::Tex("/main.tex".into()),
        "isn't inside the paper's folder",
    );
    refused(Choice::Tex(".".into()), "names the folder");
    refused(Choice::Tex("missing.tex".into()), "no such file");
    refused(Choice::Tex("paper.pdf".into()), "isn't a .tex file");
    refused(Choice::Pdf("main.tex".into()), "isn't a .pdf file");
    refused(Choice::Pdf(".notes/paper.pdf".into()), "it's hidden");
    refused(
        Choice::Tex("chapter.tex".into()),
        "no \\documentclass and \\begin{document}",
    );
    assert_eq!(
        checked(&dir, Choice::Tex("../main.tex".into())).unwrap_err(),
        "--tex ../main.tex: it isn't inside the paper's folder; give its path from the folder \
         (paper_file_invalid)."
    );
}

#[cfg(unix)]
#[test]
fn a_symlink_is_never_the_paper() {
    let dir = folder(&[("real.pdf", "%PDF")]);
    std::os::unix::fs::symlink(dir.path().join("real.pdf"), dir.path().join("link.pdf")).unwrap();
    let err = checked(&dir, Choice::Pdf("link.pdf".into())).unwrap_err();
    assert!(err.contains("it's a symlink"), "{err}");
}

#[test]
fn the_flag_wins_over_valency_toml_and_valency_toml_holds_one_choice() {
    let mut answers = answers();
    answers.tex = Some("main.tex".into());
    let from_toml = chosen(None, &answers).unwrap().unwrap();
    assert_eq!(
        (from_toml.choice, from_toml.by),
        (Choice::Tex("main.tex".into()), By::ValencyToml)
    );
    let flag = chosen(Some(Choice::Pdf("paper.pdf".into())), &answers)
        .unwrap()
        .unwrap();
    assert_eq!(
        (flag.choice, flag.by),
        (Choice::Pdf("paper.pdf".into()), By::Flag)
    );

    answers.pdf = Some("paper.pdf".into());
    assert_eq!(
        chosen(None, &answers).unwrap_err().to_string(),
        "pdf = \"paper.pdf\" in valency.toml: tex is set too; keep one of the two \
         (paper_file_invalid)."
    );
}

#[test]
fn hub_reads_the_shortest_latex_main_file_before_any_pdf() {
    let dir = folder(&[
        ("paper/main.tex", ROOT),
        ("thesis.tex", ROOT),
        ("chapter.tex", "\\section{One}"),
        ("thesis.pdf", "%PDF"),
    ]);
    let survey = survey(&dir);
    assert_eq!(survey.roots, ["thesis.tex", "paper/main.tex"]);
    assert_eq!(survey.reading(), Reading::Latex("thesis.tex".into()));
}

#[test]
fn with_no_tex_hub_reads_the_one_pdf_at_the_top_level_once_a_shared_folder_is_dropped() {
    let one = |files: &[(&str, &str)]| survey(&folder(files)).reading();
    assert_eq!(
        one(&[("paper.pdf", "%PDF")]),
        Reading::Pdf("paper.pdf".into())
    );
    assert_eq!(
        one(&[("build/paper.pdf", "%PDF"), ("build/data.csv", "1")]),
        Reading::Pdf("build/paper.pdf".into())
    );
    assert_eq!(
        one(&[("build/paper.pdf", "%PDF"), ("data.csv", "1")]),
        Reading::Undetermined
    );
    assert_eq!(
        one(&[("a.pdf", "%PDF"), ("b.pdf", "%PDF")]),
        Reading::Undetermined
    );
    assert_eq!(one(&[("notes.tex", "x")]), Reading::NoRoot);
}

#[test]
fn a_folder_is_ambiguous_only_in_the_three_shapes() {
    let ambiguous = |files: &[(&str, &str)]| survey(&folder(files)).ambiguous();
    assert!(ambiguous(&[("main.tex", ROOT), ("main.pdf", "%PDF")]));
    assert!(ambiguous(&[("main.tex", ROOT), ("other/main.tex", ROOT)]));
    assert!(ambiguous(&[("a.pdf", "%PDF"), ("figs/b.pdf", "%PDF")]));

    assert!(!ambiguous(&[("main.tex", ROOT)]));
    assert!(!ambiguous(&[("main.tex", ROOT), ("figs/plot.pdf", "%PDF")]));
    assert!(!ambiguous(&[("paper.pdf", "%PDF")]));
    assert!(!ambiguous(&[("main.tex", ROOT), ("chapter.tex", "x")]));
    assert!(!ambiguous(&[
        ("notes.tex", "x"),
        ("a.pdf", "%PDF"),
        ("b.pdf", "%PDF")
    ]));
}

#[test]
fn the_candidates_are_the_main_files_then_the_pdfs_that_compete_with_them() {
    let with_tex = survey(&folder(&[
        ("main.tex", ROOT),
        ("main.pdf", "%PDF"),
        ("figs/plot.pdf", "%PDF"),
    ]));
    assert_eq!(
        with_tex.candidates(),
        [
            Choice::Tex("main.tex".into()),
            Choice::Pdf("main.pdf".into())
        ]
    );
    let pdfs = survey(&folder(&[("a.pdf", "%PDF"), ("figs/b.pdf", "%PDF")]));
    assert_eq!(
        pdfs.candidates(),
        [
            Choice::Pdf("a.pdf".into()),
            Choice::Pdf("figs/b.pdf".into())
        ]
    );
}

#[test]
fn a_built_pdf_beside_a_chosen_main_file_is_a_warning_with_the_ways_out() {
    let dir = folder(&[("src/main.tex", ROOT), ("main.pdf", "%PDF")]);
    let survey = survey(&dir);
    assert!(survey.warnings(None).is_empty(), "submit offers it instead");
    let tex = Chosen {
        choice: Choice::Tex("src/main.tex".into()),
        by: By::Flag,
    };
    assert_eq!(
        survey.warnings(Some(&tex)),
        [
            "main.pdf goes to Hub as a file beside src/main.tex, which Hub reads as the paper. \
             To leave main.pdf out, add it to .hubignore; to send only the PDF, pass --pdf \
             main.pdf."
        ]
    );
    let pdf = Chosen {
        choice: Choice::Pdf("main.pdf".into()),
        by: By::Flag,
    };
    assert!(survey.warnings(Some(&pdf)).is_empty());
    let other = folder(&[("main.tex", ROOT), ("slides.pdf", "%PDF")]);
    assert!(self::survey(&other).warnings(None).is_empty());
}

#[test]
fn several_main_files_and_no_choice_say_which_hub_picks() {
    let dir = folder(&[("main.tex", ROOT), ("old/main.tex", ROOT)]);
    assert_eq!(
        survey(&dir).warnings(None),
        [
            "2 files are LaTeX main files, and Hub picks the shortest path, main.tex. To choose \
             another, pass --tex FILE or set tex in valency.toml."
        ]
    );
}

#[test]
fn pdf_sends_that_pdf_alone_at_the_top_level_and_the_same_file_hashes_the_same() {
    let dir = folder(&[("main.tex", ROOT), ("build/paper.pdf", "%PDF-1.7")]);
    let mut answers = answers();
    let (folder_archive, none) = pack(dir.path(), None, &answers).unwrap();
    assert!(none.is_none());

    let flag = Some(Choice::Pdf("build/paper.pdf".into()));
    let (pdf, chosen) = pack(dir.path(), flag.clone(), &answers).unwrap();
    assert_eq!(
        chosen,
        Some(Chosen {
            choice: Choice::Pdf("build/paper.pdf".into()),
            by: By::Flag
        })
    );
    let paths: Vec<_> = pdf.manifest.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["paper.pdf"]);
    let skipped: Vec<_> = pdf
        .skipped
        .iter()
        .map(|s| (s.path.as_str(), s.reason))
        .collect();
    assert_eq!(skipped, [("main.tex", archive::Reason::NotThePaper)]);
    assert_ne!(pdf.sha256, folder_archive.sha256);
    assert_eq!(
        pack(dir.path(), flag, &answers).unwrap().0.sha256,
        pdf.sha256
    );

    answers.pdf = Some("build/paper.pdf".into());
    let (from_toml, by) = pack(dir.path(), None, &answers).unwrap();
    assert_eq!(from_toml.sha256, pdf.sha256);
    assert_eq!(by.unwrap().by, By::ValencyToml);
}

#[test]
fn tex_sends_the_folder_as_it_is() {
    let dir = folder(&[("main.tex", ROOT), ("paper/main.tex", ROOT)]);
    let answers = answers();
    let (plain, _) = pack(dir.path(), None, &answers).unwrap();
    let (tex, chosen) = pack(
        dir.path(),
        Some(Choice::Tex("paper/main.tex".into())),
        &answers,
    )
    .unwrap();
    assert_eq!(tex.sha256, plain.sha256);
    assert_eq!(chosen.unwrap().choice, Choice::Tex("paper/main.tex".into()));
}

#[test]
fn init_answers_are_checked_and_written_back_as_the_archive_names_the_file() {
    let dir = folder(&[("src/main.tex", ROOT)]);
    let mut answers = answers();
    answers.tex = Some("./src/main.tex".into());
    check_answers(dir.path(), &mut answers).unwrap();
    assert_eq!(
        (answers.pdf.as_deref(), answers.tex.as_deref()),
        (None, Some("src/main.tex"))
    );

    answers.tex = Some("nope.tex".into());
    let err = check_answers(dir.path(), &mut answers).unwrap_err();
    assert_eq!(
        err.to_string(),
        "\"tex\": \"nope.tex\" in the answers: there's no such file in the paper's folder \
         (paper_file_invalid)."
    );
    assert_eq!(crate::exit::Exit::from(&err), crate::exit::Exit::Usage);
}

#[test]
fn the_reading_says_how_hub_reads_it_in_words_and_json() {
    let pdf = Reading::Pdf("build/paper.pdf".into());
    assert_eq!(pdf.line(), "Hub will read this as a PDF (build/paper.pdf).");
    assert_eq!(
        pdf.json(),
        json!({ "format": "pdf", "main_file": "build/paper.pdf" })
    );
    assert_eq!(
        Reading::Latex("src/main.tex".into()).line(),
        "Hub will read this as LaTeX (src/main.tex)."
    );
    assert_eq!(
        Reading::NoRoot.json(),
        json!({ "format": null, "main_file": null })
    );
}

#[test]
fn macos_metadata_is_left_out_of_the_reading_as_hub_drops_it() {
    let reading = |files: &[(&str, &str)]| {
        let survey = survey(&folder(files));
        (survey.reading(), survey.ambiguous())
    };
    assert_eq!(
        reading(&[
            ("__MACOSX/a.pdf", "%PDF"),
            ("supplementary-material/data.csv", "1")
        ]),
        (Reading::Undetermined, false)
    );
    assert_eq!(
        reading(&[("paper.pdf", "%PDF"), ("__MACOSX/copy.pdf", "%PDF")]),
        (Reading::Pdf("paper.pdf".into()), false)
    );
    let dir = folder(&[("main.tex", ROOT), ("__MACOSX/main.tex", ROOT)]);
    let err = checked(&dir, Choice::Tex("__MACOSX/main.tex".into())).unwrap_err();
    assert!(err.contains("__MACOSX"), "{err}");
}

#[test]
fn hub_needs_the_only_pdf_not_just_one_at_the_top_level() {
    let survey = survey(&folder(&[("a.pdf", "%PDF"), ("figs/b.pdf", "%PDF")]));
    assert_eq!(survey.reading(), Reading::Undetermined);
}

#[test]
fn when_hub_would_find_no_paper_a_pdf_is_offered() {
    let dir = folder(&[("paper.pdf", "%PDF"), ("table.tex", "\\begin{tabular}")]);
    assert_eq!(
        survey(&dir).warnings(None),
        [
            "To send a PDF as the paper, pass --pdf FILE or set pdf in valency.toml, for example \
          --pdf paper.pdf."
        ]
    );
}

#[test]
fn pdf_is_held_to_hubs_limits_alone_not_the_files_it_leaves_out() {
    let dir = folder(&[("paper.pdf", "%PDF")]);
    fs::File::create(dir.path().join("data.h5"))
        .unwrap()
        .set_len(Limits::HUB.file_bytes + 1)
        .unwrap();
    let answers = answers();
    assert!(matches!(
        pack(dir.path(), None, &answers),
        Err(CliError::Pack(PackError::FileTooLarge { .. }))
    ));
    let (packed, _) = pack(dir.path(), Some(Choice::Pdf("paper.pdf".into())), &answers).unwrap();
    assert_eq!(packed.manifest.len(), 1);

    let big = folder(&[("main.tex", ROOT)]);
    fs::File::create(big.path().join("huge.pdf"))
        .unwrap()
        .set_len(Limits::HUB.file_bytes + 1)
        .unwrap();
    assert!(matches!(
        pack(big.path(), Some(Choice::Pdf("huge.pdf".into())), &answers),
        Err(CliError::Pack(PackError::FileTooLarge { .. }))
    ));
}

#[test]
fn the_next_step_names_where_the_choice_came_from() {
    let dir = folder(&[("main.tex", ROOT)]);
    let listing = archive::list(dir.path(), Limits::HUB).unwrap();
    let next = |by| {
        let chosen = Chosen {
            choice: Choice::Tex("missing.tex".into()),
            by,
        };
        CliError::Paper(check(dir.path(), &listing, &chosen).unwrap_err()).next()
    };
    assert_eq!(next(By::Flag), crate::next::PAPER_FLAG);
    assert_eq!(next(By::ValencyToml), crate::next::PAPER_TOML);
    assert_eq!(next(By::Answers), crate::next::PAPER_ANSWERS);
}

#[test]
fn a_named_pdf_goes_even_when_an_ignore_file_lists_it_but_a_main_file_doesnt() {
    let dir = folder(&[
        ("main.tex", ROOT),
        ("build/main.pdf", "%PDF-built"),
        ("build/draft.tex", ROOT),
        (".gitignore", "build/\n"),
    ]);
    assert_eq!(
        checked(&dir, Choice::Pdf("build/main.pdf".into())),
        Ok(Choice::Pdf("build/main.pdf".into()))
    );
    assert!(ignored(dir.path(), &Choice::Pdf("build/main.pdf".into())).unwrap());
    let err = checked(&dir, Choice::Tex("build/draft.tex".into())).unwrap_err();
    assert!(err.contains("submit leaves it out"), "{err}");

    let (packed, _) = pack(
        dir.path(),
        Some(Choice::Pdf("build/main.pdf".into())),
        &answers(),
    )
    .unwrap();
    let paths: Vec<_> = packed.manifest.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["main.pdf"]);
    assert_eq!(packed.manifest[0].size, "%PDF-built".len() as u64);
}

#[cfg(unix)]
#[test]
fn a_named_pdf_in_a_symlinked_folder_is_still_refused() {
    let dir = folder(&[("real/paper.pdf", "%PDF")]);
    std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("link")).unwrap();
    let err = checked(&dir, Choice::Pdf("link/paper.pdf".into())).unwrap_err();
    assert!(err.contains("symlinked folder"), "{err}");
}

#[test]
fn a_pdf_its_own_pattern_ignores_is_sent_and_not_listed_as_skipped() {
    let dir = folder(&[
        ("main.tex", ROOT),
        ("paper.pdf", "%PDF"),
        (".gitignore", "*.pdf\n"),
    ]);
    let (packed, _) = pack(
        dir.path(),
        Some(Choice::Pdf("paper.pdf".into())),
        &answers(),
    )
    .unwrap();
    assert_eq!(packed.manifest[0].path, "paper.pdf");
    assert!(
        packed.skipped.iter().all(|s| s.path != "paper.pdf"),
        "{:?}",
        packed.skipped.iter().map(|s| &s.path).collect::<Vec<_>>()
    );
}

fn proposed(files: &[(&str, &str)]) -> Option<(Vec<String>, String)> {
    let dir = folder(files);
    let listing = list_uncapped(dir.path()).unwrap();
    let survey = Survey::of(dir.path(), &listing).unwrap();
    proposal(dir.path(), &listing, &survey).map(|p| (p.pdfs, p.tex.unwrap()))
}

fn offered(pdfs: &[&str], tex: &str) -> Option<(Vec<String>, String)> {
    Some((pdfs.iter().map(|p| p.to_string()).collect(), tex.to_owned()))
}

#[test]
fn the_same_named_pdf_is_found_beside_the_main_file_or_in_build_or_out() {
    assert_eq!(
        proposed(&[("main.tex", ROOT), ("main.pdf", "%PDF")]),
        offered(&["main.pdf"], "main.tex")
    );
    assert_eq!(
        proposed(&[("paper/main.tex", ROOT), ("paper/main.pdf", "%PDF")]),
        offered(&["paper/main.pdf"], "paper/main.tex")
    );
    for pdf in ["build/main.pdf", "out/main.pdf"] {
        assert_eq!(
            proposed(&[("main.tex", ROOT), (pdf, "%PDF")]),
            offered(&[pdf], "main.tex")
        );
    }
    for pdf in ["src/build/main.pdf", "src/out/main.pdf", "build/main.pdf"] {
        assert_eq!(
            proposed(&[("src/main.tex", ROOT), (pdf, "%PDF")]),
            offered(&[pdf], "src/main.tex")
        );
    }
    assert_eq!(
        proposed(&[
            ("src/main.tex", ROOT),
            ("src/build/main.pdf", "%PDF"),
            ("src/main.pdf", "%PDF"),
        ]),
        offered(&["src/main.pdf"], "src/main.tex"),
        "only the first same-named PDF"
    );
}

#[test]
fn every_top_level_pdf_is_offered_after_the_same_named_one() {
    assert_eq!(
        proposed(&[
            ("main.tex", ROOT),
            ("slides.pdf", "%PDF"),
            ("build/main.pdf", "%PDF"),
            ("appendix.pdf", "%PDF"),
        ]),
        offered(
            &["build/main.pdf", "appendix.pdf", "slides.pdf"],
            "main.tex"
        )
    );
    assert_eq!(
        proposed(&[("src/main.tex", ROOT), ("paper.pdf", "%PDF")]),
        offered(&["paper.pdf"], "src/main.tex")
    );
}

#[test]
fn a_preprint_with_its_source_under_build_offers_the_top_level_pdf() {
    let preprint = [
        ("paper.pdf", "%PDF"),
        (
            "build/main.tex",
            "\\documentclass{article}\n\\graphicspath{{figures/}}\n\\begin{document}\n\
             \\includegraphics[width=\\linewidth]{plot}\n\\end{document}\n",
        ),
        ("build/figures/plot.pdf", "%PDF"),
        ("build/refs.bib", "@article{x}"),
    ];
    assert_eq!(
        proposed(&preprint),
        offered(&["paper.pdf"], "build/main.tex")
    );
}

#[test]
fn a_top_level_pdf_the_latex_includes_is_never_offered() {
    let including = |body: &str| {
        format!("\\documentclass{{article}}\n\\begin{{document}}\n{body}\n\\end{{document}}\n")
    };
    for body in [
        "\\includegraphics{diagram.pdf}",
        "\\includegraphics[scale=0.5]{diagram}",
        "\\includegraphics*{./diagram}",
        "\\includepdf[pages=-]{diagram}",
    ] {
        assert_eq!(
            proposed(&[
                ("main.tex", &including(body)),
                ("diagram.pdf", "%PDF"),
                ("main.pdf", "%PDF"),
            ]),
            offered(&["main.pdf"], "main.tex"),
            "{body}"
        );
    }
    assert_eq!(
        proposed(&[
            ("main.tex", &including("\\input{sections/figs}")),
            ("sections/figs.tex", "\\includegraphics{diagram}"),
            ("diagram.pdf", "%PDF"),
        ]),
        None,
        "an included figure in any .tex file"
    );
    assert_eq!(
        proposed(&[
            (
                "build/main.tex",
                &including("\\graphicspath{{../}}\\includegraphics{diagram}")
            ),
            ("diagram.pdf", "%PDF"),
        ]),
        None,
        "through graphicspath"
    );
    assert_eq!(
        proposed(&[
            (
                "build/main.tex",
                &including("\\includegraphics{../diagram}")
            ),
            ("diagram.pdf", "%PDF"),
        ]),
        None,
        "relative to the main file's folder"
    );
    assert_eq!(
        proposed(&[
            ("main.tex", &including("% \\includegraphics{diagram}")),
            ("diagram.pdf", "%PDF"),
        ]),
        offered(&["diagram.pdf"], "main.tex"),
        "a commented-out include doesn't count"
    );
}

#[test]
fn an_ignored_pdf_is_still_offered() {
    assert_eq!(
        proposed(&[
            ("main.tex", ROOT),
            ("build/main.pdf", "%PDF"),
            (".gitignore", "build/\n"),
        ]),
        offered(&["build/main.pdf"], "main.tex")
    );
    assert_eq!(
        proposed(&[
            ("main.tex", ROOT),
            ("paper.pdf", "%PDF"),
            (".hubignore", "*.pdf\n"),
        ]),
        offered(&["paper.pdf"], "main.tex")
    );
}

#[test]
fn other_pdfs_are_never_offered() {
    assert_eq!(
        proposed(&[("main.tex", ROOT), ("figs/paper.pdf", "%PDF")]),
        None
    );
    assert_eq!(
        proposed(&[("main.tex", "\\section{x}"), ("main.pdf", "%PDF")]),
        None,
        "no LaTeX main file"
    );
    assert_eq!(
        proposed(&[("main.tex", ROOT), (".build/main.pdf", "%PDF")]),
        None
    );
    assert_eq!(
        proposed(&[("main.tex", ROOT), (".draft.pdf", "%PDF")]),
        None
    );
    assert_eq!(
        proposed(&[("main.tex", ROOT), ("build/main.pdf/x", "%PDF")]),
        None
    );
    assert_eq!(
        proposed(&[
            ("main.tex", ROOT),
            ("v2/draft.tex", ROOT),
            ("v2/draft.pdf", "%PDF"),
        ]),
        None,
        "only for the main file Hub would read"
    );
}

#[test]
fn only_a_single_offered_pdf_is_recommended() {
    let one = Proposal {
        pdfs: vec!["paper.pdf".into()],
        tex: Some("main.tex".into()),
    };
    assert_eq!(one.recommended(), Some("paper.pdf"));
    let two = Proposal {
        pdfs: vec!["main.pdf".into(), "slides.pdf".into()],
        tex: Some("main.tex".into()),
    };
    assert_eq!(two.recommended(), None);
}

fn aged(dir: &TempDir, path: &str, seconds_ago: u64) {
    let at = std::time::SystemTime::now() - std::time::Duration::from_secs(seconds_ago);
    fs::File::options()
        .write(true)
        .open(dir.path().join(path))
        .unwrap()
        .set_modified(at)
        .unwrap();
}

fn stale_against(dir: &TempDir, pdf: &str) -> Option<String> {
    let listing = list_uncapped(dir.path()).unwrap();
    newer_tex(dir.path(), &listing, pdf).unwrap()
}

#[test]
fn a_pdf_older_than_a_tex_file_is_stale() {
    let dir = folder(&[
        ("main.tex", ROOT),
        ("sections/intro.tex", "\\section{Intro}"),
        ("build/main.pdf", "%PDF"),
        (".gitignore", "build/\n"),
    ]);
    aged(&dir, "build/main.pdf", 3600);
    aged(&dir, "main.tex", 1800);
    aged(&dir, "sections/intro.tex", 60);
    assert_eq!(
        stale_against(&dir, "build/main.pdf").as_deref(),
        Some("sections/intro.tex"),
        "names the newest .tex file"
    );
}

#[test]
fn a_pdf_within_the_tolerance_or_newer_is_not_stale() {
    let dir = folder(&[("main.tex", ROOT), ("main.pdf", "%PDF")]);
    aged(&dir, "main.tex", 100);
    aged(
        &dir,
        "main.pdf",
        100 + proposal::STALE_TOLERANCE.as_secs() - 1,
    );
    assert_eq!(stale_against(&dir, "main.pdf"), None);
    aged(&dir, "main.pdf", 50);
    assert_eq!(stale_against(&dir, "main.pdf"), None);
    aged(
        &dir,
        "main.pdf",
        100 + proposal::STALE_TOLERANCE.as_secs() + 2,
    );
    assert_eq!(stale_against(&dir, "main.pdf").as_deref(), Some("main.tex"));
}

#[test]
fn an_ignored_tex_file_doesnt_make_the_pdf_stale() {
    let dir = folder(&[
        ("main.tex", ROOT),
        ("main.pdf", "%PDF"),
        ("scratch/notes.tex", "x"),
        (".hubignore", "scratch/\n"),
    ]);
    aged(&dir, "main.tex", 3600);
    aged(&dir, "main.pdf", 1800);
    assert_eq!(stale_against(&dir, "main.pdf"), None);
}

#[test]
fn the_stale_pdf_setting_comes_from_the_flag_then_valency_toml_then_the_config_file() {
    use crate::answers::StalePdf::*;
    assert_eq!(stale_setting(None, None, None), (Ask, StaleFrom::Default));
    assert_eq!(
        stale_setting(None, None, Some(Allow)),
        (Allow, StaleFrom::Config)
    );
    assert_eq!(
        stale_setting(None, Some(UseLatex), Some(Allow)),
        (UseLatex, StaleFrom::ValencyToml)
    );
    assert_eq!(
        stale_setting(Some(Stop), Some(UseLatex), Some(Allow)),
        (Stop, StaleFrom::Flag)
    );
}

#[test]
fn a_pdf_any_brace_argument_names_is_a_figure() {
    let including = |body: &str| {
        format!("\\documentclass{{article}}\n\\begin{{document}}\n{body}\n\\end{{document}}\n")
    };
    for body in [
        "\\plotone{diagram.pdf}",
        "\\newcommand{\\fig}[1]{\\includegraphics{#1}}\\fig{diagram}",
        "\\includepdfmerge{appendix.pdf,1-3,diagram,2}",
        "\\includegraphics[0,0][50,50]{diagram}",
        "\\includegraphics{\"diagram.pdf\"}",
    ] {
        assert_eq!(
            proposed(&[
                ("main.tex", &including(body)),
                ("diagram.pdf", "%PDF"),
                ("paper.pdf", "%PDF"),
            ]),
            offered(&["paper.pdf"], "main.tex"),
            "{body}"
        );
    }
    let far = format!(
        "{}\\includegraphics{{diagram}}",
        "% padding\n".repeat(120_000)
    );
    assert_eq!(
        proposed(&[
            ("main.tex", &including(&far)),
            ("diagram.pdf", "%PDF"),
            ("paper.pdf", "%PDF"),
        ]),
        offered(&["paper.pdf"], "main.tex"),
        "past the first MiB"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_figure_name_matches_only_its_own_spelling() {
    assert_eq!(
        proposed(&[
            (
                "main.tex",
                "\\documentclass{article}\\begin{document}\\includegraphics{plot.pdf}\\end{document}"
            ),
            ("plot.pdf", "%PDF"),
            ("Plot.pdf", "%PDF"),
        ]),
        offered(&["Plot.pdf"], "main.tex")
    );
}

#[test]
fn arguments_that_name_no_file_dont_hide_a_pdf() {
    let doc = |body: &str| {
        format!("\\documentclass{{report}}\n\\begin{{document}}\n{body}\n\\end{{document}}\n")
    };
    assert_eq!(
        proposed(&[
            (
                "main.tex",
                &doc("\\label{main}\\bibliography{main}\\cite{paper}")
            ),
            ("main.bib", "@article{x}"),
            ("main.pdf", "%PDF"),
        ]),
        offered(&["main.pdf"], "main.tex"),
        "the PDF named after the main file is never a figure"
    );
    assert_eq!(
        proposed(&[
            (
                "main.tex",
                &doc("\\begin{abstract}x\\end{abstract}\\ref{paper}")
            ),
            ("abstract.pdf", "%PDF"),
            ("report.pdf", "%PDF"),
            ("paper.pdf", "%PDF"),
        ]),
        offered(&["abstract.pdf", "paper.pdf", "report.pdf"], "main.tex")
    );
}

#[test]
fn a_figure_named_in_another_case_is_left_out_when_no_pdf_has_its_spelling() {
    let doc = "\\documentclass{article}\\begin{document}\\includegraphics{Diagram}\\includegraphics{plot}\\end{document}";
    assert_eq!(
        proposed(&[
            ("main.tex", doc),
            ("diagram.pdf", "%PDF"),
            ("plot.PDF", "%PDF"),
            ("paper.pdf", "%PDF"),
        ]),
        offered(&["paper.pdf"], "main.tex")
    );
}

#[test]
fn a_capitalised_word_doesnt_hide_a_pdf_of_that_name() {
    let doc = "\\documentclass{article}\\date{Draft}\\begin{document}\\textbf{Paper}\
               \\subsubsection{Supplement}\\end{document}";
    assert_eq!(
        proposed(&[
            ("main.tex", doc),
            ("draft.pdf", "%PDF"),
            ("paper.pdf", "%PDF"),
            ("supplement.pdf", "%PDF"),
        ]),
        offered(&["draft.pdf", "paper.pdf", "supplement.pdf"], "main.tex")
    );
}

#[test]
fn only_a_plain_file_name_matches_in_another_case() {
    let doc = |body: &str| {
        format!("\\documentclass{{article}}\\begin{{document}}{body}\\end{{document}}")
    };
    assert_eq!(
        proposed(&[
            ("main.tex", &doc("\\textsc{Paper}\\mybox{Draft}")),
            ("paper.pdf", "%PDF"),
            ("draft.pdf", "%PDF"),
        ]),
        offered(&["draft.pdf", "paper.pdf"], "main.tex"),
        "a word under a command in neither list"
    );
    for body in ["\\mybox{Diagram.pdf}", "\\mybox{./Diagram}"] {
        assert_eq!(
            proposed(&[
                ("main.tex", &doc(body)),
                ("diagram.pdf", "%PDF"),
                ("paper.pdf", "%PDF"),
            ]),
            offered(&["paper.pdf"], "main.tex"),
            "{body}"
        );
    }
}
