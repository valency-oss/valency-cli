//! `submit --dry-run`: what `submit` would send and do, with only GETs and Hub's `check`.

use std::path::Path;

use serde_json::{Value, json};

use super::paper_choice::{Assessment, assess, newer_than_source, proposal_message, stale_message};
use super::{
    ChoiceSource, Gone, NO_REVIEW_CHOICE, Outcome, Pointer, Remote, Step, next_step, read,
    review_choice_of, short,
};
use crate::answers::{ReviewChoice, StalePdf};
use crate::archive::{self, Limits, Packed};
use crate::cli::CliError;
use crate::exit::Exit;
use crate::hub::{HubApi, WorkId};
use crate::output::{err, errln, outln};
use crate::paper::{self, By, Choice, Chosen, Proposal, StaleFrom, Survey};
use crate::valency_toml;

const NOT_SENT: &str = "This run sends no files, so how Hub reads them applies only to a new \
                        upload; Hub keeps how it read the files it already has.";

pub const LIMIT: &str = "Hub reads the paper only after the upload, so a dry run can't tell \
                         whether Hub will find a duplicate or fail to parse it.";

const VERSION_NOTE: &str = "If submit sends the answers, their version notes are --version-note's, \
                            in place of valency.toml's version_notes, which stays as it is.";

const ASKS_AT_A_TERMINAL: &str = "At a terminal, without --yes or --json, submit asks for the \
                                  choice before it sends or finishes an upload, and saves it in \
                                  valency.toml.";

/// What `submit` would do next, read from Hub as a fresh run would.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    NewPaper,
    NewVersion {
        title: String,
    },
    NewPaperAgain {
        title: String,
    },
    Unchanged {
        title: String,
    },
    ReplaceStaleUpload {
        submission: String,
    },
    Resume {
        submission: String,
        review_url: String,
    },
    FinishInReview {
        submission: String,
        review_url: String,
    },
    AlreadyFinalized {
        review_url: String,
    },
    ReportFailure {
        submission: String,
        code: String,
        review_url: String,
    },
}

impl Plan {
    /// `Err` when `submit` would only stop with an error, which the dry run reports as its own.
    fn from_remote(remote: &Remote, packed: &Packed) -> Result<Plan, Outcome> {
        let (submission, review_url) = match remote {
            Remote::Submission(s) => (short(s.id.0), s.review_url.clone()),
            _ => Default::default(),
        };
        Ok(match next_step(remote, &packed.sha256, false) {
            Step::Create { .. } => Plan::NewPaper,
            Step::ConfirmNewVersion { title, .. } => Plan::NewVersion { title },
            Step::ConfirmNewPaper { title } => Plan::NewPaperAgain { title },
            Step::Discard(_) => Plan::ReplaceStaleUpload { submission },
            Step::Wait(_) | Step::Finish(_) => Plan::Resume {
                submission,
                review_url,
            },
            Step::ConfirmThenFinish(_) => Plan::FinishInReview {
                submission,
                review_url,
            },
            Step::Done(Outcome::Unchanged { title, .. }) => Plan::Unchanged { title },
            Step::Done(Outcome::Finalized { review_url, .. }) => {
                Plan::AlreadyFinalized { review_url }
            }
            Step::Done(Outcome::Failed { failure, .. }) => Plan::ReportFailure {
                submission,
                code: failure.map_or_else(|| "unknown".to_owned(), |f| f.code),
                review_url,
            },
            Step::Done(outcome) => return Err(outcome),
        })
    }

    /// Whether `submit` would upload this folder, so that how Hub reads it applies.
    fn uploads(&self) -> bool {
        matches!(
            self,
            Plan::NewPaper
                | Plan::NewVersion { .. }
                | Plan::NewPaperAgain { .. }
                | Plan::ReplaceStaleUpload { .. }
        )
    }

    fn action(&self) -> &'static str {
        match self {
            Plan::NewPaper => "new_paper",
            Plan::NewVersion { .. } => "new_version",
            Plan::NewPaperAgain { .. } => "new_paper_again",
            Plan::Unchanged { .. } => "unchanged",
            Plan::ReplaceStaleUpload { .. } => "replace_stale_upload",
            Plan::Resume { .. } => "resume",
            Plan::FinishInReview { .. } => "finish_in_review",
            Plan::AlreadyFinalized { .. } => "already_finalized",
            Plan::ReportFailure { .. } => "report_failure",
        }
    }

    fn sends_answers(&self) -> bool {
        self.uploads() || matches!(self, Plan::Resume { .. } | Plan::FinishInReview { .. })
    }

    /// Whether `submit` may ask a question, which `--yes` answers. After a stale upload, it
    /// depends on whether Hub gets the upload and on what `[hub]` holds besides.
    fn asks(&self) -> bool {
        matches!(
            self,
            Plan::NewVersion { .. }
                | Plan::NewPaperAgain { .. }
                | Plan::ReplaceStaleUpload { .. }
                | Plan::Resume { .. }
                | Plan::FinishInReview { .. }
        )
    }

    pub fn message(&self) -> String {
        match self {
            Plan::NewPaper => "Would submit this folder as a new paper.".into(),
            Plan::NewVersion { title } => {
                format!("Would ask, then send this folder as a new version of \"{title}\".")
            }
            Plan::NewPaperAgain { title } => format!(
                "\"{title}\" was removed from Hub. Would ask, then submit this folder again as a \
                 new paper."
            ),
            Plan::Unchanged { title } => format!(
                "Would send nothing: nothing changed since the version of \"{title}\" on Hub."
            ),
            Plan::ReplaceStaleUpload { submission } => format!(
                "Submission {submission} is waiting for an upload an earlier run started. Would \
                 wait up to 30 seconds for Hub to get it, then ask before finishing that \
                 submission with the files that run uploaded. If Hub doesn't get it, would discard it and go on as if valency.toml \
                 had no submission id, which may also ask a question."
            ),
            Plan::Resume {
                submission,
                review_url,
            } => format!(
                "Would continue submission {submission}, with the files an earlier run uploaded: \
                 wait for Hub to parse them, then ask before finishing it with the answers in \
                 valency.toml, replacing edits made in the Hub wizard. Files changed since aren't \
                 sent. See it on Hub: {review_url}"
            ),
            Plan::FinishInReview {
                submission,
                review_url,
            } => format!(
                "Submission {submission} is waiting in review on Hub. Would ask, then finish it \
                 with the files an earlier run uploaded and the answers in valency.toml, replacing \
                 edits made in the Hub wizard. Files changed since aren't sent. See it on Hub: \
                 {review_url}"
            ),
            Plan::AlreadyFinalized { review_url } => format!(
                "Would send nothing: it's already finalized. Preview and publish it on Hub: \
                 {review_url}"
            ),
            Plan::ReportFailure {
                submission,
                code,
                review_url,
            } => format!(
                "Hub couldn't process submission {submission} ({code}): {review_url}. Would \
                 report it and \
                 remove its id from valency.toml's [hub] table, so the next submit no longer \
                 resumes it."
            ),
        }
    }

    fn json(&self) -> Value {
        json!({ "action": self.action(), "asks": self.asks(), "message": self.message() })
    }
}

#[derive(Debug, Default)]
pub struct PaperFlags {
    pub choice: Option<Choice>,
    pub stale_pdf: Option<StalePdf>,
    pub config_stale_pdf: Option<StalePdf>,
}

/// Writes nothing: the only requests are GETs of what `[hub]` points at, and Hub's `check`.
pub async fn dry_run(
    hub: &impl HubApi,
    root: &Path,
    json: bool,
    work: Option<WorkId>,
    paper: PaperFlags,
    version_note: Option<&str>,
    review_choice: Option<ReviewChoice>,
) -> Result<Exit, CliError> {
    let answers = super::with_version_note(
        valency_toml::read(&root.join("valency.toml"))?,
        version_note,
    )?;
    let pointer = Pointer::from_toml(answers.hub.as_ref()).with_work(work)?;
    let stale = paper::stale_setting(paper.stale_pdf, answers.stale_pdf, paper.config_stale_pdf);
    let mut offered = None;
    let (send, proposed, stale_json) = match assess(root, paper.choice, &answers)? {
        Assessment::Settled(chosen) => (chosen, Value::Null, Value::Null),
        Assessment::Proposed(proposal) => {
            let stale_json = match proposal.recommended() {
                Some(pdf) => match newer_than_source(root, pdf)? {
                    Some(newer) => stale_json(pdf, &newer, stale, "If you choose the PDF: "),
                    None => Value::Null,
                },
                None => Value::Null,
            };
            let proposed = json!({
                "pdfs": proposal.pdfs,
                "recommended": proposal.recommended(),
                "tex": proposal.tex,
                "message": proposal_message(&proposal),
            });
            offered = Some(proposal);
            (None, proposed, stale_json)
        }
        Assessment::Stale { chosen, newer } => {
            let stale_json = stale_json(chosen.choice.path(), &newer, stale, "");
            let send = (stale.0 != StalePdf::UseLatex).then_some(chosen);
            (send, Value::Null, stale_json)
        }
    };
    // Over Hub's limits, the folder can't go as LaTeX, but the PDF alone may.
    let (packed, chosen) = match (paper::pack_chosen(root, send), offered) {
        (Err(CliError::Pack(_)), Some(Proposal { pdfs, tex })) => {
            return Err(CliError::PaperChoiceNeeded { pdfs, tex });
        }
        (packed, _) => packed?,
    };
    // A chosen PDF is the whole reading, and nothing beside it is sent to warn about.
    let survey = match chosen.as_ref().map(|c| &c.choice) {
        Some(Choice::Pdf(_)) => Survey::default(),
        _ => Survey::of(root, &archive::list(root, Limits::HUB)?)?,
    };
    err!("{}", files(&packed));
    let ignored = match &chosen {
        Some(c) if paper::ignored(root, &c.choice)? => Some(format!(
            "{} is sent although a .gitignore or .hubignore lists it: naming it with --pdf or \
             pdf chooses it.",
            c.choice.path()
        )),
        _ => None,
    };
    let mut paper = paper_json(&survey, chosen.as_ref(), ignored);
    let mut message = paper["message"].as_str().expect("a string").to_owned();
    for note in [&proposed, &stale_json] {
        if let Some(line) = note["message"].as_str() {
            message = format!("{message}\n{line}");
        }
    }
    paper["message"] = json!(message);
    paper["proposed"] = proposed;
    paper["stale"] = stale_json;
    errln!("{}", paper["message"].as_str().expect("a string"));
    let remote = read(hub, pointer, work).await?;
    if let (Some(_), Remote::Work(removed)) = (work, &remote)
        && removed.removed
    {
        return Err(CliError::WorkRemoved {
            work: removed.id.0,
            title: removed.title.clone(),
        });
    }
    let target: Option<WorkId> = match &remote {
        Remote::Work(work) if work.removed => None,
        Remote::Gone(Gone::Work(_)) => None,
        _ => pointer.work,
    };
    hub.check(&answers, target).await?;
    errln!("Hub accepts the answers.");
    let plan = match Plan::from_remote(&remote, &packed) {
        Ok(plan) => plan,
        Err(outcome) => {
            for line in outcome.lines() {
                errln!("{line}");
            }
            if json {
                outln!("{}", outcome.json());
            }
            return Ok(Exit::from(&outcome));
        }
    };
    errln!("{}\n{LIMIT}", plan.message());
    if version_note.is_some() && plan.sends_answers() {
        errln!("{VERSION_NOTE}");
    }
    let review_choice = review_choice_json(review_choice_of(review_choice, &answers), &plan);
    if plan.sends_answers() {
        errln!("{}", review_choice["message"].as_str().expect("a string"));
    }
    paper["applies"] = json!(plan.uploads());
    if !plan.uploads() {
        errln!("{NOT_SENT}");
        let message = format!(
            "{}\n{NOT_SENT}",
            paper["message"].as_str().expect("a string")
        );
        paper["message"] = json!(message);
    }
    if json {
        let mut ready = ready_json(&packed);
        ready["plan"] = plan.json();
        ready["paper"] = paper;
        ready["review_choice"] = review_choice;
        outln!("{ready}");
    }
    Ok(Exit::Ok)
}

fn review_choice_json(choice: Option<(ReviewChoice, ChoiceSource)>, plan: &Plan) -> Value {
    let named = |(choice, source): (ReviewChoice, ChoiceSource)| match source {
        ChoiceSource::Flag => format!("--review-choice {}", choice.key()),
        _ => format!("review_choice = \"{}\"", choice.key()),
    };
    let message = match choice {
        Some(given) if !plan.sends_answers() => format!(
            "This run sends no answers, so {} isn't sent either.",
            named(given)
        ),
        Some(given @ (choice, _)) => {
            let asks = match choice {
                ReviewChoice::ReviewAndDoi => "a Valency review and a DOI preference",
                ReviewChoice::ReviewOnly => "a Valency review and no DOI preference",
                ReviewChoice::Neither => "no Valency review and no DOI preference",
            };
            format!(
                "Before finalizing, would save {} on the upload: {asks}. Hub decides what it can \
                 grant; a dry run doesn't ask it.",
                named(given)
            )
        }
        None => format!("{NO_REVIEW_CHOICE} {ASKS_AT_A_TERMINAL}"),
    };
    json!({
        "choice": choice.map(|(c, _)| c.key()),
        "source": choice.map(|(_, s)| s.key()),
        "applies": choice.is_some() && plan.sends_answers(),
        "message": message,
    })
}

fn stale_json(pdf: &str, newer: &str, stale: (StalePdf, StaleFrom), lead: &str) -> Value {
    json!({
        "pdf": pdf,
        "newer_tex": newer,
        "setting": stale.0.key(),
        "setting_from": stale.1.key(),
        "message": format!("{lead}{}", stale_message(pdf, newer, stale)),
    })
}

/// How Hub will read the paper, and anything the researcher may want to change about it.
fn paper_json(survey: &Survey, chosen: Option<&Chosen>, ignored: Option<String>) -> Value {
    let reading = chosen.map_or_else(|| survey.reading(), |c| c.choice.reading());
    let mut warnings = survey.warnings(chosen);
    warnings.extend(ignored);
    let mut message = reading.line();
    for warning in &warnings {
        message += "\n";
        message += warning;
    }
    let mut out = reading.json();
    out["chosen_by"] = json!(chosen.map(|c| match c.by {
        By::Flag => "flag",
        By::ValencyToml | By::Answers | By::Prompt => "valency_toml",
    }));
    out["warnings"] = json!(warnings);
    out["message"] = json!(message);
    out
}

fn files(packed: &Packed) -> String {
    let count = packed.manifest.len();
    let total = packed.manifest.iter().map(|entry| entry.size).sum();
    let mut out = format!(
        "Included {count} {} ({})\n",
        if count == 1 { "file" } else { "files" },
        decimal_size(total)
    );
    for entry in &packed.manifest {
        out += &format!("  {}\n", entry.path);
    }
    if !packed.skipped.is_empty() {
        out += "Skipped:\n";
    }
    for skipped in &packed.skipped {
        out += &format!("  {} ({})\n", skipped.path, skipped.reason.as_str());
    }
    out += &format!(
        "sha256:{} ({} archive)\n",
        packed.sha256,
        decimal_size(packed.bytes.len() as u64)
    );
    out
}

fn ready_json(packed: &Packed) -> Value {
    let files: Vec<_> = packed
        .manifest
        .iter()
        .map(|e| json!({ "path": e.path, "size": e.size, "sha256": e.sha256.to_string() }))
        .collect();
    let skipped: Vec<_> = packed
        .skipped
        .iter()
        .map(|s| json!({ "path": s.path, "reason": s.reason.as_str() }))
        .collect();
    json!({ "status": "ready", "archive": {
        "sha256": packed.sha256.to_string(),
        "size": packed.bytes.len(),
        "files": files,
        "skipped": skipped,
    }})
}

pub(crate) use crate::archive::decimal_size;

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;
    use tempfile::TempDir;

    use super::*;
    use crate::hub::fake::{self, Call, FakeHub, SUBMISSION, WORK, status, work};
    use crate::hub::{Failure, SubmissionState::*};

    const EXAMPLE: &str = include_str!("../../../tests/fixtures/answers/example.toml");

    fn folder(hub: Option<&str>) -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("main.tex"), "\\documentclass{article}").unwrap();
        let answers = &EXAMPLE[..EXAMPLE.find("[hub]").unwrap()];
        if let Some(hub) = hub {
            fs::write(dir.path().join("valency.toml"), format!("{answers}{hub}")).unwrap();
        }
        dir
    }

    fn submission_pointer() -> String {
        format!("[hub]\nsubmission = \"{SUBMISSION}\"\nwork = \"{WORK}\"\n")
    }

    fn work_pointer() -> String {
        format!("[hub]\nwork = \"{WORK}\"\n")
    }

    fn sha(dir: &TempDir) -> crate::archive::Sha256 {
        archive::pack(dir.path()).unwrap().sha256
    }

    #[tokio::test]
    async fn a_new_paper_is_checked_with_no_target() {
        let dir = folder(Some(""));
        let hub = FakeHub::default().check_replies([Ok(())]);

        let exit = dry_run(
            &hub,
            dir.path(),
            false,
            None,
            PaperFlags::default(),
            None,
            None,
        )
        .await
        .unwrap();

        assert_eq!(exit, Exit::Ok);
        assert_eq!(hub.calls(), [Call::Check(None)]);
    }

    #[tokio::test]
    async fn a_paper_on_hub_is_read_then_checked_as_its_new_version() {
        let dir = folder(Some(&work_pointer()));
        let hub = FakeHub::default()
            .work_replies([Ok(work(None))])
            .check_replies([Ok(())]);

        dry_run(
            &hub,
            dir.path(),
            true,
            None,
            PaperFlags::default(),
            None,
            None,
        )
        .await
        .unwrap();

        assert_eq!(hub.calls(), [Call::Work(WORK), Call::Check(Some(WORK))]);
    }

    #[tokio::test]
    async fn work_flag_plans_a_new_version_and_writes_nothing() {
        let dir = folder(Some(""));
        let toml = fs::read(dir.path().join("valency.toml")).unwrap();
        let hub = FakeHub::default()
            .work_replies([Ok(work(None))])
            .check_replies([Ok(())]);

        let exit = dry_run(
            &hub,
            dir.path(),
            true,
            Some(WORK),
            PaperFlags::default(),
            None,
            None,
        )
        .await
        .unwrap();

        assert_eq!(exit, Exit::Ok);
        assert_eq!(hub.calls(), [Call::Work(WORK), Call::Check(Some(WORK))]);
        assert_eq!(fs::read(dir.path().join("valency.toml")).unwrap(), toml);
        let plan = Plan::from_remote(
            &Remote::Work(work(None)),
            &archive::pack(dir.path()).unwrap(),
        );
        assert_eq!(plan.unwrap().action(), "new_version");
    }

    #[tokio::test]
    async fn work_flag_stops_on_a_removed_or_unknown_work_before_the_check() {
        let removed = crate::hub::Work {
            removed: true,
            ..work(None)
        };
        for (reply, code) in [
            (Ok(removed), "work_removed"),
            (Err(fake::api_error(404, "not_found")), "not_found"),
        ] {
            let dir = folder(Some(""));
            let hub = FakeHub::default().work_replies([reply]);

            let err = dry_run(
                &hub,
                dir.path(),
                true,
                Some(WORK),
                PaperFlags::default(),
                None,
                None,
            )
            .await
            .unwrap_err();

            assert_eq!(err.code(), code);
            assert_eq!(hub.calls(), [Call::Work(WORK)]);
        }
    }

    #[tokio::test]
    async fn a_paper_removed_from_hub_is_checked_as_a_new_paper() {
        let dir = folder(Some(&work_pointer()));
        let removed = crate::hub::Work {
            removed: true,
            ..work(None)
        };
        let hub = FakeHub::default()
            .work_replies([Ok(removed)])
            .check_replies([Ok(())]);

        dry_run(
            &hub,
            dir.path(),
            false,
            None,
            PaperFlags::default(),
            None,
            None,
        )
        .await
        .unwrap();

        assert_eq!(hub.calls(), [Call::Work(WORK), Call::Check(None)]);
    }

    /// Every state `[hub]` can point at: only GETs and the check reach Hub, and valency.toml
    /// keeps its bytes. FakeHub panics on any route without a scripted reply, and none of the
    /// writing routes has one.
    #[tokio::test]
    async fn it_writes_nothing_whatever_hub_holds() {
        let not_found = || fake::api_error(404, "not_found");
        let cases: Vec<(String, FakeHub, Exit)> = vec![
            (String::new(), FakeHub::default(), Exit::Ok),
            (
                work_pointer(),
                FakeHub::default().work_replies([Ok(work(None))]),
                Exit::Ok,
            ),
            (
                work_pointer(),
                FakeHub::default().work_replies([Err(not_found())]),
                Exit::Error,
            ),
            (
                submission_pointer(),
                FakeHub::default().submission_replies([Err(not_found())]),
                Exit::Error,
            ),
        ]
        .into_iter()
        .chain(
            [
                (AwaitingUpload, Exit::Ok),
                (Uploaded, Exit::Ok),
                (Processing, Exit::Ok),
                (ReadyToFinalize, Exit::Ok),
                (Finalized, Exit::Ok),
                (Failed, Exit::Ok),
                (Unknown, Exit::Error),
            ]
            .map(|(state, exit)| {
                let hub = FakeHub::default().submission_replies([Ok(status(state))]);
                (submission_pointer(), hub, exit)
            }),
        )
        .collect();

        for (pointer, hub, expected) in cases {
            let dir = folder(Some(&pointer));
            let toml = dir.path().join("valency.toml");
            let before = fs::read(&toml).unwrap();
            let hub = hub.check_replies([Ok(())]);

            let exit = dry_run(
                &hub,
                dir.path(),
                true,
                None,
                PaperFlags::default(),
                None,
                None,
            )
            .await
            .unwrap();

            assert_eq!(exit, expected, "{pointer} {:?}", hub.calls());
            let calls = hub.calls();
            assert!(
                calls
                    .iter()
                    .all(|c| matches!(c, Call::Check(_) | Call::Submission(_) | Call::Work(_))),
                "{calls:?}"
            );
            assert!(
                calls.iter().any(|c| matches!(c, Call::Check(_))),
                "{calls:?}"
            );
            assert_eq!(fs::read(&toml).unwrap(), before, "{pointer}");
            let entries: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
            assert_eq!(entries.len(), 2, "only main.tex and valency.toml");
        }
    }

    #[tokio::test]
    async fn an_unchanged_paper_plans_to_send_nothing() {
        let dir = folder(Some(&work_pointer()));
        let remote = Remote::Work(work(Some(sha(&dir))));
        let packed = archive::pack(dir.path()).unwrap();

        let plan = Plan::from_remote(&remote, &packed).unwrap();

        assert_eq!(plan.action(), "unchanged");
        assert!(!plan.asks());
    }

    #[test]
    fn each_state_maps_to_what_submit_would_do() {
        let dir = folder(Some(""));
        let packed = archive::pack(dir.path()).unwrap();
        let failed = crate::hub::SubmissionStatus {
            failure: Some(Failure {
                code: "parse_failed".into(),
                disposition: crate::hub::Disposition::FixAndResubmit,
            }),
            ..status(Failed)
        };
        let removed = crate::hub::Work {
            removed: true,
            ..work(None)
        };
        let cases = [
            (Remote::Nothing, "new_paper", false),
            (Remote::Work(work(None)), "new_version", true),
            (Remote::Work(removed), "new_paper_again", true),
            (
                Remote::Submission(status(AwaitingUpload)),
                "replace_stale_upload",
                true,
            ),
            (Remote::Submission(status(Uploaded)), "resume", true),
            (Remote::Submission(status(Processing)), "resume", true),
            (
                Remote::Submission(status(ReadyToFinalize)),
                "finish_in_review",
                true,
            ),
            (
                Remote::Submission(status(Finalized)),
                "already_finalized",
                false,
            ),
            (Remote::Submission(failed), "report_failure", false),
        ];
        for (remote, action, asks) in cases {
            let plan = Plan::from_remote(&remote, &packed).unwrap();
            assert_eq!((plan.action(), plan.asks()), (action, asks), "{remote:?}");
            assert!(plan.message().starts_with(['W', 'S', 'H', '"']), "{plan:?}");
        }
        assert_eq!(
            Plan::from_remote(&Remote::Work(work(None)), &packed)
                .unwrap()
                .message(),
            "Would ask, then send this folder as a new version of \"Ocean heat uptake since \
             2005\"."
        );
        assert!(
            Plan::from_remote(&Remote::Submission(status(Unknown)), &packed).is_err(),
            "submit would only stop"
        );
    }

    #[test]
    fn the_plan_is_one_json_field() {
        let plan = Plan::NewPaper.json();
        assert_eq!(
            plan,
            json!({
                "action": "new_paper",
                "asks": false,
                "message": "Would submit this folder as a new paper.",
            })
        );
    }

    #[tokio::test]
    async fn hubs_422_names_each_field_and_exits_1() {
        let dir = folder(Some(""));
        let refusal = json!({ "error": {
            "code": "answers_invalid",
            "message": "Some answers need fixing.",
            "errors": [
                { "path": "authors[1].email", "code": "missing",
                  "message": "Co-authors need an email." },
                { "path": "license", "code": "license_unknown",
                  "message": "Hub has no license CC-BY-9." },
            ],
        }});
        let hub = FakeHub::default().check_replies([Err(fake::api_error_body(422, refusal))]);

        let err = dry_run(
            &hub,
            dir.path(),
            false,
            None,
            PaperFlags::default(),
            None,
            None,
        )
        .await
        .unwrap_err();

        assert_eq!(Exit::from(&err), Exit::Error);
        assert_eq!(
            err.to_string(),
            "Some answers need fixing (answers_invalid).\n\
             \x20 authors[1].email: Co-authors need an email (missing).\n\
             \x20 license: Hub has no license CC-BY-9 (license_unknown)."
        );
    }

    #[tokio::test]
    async fn a_stale_pointer_still_gets_hubs_field_errors() {
        let dir = folder(Some(&format!("[hub]\nsubmission = \"{SUBMISSION}\"\n")));
        let refusal = json!({ "error": {
            "code": "answers_invalid",
            "message": "Some answers need fixing.",
            "errors": [{ "path": "license", "code": "license_unknown",
                         "message": "Hub has no license CC-BY-9." }],
        }});
        let hub = FakeHub::default()
            .submission_replies([Err(fake::api_error(404, "not_found"))])
            .check_replies([Err(fake::api_error_body(422, refusal))]);

        let err = dry_run(
            &hub,
            dir.path(),
            false,
            None,
            PaperFlags::default(),
            None,
            None,
        )
        .await
        .unwrap_err();

        assert_eq!(err.code(), "answers_invalid");
        assert_eq!(
            hub.calls(),
            [Call::Submission(SUBMISSION), Call::Check(None)]
        );
    }

    #[tokio::test]
    async fn a_missing_valency_toml_says_to_run_init_and_asks_hub_nothing() {
        let dir = folder(None);
        let hub = FakeHub::default();

        let err = dry_run(
            &hub,
            dir.path(),
            false,
            None,
            PaperFlags::default(),
            None,
            None,
        )
        .await
        .unwrap_err();

        assert_eq!(Exit::from(&err), Exit::Error);
        assert!(err.next().step.starts_with("Run valency init"), "{err}");
        assert!(hub.calls().is_empty());
    }

    #[tokio::test]
    async fn a_malformed_valency_toml_gives_line_and_column() {
        let dir = folder(None);
        fs::write(
            dir.path().join("valency.toml"),
            "schema_version = 1\nlicense = \"CC-BY-4.0\n",
        )
        .unwrap();
        let hub = FakeHub::default();

        let err = dry_run(
            &hub,
            dir.path(),
            false,
            None,
            PaperFlags::default(),
            None,
            None,
        )
        .await
        .unwrap_err();

        assert_eq!(Exit::from(&err), Exit::Error);
        let message = err.to_string();
        assert!(message.contains("valency.toml:2:"), "{message}");
        assert!(message.ends_with("(valency_toml_invalid)."), "{message}");
        assert!(hub.calls().is_empty());
    }

    #[test]
    fn sizes() {
        assert_eq!(decimal_size(0), "0 B");
        assert_eq!(decimal_size(999), "999 B");
        assert_eq!(decimal_size(1000), "1.0 KB");
        assert_eq!(decimal_size(1_234_567), "1.2 MB");
        assert_eq!(decimal_size(999_960), "1.0 MB");
    }

    #[tokio::test]
    async fn a_proposal_in_a_folder_over_hubs_limits_is_the_researchers_choice() {
        let dir = folder(Some(""));
        fs::write(
            dir.path().join("main.tex"),
            "\\documentclass{article}\\begin{document}",
        )
        .unwrap();
        fs::write(dir.path().join("main.pdf"), "%PDF").unwrap();
        fs::File::create(dir.path().join("data.bin"))
            .unwrap()
            .set_len(Limits::HUB.file_bytes + 1)
            .unwrap();
        let hub = FakeHub::default();

        let err = dry_run(
            &hub,
            dir.path(),
            true,
            None,
            PaperFlags::default(),
            None,
            None,
        )
        .await
        .unwrap_err();

        assert_eq!(err.code(), "paper_choice_needed");
        assert!(hub.calls().is_empty());
    }
}
