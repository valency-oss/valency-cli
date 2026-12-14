//! `valency status`: where this folder's paper stands on Hub. GETs only; writes nothing.

use std::path::Path;

use serde_json::{Value, json};

use super::{Gone, Outcome, Pointer, Remote, read, short};
use crate::cli::CliError;
use crate::exit::Exit;
use crate::hub::{
    Disposition, Failure, HubApi, SubmissionId, SubmissionState, SubmissionStatus, WorkId,
};
use crate::next;
use crate::output::{errln, outln};
use crate::paper::{self, Reading, Survey};
use crate::valency_toml::{self, FileError};

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    NotSubmitted(String),
    WaitingForUpload(Draft),
    Processing(Draft),
    InReview(Draft),
    WaitingForApproval(Draft),
    Failed(Draft, Option<Failure>),
    Unknown(Draft),
    OnHub {
        work: WorkId,
        title: String,
        manage_url: Option<String>,
    },
    Removed {
        work: WorkId,
        title: String,
    },
}

/// A submission on Hub, and the paper it is a version of when Hub or `[hub]` names one.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    submission: SubmissionId,
    review_url: String,
    work: Option<WorkId>,
}

impl Status {
    fn of_submission(s: SubmissionStatus, work: Option<WorkId>) -> Status {
        let draft = Draft {
            submission: s.id,
            review_url: s.review_url,
            work: s.work.or(work),
        };
        match s.state {
            SubmissionState::AwaitingUpload => Status::WaitingForUpload(draft),
            SubmissionState::Uploaded | SubmissionState::Processing => Status::Processing(draft),
            SubmissionState::ReadyToFinalize => Status::InReview(draft),
            SubmissionState::Finalized => Status::WaitingForApproval(draft),
            SubmissionState::Failed => Status::Failed(draft, s.failure),
            SubmissionState::Unknown => Status::Unknown(draft),
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Status::NotSubmitted(_) => "not_submitted",
            Status::WaitingForUpload(_) => "waiting_for_upload",
            Status::Processing(_) => "processing",
            Status::InReview(_) => "in_review",
            Status::WaitingForApproval(_) => "waiting_for_approval",
            Status::Failed(..) => "failed",
            Status::Unknown(_) => "unknown",
            Status::OnHub { .. } => "on_hub",
            Status::Removed { .. } => "removed",
        }
    }

    pub fn message(&self) -> String {
        let at = |d: &Draft| (short(d.submission.0), d.review_url.clone());
        match self {
            Status::NotSubmitted(message) => message.clone(),
            Status::WaitingForUpload(d) => {
                let (s, url) = at(d);
                format!(
                    "Submission {s} is waiting for the upload an earlier run started; \
                     valency submit picks it up. {url}"
                )
            }
            Status::Processing(d) => {
                let (s, url) = at(d);
                format!("Hub is reading submission {s}. {url}")
            }
            Status::InReview(d) => {
                let (s, url) = at(d);
                format!(
                    "Hub has read submission {s}, and it is waiting in review: valency submit \
                     finishes it with valency.toml's answers, or finish it on Hub. {url}"
                )
            }
            Status::WaitingForApproval(d) => {
                let (s, url) = at(d);
                format!(
                    "Submission {s} is finalized and waiting for the researcher's approval. \
                     Preview and publish it on Hub: {url}"
                )
            }
            Status::Failed(d, failure) => {
                let (s, url) = at(d);
                let code = failure.as_ref().map_or("unknown", |f| f.code.as_str());
                format!("Hub couldn't process submission {s} ({code}): {url}")
            }
            Status::Unknown(d) => {
                let (s, url) = at(d);
                format!(
                    "Hub reports a state for submission {s} this version of the CLI doesn't \
                     know. See it on Hub: {url}"
                )
            }
            Status::OnHub {
                work,
                title,
                manage_url,
            } => {
                let mut message = format!(
                    "\"{title}\" ({work}) is on Hub. Open the paper on Hub to check its publication status."
                );
                if let Some(url) = manage_url {
                    message.push_str(&format!("\n{url}"));
                }
                message
            }
            Status::Removed { work, title } => {
                format!("\"{title}\" ({work}) was removed from Hub.")
            }
        }
    }

    fn draft(&self) -> Option<&Draft> {
        match self {
            Status::WaitingForUpload(d)
            | Status::Processing(d)
            | Status::InReview(d)
            | Status::WaitingForApproval(d)
            | Status::Failed(d, _)
            | Status::Unknown(d) => Some(d),
            Status::NotSubmitted(_) | Status::OnHub { .. } | Status::Removed { .. } => None,
        }
    }

    pub fn json(&self) -> Value {
        let draft = self.draft();
        let (work, title, review_url) = match self {
            Status::OnHub {
                work,
                title,
                manage_url,
            } => (Some(*work), Some(title.as_str()), manage_url.as_deref()),
            Status::Removed { work, title } => (Some(*work), Some(title.as_str()), None),
            _ => (
                draft.and_then(|d| d.work),
                None,
                draft.map(|d| d.review_url.as_str()),
            ),
        };
        let mut out = json!({
            "status": self.code(),
            "message": self.message(),
            "submission_id": draft.map(|d| d.submission.to_string()),
            "review_url": review_url,
            "work_id": work.map(|w| w.to_string()),
            "title": title,
        });
        if let Status::Failed(_, failure) = self {
            out["failure"] = json!(failure.as_ref().map(|f| json!({
                "code": f.code,
                "disposition": match f.disposition {
                    Disposition::Retry => "retry",
                    Disposition::FixAndResubmit => "fix_and_resubmit",
                    Disposition::Rejected => "rejected",
                    Disposition::Unknown => "unknown",
                },
            })));
            self.next_step()
                .expect("a failure has a next step")
                .add_to(out.as_object_mut().expect("an object"));
        }
        out
    }

    fn next_step(&self) -> Option<next::Next> {
        match self {
            Status::Failed(_, failure) => Some(next::for_failure_seen_by_status(failure.as_ref())),
            _ => None,
        }
    }
}

/// Where to look: the paper `--work` names, or else `[hub]`, read alone so that an answer
/// being edited elsewhere in valency.toml doesn't stop the read.
fn pointer(root: &Path, work: Option<WorkId>) -> Result<Pointer, CliError> {
    if let Some(work) = work {
        return Ok(Pointer {
            submission: None,
            work: Some(work),
        });
    }
    match valency_toml::read_hub(&root.join("valency.toml")) {
        Ok(hub) => Ok(Pointer::from_toml(hub.as_ref())),
        Err(err) => match CliError::from(err) {
            CliError::ValencyTomlMissing => Ok(Pointer::default()),
            err => Err(err),
        },
    }
}

/// Before an upload, the next command depends entirely on the files in this folder.
fn before_upload(root: &Path, dir: Option<&Path>) -> Result<Status, CliError> {
    let path = root.join("valency.toml");
    let (pdf, tex, prepared) = match valency_toml::read(&path) {
        Ok(answers) => (answers.pdf, answers.tex, true),
        Err(FileError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            (None, None, false)
        }
        // An author draft or partially filled answers may already name the paper.
        Err(FileError::Parse { .. }) => {
            let (pdf, tex) = valency_toml::read_paper(&path)?;
            (pdf, tex, false)
        }
        Err(err) => return Err(err.into()),
    };
    let dir_arg = crate::commands::dir_arg(dir);
    let init = |message: &str| Status::NotSubmitted(format!("{message}\n  valency init{dir_arg}"));
    let listing = paper::list_uncapped(root)?;
    let reading = match paper::saved_choice(root, &listing, pdf.as_deref(), tex.as_deref()) {
        Ok(Some(choice)) => choice.reading(),
        Ok(None) => {
            let survey = Survey::of(root, &listing)?;
            // submit won't send a folder with the PDF built from its main file unchosen.
            if survey.ambiguous() || paper::matching(root, &listing, &survey).is_some() {
                return Ok(init(
                    "Multiple possible manuscripts in this folder.\n\nChoose the paper to submit:",
                ));
            }
            survey.reading()
        }
        Err(err) => {
            return Ok(init(&format!(
                "{err}\n\nCheck the saved manuscript choice:"
            )));
        }
    };
    let name = match reading {
        Reading::Pdf(name) | Reading::Latex(name) => name,
        Reading::NoRoot => {
            return Ok(init(
                "Couldn't identify a LaTeX main file.\n\nCheck the source files, then run:",
            ));
        }
        Reading::Undetermined => {
            return Ok(init(
                "Couldn't identify a manuscript.\n\nAdd a PDF or LaTeX main file, then run:",
            ));
        }
    };
    let manuscript = format!("Manuscript   {name}");
    if prepared {
        Ok(Status::NotSubmitted(format!(
            "{manuscript}\nAnswers      Saved in valency.toml\n\nCheck which files will be uploaded:\n  valency submit --dry-run{dir_arg}"
        )))
    } else {
        Ok(init(&format!("{manuscript}\n\nSet up this submission:")))
    }
}

/// Asks Hub where `pointer` stands, with GETs only. `Err(gone)` is a `[hub]` pointer Hub doesn't
/// have; an explicit `--work` that Hub doesn't have is Hub's own error.
async fn resolve(
    hub: &impl HubApi,
    pointer: Pointer,
    explicit: Option<WorkId>,
) -> Result<Result<Status, Gone>, CliError> {
    Ok(Ok(match read(hub, pointer, explicit).await? {
        Remote::Nothing => unreachable!("status handles an empty pointer offline"),
        Remote::Submission(s) => Status::of_submission(s, pointer.work),
        Remote::Work(w) if w.removed => Status::Removed {
            work: w.id,
            title: w.title,
        },
        Remote::Work(w) => match w.open_submission {
            Some(open) => Status::of_submission(hub.submission(open).await?, Some(w.id)),
            None => Status::OnHub {
                work: w.id,
                title: w.title,
                // The work lookup already succeeded. Keep its status if the browser origin
                // is temporarily unavailable. Hub's author management route takes the work ID.
                manage_url: hub
                    .whoami()
                    .await
                    .ok()
                    .and_then(|me| crate::hub::browser_origin(&me.hub_origin))
                    .map(|origin| format!("{origin}/works/{}/manage", w.id)),
            },
        },
        Remote::Gone(gone) => return Ok(Err(gone)),
    }))
}

/// Prints where the paper stands. Hub is only built, and the token only needed, when there is
/// something to read. Any state Hub reports exits 0.
pub async fn status<H: HubApi>(
    hub: impl FnOnce() -> Result<H, CliError>,
    root: &Path,
    json: bool,
    work: Option<WorkId>,
    dir: Option<&Path>,
) -> Result<Exit, CliError> {
    let pointer = pointer(root, work)?;
    let status = if pointer == Pointer::default() {
        before_upload(root, dir)?
    } else {
        match resolve(&hub()?, pointer, work).await? {
            Ok(status) => status,
            Err(gone) => return Ok(report_gone(gone, json)),
        }
    };
    errln!("{}", status.message());
    if let Some(next) = status.next_step() {
        errln!("{}", next.step);
    }
    if json {
        outln!("{}", status.json());
    }
    Ok(Exit::Ok)
}

fn report_gone(gone: Gone, json: bool) -> Exit {
    let outcome = Outcome::Gone(gone);
    for line in outcome.lines() {
        errln!("{line}");
    }
    if json {
        outln!("{}", outcome.json());
    }
    Exit::from(&outcome)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::hub::fake::status as hub_status;
    use crate::hub::fake::{self, Call, FakeHub, SUBMISSION, WORK, work};
    use crate::hub::{SubmissionState::*, Work};

    const EXAMPLE: &str = include_str!("../../../tests/fixtures/answers/example.toml");

    fn folder(hub: &str) -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        let answers = &EXAMPLE[..EXAMPLE.find("[hub]").unwrap()];
        fs::write(dir.path().join("valency.toml"), format!("{answers}{hub}")).unwrap();
        dir
    }

    fn submission_pointer() -> Pointer {
        Pointer {
            submission: Some(SUBMISSION),
            work: Some(WORK),
        }
    }

    fn work_pointer() -> Pointer {
        Pointer {
            submission: None,
            work: Some(WORK),
        }
    }

    fn failed() -> SubmissionStatus {
        SubmissionStatus {
            failure: Some(Failure {
                code: "latex_no_root".into(),
                disposition: Disposition::FixAndResubmit,
            }),
            ..hub_status(Failed)
        }
    }

    /// Each state, its code and the exact GETs that found it. FakeHub panics on a route with no
    /// scripted reply, and no writing route has one.
    #[tokio::test]
    async fn each_state_reads_with_gets_only() {
        let open = Work {
            open_submission: Some(SUBMISSION),
            ..work(None)
        };
        let removed = Work {
            removed: true,
            ..work(None)
        };
        let by_state = [
            (AwaitingUpload, "waiting_for_upload"),
            (Uploaded, "processing"),
            (Processing, "processing"),
            (ReadyToFinalize, "in_review"),
            (Finalized, "waiting_for_approval"),
            (Unknown, "unknown"),
        ]
        .map(|(state, code)| {
            let hub = FakeHub::default().submission_replies([Ok(hub_status(state))]);
            (
                submission_pointer(),
                hub,
                code,
                vec![Call::Submission(SUBMISSION)],
            )
        });
        let cases: Vec<(Pointer, FakeHub, &str, Vec<Call>)> = vec![
            (
                submission_pointer(),
                FakeHub::default().submission_replies([Ok(failed())]),
                "failed",
                vec![Call::Submission(SUBMISSION)],
            ),
            (
                work_pointer(),
                FakeHub::default()
                    .work_replies([Ok(work(None))])
                    .whoami_replies([Ok(fake::whoami(true))]),
                "on_hub",
                vec![Call::Work(WORK), Call::WhoAmI],
            ),
            (
                work_pointer(),
                FakeHub::default().work_replies([Ok(removed)]),
                "removed",
                vec![Call::Work(WORK)],
            ),
            (
                work_pointer(),
                FakeHub::default()
                    .work_replies([Ok(open)])
                    .submission_replies([Ok(hub_status(Processing))]),
                "processing",
                vec![Call::Work(WORK), Call::Submission(SUBMISSION)],
            ),
        ]
        .into_iter()
        .chain(by_state)
        .collect();

        for (pointer, hub, code, calls) in cases {
            let status = resolve(&hub, pointer, None).await.unwrap().unwrap();

            assert_eq!(status.code(), code);
            assert_eq!(hub.calls(), calls, "{code}");
        }
    }

    #[tokio::test]
    async fn status_writes_nothing_and_needs_no_token_without_a_hub_table() {
        let dir = folder("");
        let before = fs::read(dir.path().join("valency.toml")).unwrap();

        let exit = status(
            || -> Result<FakeHub, CliError> { Err(CliError::TokenMissing) },
            dir.path(),
            true,
            None,
            None,
        )
        .await
        .unwrap();

        assert_eq!(exit, Exit::Ok);
        assert_eq!(fs::read(dir.path().join("valency.toml")).unwrap(), before);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        let empty = tempfile::tempdir().unwrap();
        let exit = status(
            || -> Result<FakeHub, CliError> { Err(CliError::TokenMissing) },
            empty.path(),
            false,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(exit, Exit::Ok);
        assert_eq!(fs::read_dir(empty.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn status_reads_hub_and_leaves_valency_toml_as_it_was() {
        let dir = folder(&format!("[hub]\nwork = \"{WORK}\"\n"));
        let before = fs::read(dir.path().join("valency.toml")).unwrap();

        let exit = status(
            || {
                Ok(FakeHub::default()
                    .work_replies([Ok(work(None))])
                    .whoami_replies([Err(fake::api_error(503, "unavailable"))]))
            },
            dir.path(),
            true,
            None,
            None,
        )
        .await
        .unwrap();

        assert_eq!(exit, Exit::Ok);
        assert_eq!(fs::read(dir.path().join("valency.toml")).unwrap(), before);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn the_pointer_is_read_alone_and_work_flag_replaces_it() {
        let dir = folder(&format!("[hub]\nwork = \"{WORK}\"\n"));
        let toml = dir.path().join("valency.toml");
        let text = fs::read_to_string(&toml).unwrap();
        fs::write(&toml, text.replace("attested = true", "attested = false")).unwrap();
        assert_eq!(pointer(dir.path(), None).unwrap(), work_pointer());

        let other = WorkId(uuid::Uuid::from_u128(9));
        assert_eq!(
            pointer(dir.path(), Some(other)).unwrap(),
            Pointer {
                submission: None,
                work: Some(other)
            }
        );
    }

    #[tokio::test]
    async fn a_pointer_hub_doesnt_have_is_gone_and_an_explicit_one_is_hubs_error() {
        let hub = FakeHub::default().work_replies([Err(fake::api_error(404, "not_found"))]);
        assert_eq!(
            resolve(&hub, work_pointer(), None).await.unwrap(),
            Err(Gone::Work(WORK))
        );
        let err = resolve(&hub, work_pointer(), Some(WORK)).await.unwrap_err();
        assert_eq!(err.code(), "not_found");
    }

    #[test]
    fn the_json_has_a_stable_shape_and_a_failure_points_to_submit() {
        let draft = Status::of_submission(hub_status(Finalized), None);
        let json = draft.json();
        assert_eq!(json["status"], "waiting_for_approval");
        assert_eq!(json["work_id"], WORK.to_string());
        assert_eq!(json["review_url"], hub_status(Finalized).review_url);
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        let nothing = Status::NotSubmitted("Set up this submission".into()).json();
        assert_eq!(keys(&json), keys(&nothing));
        assert!(nothing["submission_id"].is_null() && nothing["work_id"].is_null());

        let failed = Status::of_submission(failed(), None).json();
        assert_eq!(failed["failure"]["code"], "latex_no_root");
        assert_eq!(
            (&failed["who"], &failed["retry"]),
            (&json!("agent"), &json!(false))
        );
        let next = failed["next"].as_str().unwrap();
        assert!(
            next.contains("valency submit") && !next.contains("same command"),
            "{next}"
        );
    }

    #[test]
    fn a_built_pdf_beside_its_main_file_needs_a_choice_before_upload() {
        let dir = folder("");
        fs::write(
            dir.path().join("main.tex"),
            "\\documentclass{article}\\begin{document}",
        )
        .unwrap();
        fs::create_dir(dir.path().join("build")).unwrap();
        fs::write(dir.path().join("build/main.pdf"), "%PDF").unwrap();
        fs::write(dir.path().join(".gitignore"), "build/\n").unwrap();

        let status = before_upload(dir.path(), None).unwrap();

        assert!(
            matches!(&status, Status::NotSubmitted(m) if m.contains("Multiple possible manuscripts")),
            "{status:?}"
        );
    }
}
