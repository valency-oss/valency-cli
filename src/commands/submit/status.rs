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
use crate::valency_toml;

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    NotSubmitted,
    WaitingForUpload(Draft),
    Processing(Draft),
    InReview(Draft),
    WaitingForApproval(Draft),
    Failed(Draft, Option<Failure>),
    Unknown(Draft),
    OnHub { work: WorkId, title: String },
    Removed { work: WorkId, title: String },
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
            Status::NotSubmitted => "not_submitted",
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
            Status::NotSubmitted => "Not submitted yet: valency.toml has no [hub] table.".into(),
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
            Status::OnHub { work, title } => format!(
                "\"{title}\" ({work}) is on Hub, with no new version in progress. Hub's CLI API \
                 doesn't say whether its latest version is published; see it on Hub."
            ),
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
            Status::NotSubmitted | Status::OnHub { .. } | Status::Removed { .. } => None,
        }
    }

    pub fn json(&self) -> Value {
        let draft = self.draft();
        let (work, title) = match self {
            Status::OnHub { work, title } | Status::Removed { work, title } => {
                (Some(*work), Some(title.as_str()))
            }
            _ => (draft.and_then(|d| d.work), None),
        };
        let mut out = json!({
            "status": self.code(),
            "message": self.message(),
            "submission_id": draft.map(|d| d.submission.to_string()),
            "review_url": draft.map(|d| d.review_url.as_str()),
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
            Status::Failed(_, failure) => Some(next::for_failure(
                failure
                    .as_ref()
                    .map_or(Disposition::Unknown, |f| f.disposition),
            )),
            _ => None,
        }
    }
}

/// Reads `[hub]`, or the paper `--work` names, and asks Hub where it stands. A pointer Hub
/// doesn't have is an error, as it is for `submit`; any state Hub reports exits 0.
pub async fn status(
    hub: &impl HubApi,
    root: &Path,
    json: bool,
    work: Option<WorkId>,
) -> Result<Exit, CliError> {
    let hub_table = match valency_toml::read(&root.join("valency.toml")) {
        Ok(answers) => answers.hub,
        Err(err) => match CliError::from(err) {
            CliError::ValencyTomlMissing => None,
            err => return Err(err),
        },
    };
    let pointer = Pointer::from_toml(hub_table.as_ref()).with_work(work)?;
    let status = match read(hub, pointer, work).await? {
        Remote::Nothing => Status::NotSubmitted,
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
            },
        },
        Remote::Gone(gone) => return Ok(report_gone(gone, json)),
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

    fn submission_pointer() -> String {
        format!("[hub]\nsubmission = \"{SUBMISSION}\"\nwork = \"{WORK}\"\n")
    }

    fn work_pointer() -> String {
        format!("[hub]\nwork = \"{WORK}\"\n")
    }

    /// Every state reads with GETs only, exits 0 and leaves valency.toml as it was. FakeHub panics
    /// on a route with no scripted reply, and no writing route has one.
    #[tokio::test]
    async fn each_state_is_read_with_gets_only_and_writes_nothing() {
        let open = Work {
            open_submission: Some(SUBMISSION),
            ..work(None)
        };
        let removed = Work {
            removed: true,
            ..work(None)
        };
        let failed = SubmissionStatus {
            failure: Some(Failure {
                code: "latex_no_root".into(),
                disposition: Disposition::FixAndResubmit,
            }),
            ..hub_status(Failed)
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
            (submission_pointer(), hub, code)
        });
        let cases: Vec<(String, FakeHub, &str)> = vec![
            (String::new(), FakeHub::default(), "not_submitted"),
            (
                submission_pointer(),
                FakeHub::default().submission_replies([Ok(failed)]),
                "failed",
            ),
            (
                work_pointer(),
                FakeHub::default().work_replies([Ok(work(None))]),
                "on_hub",
            ),
            (
                work_pointer(),
                FakeHub::default().work_replies([Ok(removed)]),
                "removed",
            ),
            (
                work_pointer(),
                FakeHub::default()
                    .work_replies([Ok(open)])
                    .submission_replies([Ok(hub_status(Processing))]),
                "processing",
            ),
        ]
        .into_iter()
        .chain(by_state)
        .collect();

        for (pointer, hub, code) in cases {
            let dir = folder(&pointer);
            let toml = dir.path().join("valency.toml");
            let before = fs::read(&toml).unwrap();

            let exit = status(&hub, dir.path(), true, None).await.unwrap();

            assert_eq!(exit, Exit::Ok, "{code}");
            let calls = hub.calls();
            assert!(
                calls
                    .iter()
                    .all(|c| matches!(c, Call::Submission(_) | Call::Work(_))),
                "{code}: {calls:?}"
            );
            assert_eq!(fs::read(&toml).unwrap(), before, "{code}");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "{code}");
        }
    }

    #[test]
    fn the_json_has_a_stable_shape() {
        let draft = Status::of_submission(hub_status(Finalized), None);
        let json = draft.json();
        assert_eq!(json["status"], "waiting_for_approval");
        assert_eq!(json["work_id"], WORK.to_string());
        assert_eq!(json["review_url"], hub_status(Finalized).review_url);
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        let nothing = Status::NotSubmitted.json();
        assert_eq!(keys(&json), keys(&nothing));
        assert!(nothing["submission_id"].is_null() && nothing["work_id"].is_null());

        let failed = Status::of_submission(
            SubmissionStatus {
                failure: Some(Failure {
                    code: "latex_no_root".into(),
                    disposition: Disposition::FixAndResubmit,
                }),
                ..hub_status(Failed)
            },
            None,
        )
        .json();
        assert_eq!(failed["failure"]["code"], "latex_no_root");
        assert_eq!(failed["who"], "agent");
        assert!(
            failed["next"]
                .as_str()
                .unwrap()
                .starts_with("Fix the paper")
        );
    }

    #[tokio::test]
    async fn work_flag_reads_that_paper_without_a_hub_table() {
        let dir = tempfile::tempdir().unwrap();
        let hub = FakeHub::default().work_replies([Ok(work(None))]);

        let exit = status(&hub, dir.path(), true, Some(WORK)).await.unwrap();

        assert_eq!(exit, Exit::Ok);
        assert_eq!(hub.calls(), [Call::Work(WORK)]);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn a_pointer_hub_doesnt_have_exits_1_and_an_explicit_one_is_hubs_error() {
        let dir = folder(&work_pointer());
        let hub = FakeHub::default().work_replies([Err(fake::api_error(404, "not_found"))]);
        assert_eq!(
            status(&hub, dir.path(), true, None).await.unwrap(),
            Exit::Error
        );

        let empty = tempfile::tempdir().unwrap();
        let err = status(&hub, empty.path(), true, Some(WORK))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "not_found");
    }

    #[tokio::test]
    async fn work_flag_against_another_hub_table_is_a_usage_error() {
        let dir = folder(&work_pointer());
        let hub = FakeHub::default();

        let err = status(
            &hub,
            dir.path(),
            false,
            Some(WorkId(uuid::Uuid::from_u128(9))),
        )
        .await
        .unwrap_err();

        assert_eq!(err.code(), "work_mismatch");
        assert!(hub.calls().is_empty());
    }
}
