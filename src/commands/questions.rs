//! `init --questions`: what an agent needs to ask the researcher, in one read. Writes nothing.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::io;
use std::path::Path;

use serde_json::{Value, json};

use crate::answers::ReviewChoice;
use crate::archive;
use crate::authors_book::AuthorsBook;
use crate::cli::CliError;
use crate::commands::authors;
use crate::hub::{HubApi, Reference};
use crate::output::{err, errln, outln};
use crate::paper::{self, By, Choice, Chosen, Matching, Survey};
use crate::valency_toml;

/// With `--json`, one object: `reference` is what `GET reference` returns, `draft` is the merged
/// author draft, and `paper` says which files could be the paper. Without it, the same on stderr.
/// Reads the author book, never writes it.
pub async fn questions(
    hub: &impl HubApi,
    root: &Path,
    book: io::Result<AuthorsBook>,
    json: bool,
    paper: Option<Choice>,
) -> Result<(), CliError> {
    let book = authors::book_or_warn(book, |line| errln!("{line}"));
    let reference = hub.reference().await?;
    let me = hub.whoami().await?;
    let entries = book.as_ref().map_or(&[][..], AuthorsBook::entries);
    let listed = paper::list_uncapped(root)?;
    let survey = Survey::of(root, &listed)?;
    let matching = paper::matching(root, &listed, &survey);
    let chosen = chosen(root, &listed, paper)?;
    let choice = chosen.as_ref().map(|c| &c.choice);
    // The PDF built from a main file has its byline, which Hub drafts from the source.
    let draft_from = match (choice, &matching) {
        (Some(Choice::Pdf(pdf)), Some(matching)) if *pdf == matching.pdf => {
            Some(Choice::Tex(matching.tex.clone()))
        }
        _ => choice.cloned(),
    };
    let draft = authors::draft(hub, root, &me.user, entries, draft_from.as_ref()).await?;
    let paper = paper_json(&survey, matching.as_ref(), choice);
    let suggested = valency_toml::read_review_choice(&root.join("valency.toml"))
        .ok()
        .flatten()
        .unwrap_or(ReviewChoice::DEFAULT);
    if json {
        let out = json!({
            "reference": reference,
            "draft": authors::draft_json(&draft),
            "paper": paper,
            "review_choice": {
                "options": ReviewChoice::ALL.map(ReviewChoice::key),
                "suggested": suggested.key(),
            },
        });
        outln!("{out}");
    } else {
        err!("{}", listing(&reference));
        err!("{}", authors::listing(&draft, &me.user.organizations));
        let said = matches!(draft.source, authors::Source::Pdf(_));
        err!(
            "{}",
            paper_listing(&survey, matching.as_ref(), chosen.as_ref(), said)
        );
        err!("{}", review_choice_listing(suggested));
    }
    Ok(())
}

/// The flag's choice, else the `pdf` or `tex` an earlier `init` wrote. A valency.toml that
/// doesn't parse is left for `submit` to report, but a choice in it that `submit` would refuse
/// is refused here too, rather than drafting from a file the researcher didn't choose.
fn chosen(
    root: &Path,
    listed: &archive::Listing,
    flag: Option<Choice>,
) -> Result<Option<Chosen>, CliError> {
    let chosen = match flag {
        Some(choice) => Chosen {
            choice,
            by: By::Flag,
        },
        None => {
            let Ok(answers) = valency_toml::read(&root.join("valency.toml")) else {
                return Ok(None);
            };
            match paper::from_answers(&answers).map_err(CliError::Paper)? {
                Some(choice) => Chosen {
                    choice,
                    by: By::ValencyToml,
                },
                None => return Ok(None),
            }
        }
    };
    let choice = paper::check(root, listed, &chosen).map_err(CliError::Paper)?;
    Ok(Some(Chosen {
        choice,
        by: chosen.by,
    }))
}

fn choice_json(choice: &Choice) -> Value {
    json!({ choice.key(): choice.path() })
}

/// The folder's candidates, with the PDF built from the main file first, when it is there.
fn candidates(survey: &Survey, matching: Option<&Matching>) -> Vec<Choice> {
    let mut candidates = survey.candidates();
    if let Some(matching) = matching {
        let built = Choice::Pdf(matching.pdf.clone());
        candidates.retain(|c| *c != built);
        candidates.insert(0, built);
    }
    candidates
}

fn is_built(choice: &Choice, matching: Option<&Matching>) -> bool {
    matches!((choice, matching), (Choice::Pdf(pdf), Some(m)) if *pdf == m.pdf)
}

/// A researcher should choose when the survey says so, or the PDF built from the main file is
/// there, which `submit` won't send without a choice.
fn ambiguous(survey: &Survey, matching: Option<&Matching>) -> bool {
    survey.ambiguous() || matching.is_some()
}

fn paper_json(survey: &Survey, matching: Option<&Matching>, chosen: Option<&Choice>) -> Value {
    let reading = chosen.map_or_else(|| survey.reading(), Choice::reading);
    let candidates: Vec<Value> = candidates(survey, matching)
        .iter()
        .map(|choice| {
            let mut out = choice_json(choice);
            if is_built(choice, matching) {
                out["recommended"] = json!(true);
            }
            out
        })
        .collect();
    json!({
        "ambiguous": ambiguous(survey, matching),
        "candidates": candidates,
        "chosen": chosen.map(choice_json),
        "hub_reads": reading.json(),
    })
}

/// `reading_said`: the author draft already said how Hub will read the paper.
fn paper_listing(
    survey: &Survey,
    matching: Option<&Matching>,
    chosen: Option<&Chosen>,
    reading_said: bool,
) -> String {
    let mut out = match chosen {
        Some(Chosen { choice, by }) => format!(
            "The paper (pdf or tex), from {}: {} {}\n",
            match by {
                By::Flag => format!("--{}", choice.key()),
                By::ValencyToml | By::Answers => "valency.toml".to_owned(),
            },
            choice.key(),
            choice.path()
        ),
        None => String::new(),
    };
    let chosen = chosen.map(|c| &c.choice);
    if chosen.is_none() && ambiguous(survey, matching) {
        out += "The paper could be any of these; ask which (pdf or tex):\n";
        for choice in candidates(survey, matching) {
            let _ = write!(out, "  {} {}", choice.key(), choice.path());
            if let (true, Some(m)) = (is_built(&choice, matching), matching) {
                let _ = write!(out, " (recommended: the PDF built from {})", m.tex);
            }
            out.push('\n');
        }
    }
    if !reading_said {
        out += &chosen
            .map_or_else(|| survey.reading(), Choice::reading)
            .line();
        out.push('\n');
    }
    out
}

fn review_choice_listing(suggested: ReviewChoice) -> String {
    let mut out = String::from(
        "Valency review and DOI (review_choice), sent before each finalize; a review uses Hub's \
         weekly allowance:\n",
    );
    for choice in ReviewChoice::ALL {
        let mark = if choice == suggested {
            ", suggested"
        } else {
            ""
        };
        let _ = writeln!(out, "  {} ({}{mark})", choice.key(), choice.label());
    }
    out
}

fn listing(reference: &Reference) -> String {
    let mut out = String::from("Licenses (license):\n");
    for license in &reference.licenses {
        let _ = writeln!(out, "  {} ({})", license.id, license.full_name);
    }
    out += "Credit roles (credit_roles):\n";
    for role in &reference.credit_roles {
        let _ = writeln!(out, "  {}", role.key);
    }
    out += "Fields (fields.primary, fields.secondary):\n";
    let mut field_labels = BTreeMap::new();
    for domain in &reference.domains {
        let _ = writeln!(out, "  {}", domain.label);
        for field in &domain.fields {
            let _ = writeln!(out, "    {} ({})", field.slug, field.label);
            field_labels.insert(field.slug.as_str(), field.label.as_str());
        }
    }
    out += "Topics (fields.topics), by field:\n";
    let mut by_field: BTreeMap<&str, Vec<_>> = BTreeMap::new();
    for topic in &reference.topics {
        by_field.entry(&topic.field_slug).or_default().push(topic);
    }
    for (field, topics) in by_field {
        let _ = writeln!(
            out,
            "  {}",
            field_labels.get(field).copied().unwrap_or(field)
        );
        for topic in topics {
            let _ = writeln!(out, "    {} ({})", topic.slug, topic.label);
        }
    }
    out += "AI templates (ai.contributors.template_id, then component_ids):\n";
    for template in &reference.machine_templates {
        let _ = writeln!(out, "  {} ({})", template.id, template.display_name);
        for component in &template.components {
            let _ = writeln!(out, "    {} ({})", component.id, component.display_name);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;
    use crate::hub::fake::{self, Call, FakeHub};
    use crate::hub::{AuthorDraft, HubError, Topic};

    #[test]
    fn lists_each_kind_with_the_key_valency_toml_takes() {
        let mut reference = fake::reference();
        reference.topics.push(Topic {
            slug: "tides".into(),
            label: "Tides".into(),
            field_slug: "oceanography".into(),
        });

        assert_eq!(
            listing(&reference),
            "Licenses (license):\n\
             \x20 CC-BY-4.0 (Creative Commons Attribution 4.0 International)\n\
             Credit roles (credit_roles):\n\
             \x20 Software\n\
             Fields (fields.primary, fields.secondary):\n\
             \x20 Physical Sciences\n\
             \x20   oceanography (Oceanography)\n\
             Topics (fields.topics), by field:\n\
             \x20 Oceanography\n\
             \x20   ocean-mixing (Ocean mixing)\n\
             \x20   tides (Tides)\n\
             AI templates (ai.contributors.template_id, then component_ids):\n\
             \x20 00000000-0000-0000-0000-000000002b7e (Claude)\n\
             \x20   00000000-0000-0000-0000-000000003c8f (Claude Opus)\n"
        );
    }

    fn folder() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("main.tex"), "\\author{Charles Babbage}").unwrap();
        dir
    }

    fn files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut found = Vec::new();
        let mut stack = vec![dir.to_owned()];
        while let Some(next) = stack.pop() {
            for entry in fs::read_dir(next).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    found.push((path.clone(), fs::read(&path).unwrap()));
                }
            }
        }
        found.sort();
        found
    }

    fn answering() -> FakeHub {
        FakeHub::default()
            .reference_replies([Ok(fake::reference())])
            .whoami_replies([Ok(fake::whoami(true))])
            .draft_authors_replies([Ok(AuthorDraft {
                main_file: Some("main.tex".into()),
                authors: vec![],
            })])
    }

    #[tokio::test]
    async fn reads_the_reference_the_account_and_the_draft_and_writes_nothing() {
        let paper = folder();
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("authors.json");
        let mut seeded = AuthorsBook::open_at(path.clone()).unwrap();
        seeded
            .add_confirmed(&[crate::answers::Author::Person(
                authors::person_from_account(&fake::whoami(true).user),
            )])
            .unwrap();
        let (paper_before, home_before) = (files(paper.path()), files(home.path()));
        let hub = answering();

        questions(&hub, paper.path(), AuthorsBook::open_at(path), true, None)
            .await
            .unwrap();

        assert!(
            matches!(
                &hub.calls()[..],
                [Call::Reference, Call::WhoAmI, Call::DraftAuthors(_)]
            ),
            "{:?}",
            hub.calls()
        );
        assert_eq!(files(paper.path()), paper_before);
        assert_eq!(files(home.path()), home_before);
    }

    #[tokio::test]
    async fn an_absent_author_book_stays_absent() {
        let paper = folder();
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("valency").join("authors.json");

        questions(
            &answering(),
            paper.path(),
            AuthorsBook::open_at(path),
            false,
            None,
        )
        .await
        .unwrap();

        assert!(files(home.path()).is_empty());
    }

    #[tokio::test]
    async fn goes_on_without_an_unreadable_book() {
        let paper = tempfile::tempdir().unwrap();
        let hub = FakeHub::default()
            .reference_replies([Ok(fake::reference())])
            .whoami_replies([Ok(fake::whoami(true))]);
        let unreadable = Err(io::Error::new(io::ErrorKind::InvalidData, "not JSON"));

        questions(&hub, paper.path(), unreadable, false, None)
            .await
            .unwrap();

        assert_eq!(hub.calls(), [Call::Reference, Call::WhoAmI]);
    }

    #[tokio::test]
    async fn passes_hubs_error_through() {
        let hub =
            FakeHub::default().reference_replies([Err(fake::api_error(401, "cli_token_invalid"))]);

        let err = questions(
            &hub,
            folder().path(),
            Err(io::Error::other("x")),
            true,
            None,
        )
        .await
        .unwrap_err();

        assert!(
            matches!(err, CliError::Hub(HubError::Unauthorized(_))),
            "{err:?}"
        );
        assert_eq!(hub.calls(), [Call::Reference]);
    }
}
