use std::fs;
use std::path::Path;

use serde_json::json;
use tempfile::TempDir;

use super::*;
use crate::archive;
use crate::hub::fake::{self, Call, FakeHub, SUBMISSION, WORK, created, metadata, status, work};
use crate::hub::{Disposition, Etag, UploadError};
use crate::ui::fake::{Reply, Script};

use SubmissionState::*;

const OTHER: SubmissionId = SubmissionId(Uuid::from_u128(0x5a11));

/// Copies `from` with every file stamped now. macOS copies keep the source's
/// modified time, and the Nix sandbox sets that to 1970, which would make the
/// fixture's `.tex` older than any PDF a test writes.
fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
            fs::File::options()
                .write(true)
                .open(&target)
                .unwrap()
                .set_modified(std::time::SystemTime::now())
                .unwrap();
        }
    }
}

fn folder(hub: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    copy_dir(Path::new("tests/fixtures/paper"), dir.path());
    let example = include_str!("../../../tests/fixtures/answers/example.toml");
    let answers = &example[..example.find("[hub]").unwrap()];
    fs::write(dir.path().join("valency.toml"), format!("{answers}{hub}")).unwrap();
    dir
}

fn submission_pointer() -> String {
    format!("[hub]\nsubmission = \"{SUBMISSION}\"\n")
}

fn work_pointer() -> String {
    format!("[hub]\nwork = \"{WORK}\"\n")
}

fn pointer(dir: &TempDir) -> HubPointer {
    valency_toml::read(&dir.path().join("valency.toml"))
        .unwrap()
        .hub
        .unwrap_or_default()
}

fn sha(dir: &TempDir) -> Sha256 {
    archive::pack(dir.path()).unwrap().sha256
}

async fn run(hub: &FakeHub, dir: &TempDir, ui: &Script) -> Result<Outcome, CliError> {
    submit(
        hub,
        dir.path(),
        ui,
        std::future::pending(),
        None,
        SubmitOptions::default(),
    )
    .await
}

fn creates(hub: FakeHub) -> FakeHub {
    hub.check_replies([Ok(())])
        .create_replies([Ok(created())])
        .upload_replies([Ok(())])
}

fn finishes(hub: FakeHub) -> FakeHub {
    hub.metadata_replies([Ok(metadata("Parsed title"))])
        .save_metadata_replies([Ok(())])
        .finalize_replies([Ok(status(Finalized))])
}

fn states(
    states: impl IntoIterator<Item = SubmissionState>,
) -> Vec<Result<SubmissionStatus, HubError>> {
    states.into_iter().map(|s| Ok(status(s))).collect()
}

fn finalized(by: FinalizedBy) -> Outcome {
    Outcome::Finalized {
        submission: SUBMISSION,
        work: Some(WORK),
        review_url: status(Finalized).review_url,
        document: None,
        by,
        review: ReviewSent::NotSent,
    }
}

fn calls_named(hub: &FakeHub, keep: impl Fn(&Call) -> bool) -> Vec<Call> {
    hub.calls().into_iter().filter(|c| keep(c)).collect()
}

fn duplicate(
    relationship: &str,
    submission: Option<(SubmissionId, &str)>,
    work: Option<WorkId>,
) -> HubError {
    fake::api_error_body(
        409,
        json!({ "error": {
            "code": "duplicate_file",
            "message": "Hub already has this file.",
            "match": {
                "relationship": relationship,
                "submission": submission.map(|(id, state)| json!({ "id": id.0, "status": state })),
                "work": work.map(|id| json!({ "id": id.0, "title": "Ocean heat uptake since 2005", "state": "UNPUBLISHED" })),
            },
        }}),
    )
}

mod table {
    use super::*;

    fn submission(state: SubmissionState) -> Remote {
        Remote::Submission(status(state))
    }

    #[test]
    fn one_case_per_row_of_the_state_table() {
        let ours = Sha256::from_hex(&"a".repeat(64)).unwrap();
        let theirs = Sha256::from_hex(&"b".repeat(64)).unwrap();
        let url = status(Processing).review_url;
        let removed = Work {
            removed: true,
            ..work(Some(ours))
        };
        let rows: Vec<(&str, Remote, bool, Step)> = vec![
            (
                "no [hub]",
                Remote::Nothing,
                false,
                Step::Create { target: None },
            ),
            (
                "uploading, this run",
                submission(AwaitingUpload),
                true,
                Step::Wait(SUBMISSION),
            ),
            (
                "uploading, left by a stopped run",
                submission(AwaitingUpload),
                false,
                Step::Discard(SUBMISSION),
            ),
            (
                "uploaded",
                submission(Uploaded),
                false,
                Step::Wait(SUBMISSION),
            ),
            (
                "uploaded, this run",
                submission(Uploaded),
                true,
                Step::Wait(SUBMISSION),
            ),
            (
                "processing",
                submission(Processing),
                false,
                Step::Wait(SUBMISSION),
            ),
            (
                "in review, this run",
                submission(ReadyToFinalize),
                true,
                Step::Finish(SUBMISSION),
            ),
            (
                "in review, not this run",
                submission(ReadyToFinalize),
                false,
                Step::ConfirmThenFinish(SUBMISSION),
            ),
            (
                "finalized",
                submission(Finalized),
                false,
                Step::Done(finalized(FinalizedBy::Earlier)),
            ),
            (
                "failed",
                submission(Failed),
                true,
                Step::Done(Outcome::Failed {
                    failure: None,
                    review_url: url.clone(),
                    during_review: false,
                }),
            ),
            (
                "a state newer than this CLI",
                submission(Unknown),
                true,
                Step::Done(Outcome::UnknownState { review_url: url }),
            ),
            (
                "work removed",
                Remote::Work(removed),
                false,
                Step::ConfirmNewPaper {
                    title: "Ocean heat uptake since 2005".into(),
                },
            ),
            (
                "work holds this archive",
                Remote::Work(work(Some(ours))),
                false,
                Step::Done(Outcome::Unchanged {
                    work: WORK,
                    title: "Ocean heat uptake since 2005".into(),
                    linked: false,
                }),
            ),
            (
                "work holds another archive",
                Remote::Work(work(Some(theirs))),
                false,
                Step::ConfirmNewVersion {
                    target: WORK,
                    title: "Ocean heat uptake since 2005".into(),
                },
            ),
            (
                "work's latest version removed",
                Remote::Work(work(None)),
                false,
                Step::ConfirmNewVersion {
                    target: WORK,
                    title: "Ocean heat uptake since 2005".into(),
                },
            ),
            (
                "submission gone",
                Remote::Gone(Gone::Submission(SUBMISSION)),
                false,
                Step::Done(Outcome::Gone(Gone::Submission(SUBMISSION))),
            ),
            (
                "work gone",
                Remote::Gone(Gone::Work(WORK)),
                false,
                Step::Done(Outcome::Gone(Gone::Work(WORK))),
            ),
        ];
        for (row, remote, this_run, expected) in rows {
            assert_eq!(next_step(&remote, &ours, this_run), expected, "{row}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_ready_folder_runs_from_create_to_finalized() {
    let dir = folder("");
    let hub = finishes(creates(FakeHub::default())).submission_replies(states([
        AwaitingUpload,
        AwaitingUpload,
        Uploaded,
        Processing,
        ReadyToFinalize,
        Finalized,
    ]));
    let ui = Script::default();

    let outcome = run(&hub, &dir, &ui).await.unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
    let url = status(Finalized).review_url;
    let size = decimal_size(archive::pack(dir.path()).unwrap().bytes.len() as u64);
    assert_eq!(
        *ui.lines.borrow(),
        [
            format!("Created submission 00000000 — {url}"),
            format!("Uploading {size}"),
            PARSING.to_owned(),
            "Saved your answers".to_owned(),
            NO_REVIEW_CHOICE.to_owned(),
        ]
    );
    assert!(ui.asked.borrow().is_empty());
    let calls = hub.calls();
    assert_eq!(calls[0], Call::Check(None));
    assert_eq!(
        calls[1],
        Call::Create {
            sha256: sha(&dir).to_string(),
            target: None
        }
    );
    assert_eq!(calls[2], Call::Submission(SUBMISSION));
    assert!(matches!(calls[3], Call::Upload { .. }), "{calls:?}");
    // Finalize's own answer settles the run, with no read after it.
    assert_eq!(
        &calls[calls.len() - 4..],
        [
            Call::Submission(SUBMISSION),
            Call::Metadata(SUBMISSION),
            calls[calls.len() - 2].clone(),
            Call::Finalize(SUBMISSION),
        ]
    );
    let Call::SaveMetadata { metadata, etag, .. } = &calls[calls.len() - 2] else {
        panic!("{calls:?}");
    };
    assert_eq!(etag, &Etag("\"e1\"".into()));
    assert_eq!(metadata["title"], "Parsed title");
    assert_eq!(metadata["authors"][0]["given_names"], "Ada");
    assert_eq!(
        pointer(&dir),
        HubPointer {
            submission: None,
            work: Some(WORK.0)
        }
    );
    assert_eq!(Exit::from(&outcome), Exit::Ok);
}

#[tokio::test(start_paused = true)]
async fn the_wait_polls_every_2_s_backing_off_to_5_s() {
    let dir = folder(&submission_pointer());
    let hub = FakeHub::default().submission_replies(states([Processing]));
    let start = Instant::now();
    let interrupt = tokio::time::sleep(Duration::from_secs(30));

    submit(
        &hub,
        dir.path(),
        &Script::default(),
        interrupt,
        None,
        SubmitOptions::default(),
    )
    .await
    .unwrap();

    let reads_at_seconds = [0, 2, 5, 9, 14, 19, 24, 29];
    assert_eq!(hub.calls().len(), reads_at_seconds.len());
    assert_eq!(start.elapsed(), Duration::from_secs(30));
}

#[tokio::test(start_paused = true)]
async fn ctrl_c_during_the_parse_stops_with_the_link_and_keeps_the_pointer() {
    let dir = folder("");
    let hub = creates(FakeHub::default()).submission_replies(states([AwaitingUpload, Processing]));
    let ui = Script::default();
    let ctrl_c = tokio::time::sleep(Duration::from_secs(10));

    let outcome = submit(
        &hub,
        dir.path(),
        &ui,
        ctrl_c,
        None,
        SubmitOptions::default(),
    )
    .await
    .unwrap();

    let url = status(Processing).review_url;
    assert_eq!(
        outcome,
        Outcome::Stopped {
            review_url: Some(url.clone()),
            why: Stop::Interrupted
        }
    );
    assert_eq!(Exit::from(&outcome), Exit::Incomplete);
    assert_eq!(pointer(&dir).submission, Some(SUBMISSION.0));
    assert_eq!(
        outcome.lines(),
        [
            "Stopped before it finished.".to_owned(),
            format!("The submission: {url}"),
            "Run the same command again; it continues where this run stopped.".to_owned(),
        ]
    );
    assert_eq!(
        outcome.json(),
        json!({ "status": "incomplete", "review_url": url, "reason": "interrupted",
                "next": "Run the same command again; it continues where this run stopped.", "retry": true, "who": "agent" })
    );
}

#[tokio::test(start_paused = true)]
async fn the_wait_limit_stops_the_run() {
    let dir = folder(&submission_pointer());
    let hub = FakeHub::default().submission_replies(states([Uploaded]));
    let deadline = Instant::now() + Duration::from_secs(1);

    let outcome = submit(
        &hub,
        dir.path(),
        &Script::default(),
        std::future::pending(),
        Some(deadline),
        SubmitOptions::default(),
    )
    .await
    .unwrap();

    assert_eq!(
        outcome,
        Outcome::Stopped {
            review_url: Some(status(Uploaded).review_url),
            why: Stop::WaitExpired
        }
    );
    assert_eq!(outcome.json()["reason"], "wait_expired");
    assert_eq!(Instant::now(), deadline);
}

#[tokio::test(start_paused = true)]
async fn the_wait_limit_never_cuts_an_upload_or_a_question_short() {
    let dir = folder("");
    let hub = creates(FakeHub::default()).submission_replies(states([
        AwaitingUpload,
        AwaitingUpload,
        AwaitingUpload,
        Uploaded,
    ]));
    let start = Instant::now();

    let outcome = submit(
        &hub,
        dir.path(),
        &Script::default(),
        std::future::pending(),
        Some(start),
        SubmitOptions::default(),
    )
    .await
    .unwrap();

    assert!(
        matches!(
            outcome,
            Outcome::Stopped {
                why: Stop::WaitExpired,
                ..
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(
        calls_named(&hub, |c| matches!(c, Call::Upload { .. })).len(),
        1
    );
    // Hub reported the upload at 5 s, so the grace ended there.
    assert_eq!(start.elapsed(), Duration::from_secs(5));
    assert_eq!(pointer(&dir).submission, Some(SUBMISSION.0));

    let dir = folder(&submission_pointer());
    let hub = finishes(FakeHub::default()).submission_replies(states([ReadyToFinalize, Finalized]));
    let outcome = submit(
        &hub,
        dir.path(),
        &Script::answering([true]),
        std::future::pending(),
        Some(Instant::now()),
        SubmitOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
}

#[tokio::test]
async fn a_duplicate_of_another_work_leaves_the_pointer_to_this_one() {
    let other = WorkId(Uuid::from_u128(0xbeef));
    let dir = folder(&work_pointer());
    let hub = FakeHub::default()
        .work_replies([Ok(work(None))])
        .check_replies([Ok(())])
        .create_replies([Err(duplicate("own_work", None, Some(other)))]);

    let err = run(&hub, &dir, &Script::answering([true]))
        .await
        .unwrap_err();

    assert_eq!(err.code(), "duplicate_file");
    assert_eq!(
        pointer(&dir),
        HubPointer {
            submission: None,
            work: Some(WORK.0)
        }
    );
}

#[tokio::test(start_paused = true)]
/// Hub's wizard takes answers while the files are still parsing, so a resumed run asks whether it
/// watched the parse or not: Hub doesn't say whether anyone used the wizard.
async fn a_resumed_run_asks_before_finishing() {
    for resumed_at in [vec![Uploaded], vec![Processing], vec![]] {
        let state = resumed_at.first().copied().unwrap_or(ReadyToFinalize);
        let dir = folder(&submission_pointer());
        let replies = resumed_at.into_iter().chain([ReadyToFinalize, Finalized]);
        let hub = finishes(FakeHub::default()).submission_replies(states(replies));
        let ui = Script::answering([true]);

        let outcome = run(&hub, &dir, &ui).await.unwrap();

        assert_eq!(outcome, finalized(FinalizedBy::ThisRun), "{state:?}");
        let continuing = format!(
            "Continuing submission 00000000 — {}",
            status(state).review_url
        );
        assert_eq!(ui.lines.borrow()[0], continuing, "{state:?}");
        assert_eq!(
            ui.lines
                .borrow()
                .iter()
                .filter(|l| **l == continuing)
                .count(),
            1,
            "{state:?}"
        );
        let question = "Submission 00000000 is waiting in review on Hub. Finish it with the \
                        answers in valency.toml? Edits made in the Hub wizard will be replaced.";
        assert_eq!(*ui.asked.borrow(), [question], "{state:?}");
        assert!(calls_named(&hub, |c| matches!(c, Call::Create { .. })).is_empty());
    }
}

#[tokio::test]
async fn declining_to_finish_leaves_hub_as_it_is() {
    let dir = folder(&submission_pointer());
    let hub = FakeHub::default().submission_replies(states([ReadyToFinalize]));
    let ui = Script::answering([false]);

    let outcome = run(&hub, &dir, &ui).await.unwrap();

    assert_eq!(
        outcome,
        Outcome::Declined {
            review_url: Some(status(ReadyToFinalize).review_url)
        }
    );
    assert_eq!(Exit::from(&outcome), Exit::Error);
    assert_eq!(outcome.json()["error"]["code"], "declined");
    assert_eq!(hub.calls(), [Call::Submission(SUBMISSION)]);
    assert_eq!(pointer(&dir).submission, Some(SUBMISSION.0));
}

#[tokio::test]
async fn with_no_terminal_and_no_yes_a_question_is_a_usage_error() {
    let dir = folder(&submission_pointer());
    let hub = FakeHub::default().submission_replies(states([ReadyToFinalize]));

    let err = run(&hub, &dir, &Script::without_terminal())
        .await
        .unwrap_err();

    assert!(matches!(err, CliError::ConfirmationNeeded(_)), "{err:?}");
    assert_eq!(Exit::from(&err), Exit::Usage);
    assert!(err.to_string().ends_with("(confirmation_needed)."), "{err}");
    assert!(
        err.next()
            .step
            .contains("--yes once the researcher says yes")
    );
}

#[tokio::test]
async fn a_run_that_finds_it_finalized_or_failed_reports_it() {
    let dir = folder(&format!(
        "[hub]\nsubmission = \"{SUBMISSION}\"\nwork = \"{WORK}\"\n"
    ));
    let hub = FakeHub::default().submission_replies(states([Finalized]));
    assert_eq!(
        run(&hub, &dir, &Script::default()).await.unwrap(),
        finalized(FinalizedBy::Earlier)
    );
    assert_eq!(
        pointer(&dir),
        HubPointer {
            submission: None,
            work: Some(WORK.0)
        }
    );

    let dir = folder(&format!(
        "[hub]\nsubmission = \"{SUBMISSION}\"\nwork = \"{WORK}\"\n"
    ));
    let mut failed = status(Failed);
    failed.failure = Some(Failure {
        code: "latex_no_root".into(),
        disposition: Disposition::FixAndResubmit,
    });
    let hub = FakeHub::default().submission_replies([Ok(failed.clone())]);

    let outcome = run(&hub, &dir, &Script::default()).await.unwrap();

    assert_eq!(
        outcome,
        Outcome::Failed {
            failure: failed.failure.clone(),
            review_url: failed.review_url.clone(),
            during_review: false
        }
    );
    assert_eq!(Exit::from(&outcome), Exit::Error);
    assert_eq!(
        pointer(&dir),
        HubPointer {
            submission: None,
            work: Some(WORK.0)
        }
    );
    assert_eq!(
        outcome.lines(),
        [
            format!(
                "Hub couldn't process the submission (latex_no_root): {}",
                failed.review_url
            ),
            "Fix the paper for what failure.code names, then run the same command again."
                .to_owned(),
        ]
    );
    assert_eq!(
        outcome.json(),
        json!({ "status": "failed", "review_url": failed.review_url,
                "failure": { "code": "latex_no_root", "disposition": "fix_and_resubmit" },
                "next": "Fix the paper for what failure.code names, then run the same command again.",
                "retry": false, "who": "agent" })
    );
}

#[tokio::test(start_paused = true)]
async fn a_stale_upload_is_discarded_and_the_folder_submitted_again() {
    let dir = folder(&submission_pointer());
    // Read at 0, 2, 5, 9, 14, 19, 24, 29 and, at the end of the 30 s grace, 30 s.
    let stale_reads = 9;
    let replies =
        std::iter::repeat_n(AwaitingUpload, stale_reads + 1).chain([ReadyToFinalize, Finalized]);
    let hub = finishes(creates(FakeHub::default()))
        .discard_replies([Ok(())])
        .submission_replies(states(replies));
    let ui = Script::default();
    let start = Instant::now();

    let outcome = run(&hub, &dir, &ui).await.unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
    assert_eq!(start.elapsed(), UPLOAD_GRACE);
    let calls = hub.calls();
    assert_eq!(
        calls[stale_reads - 1..stale_reads + 2],
        [
            Call::Submission(SUBMISSION),
            Call::Discard(SUBMISSION),
            Call::Check(None)
        ]
    );
    assert!(ui.asked.borrow().is_empty(), "the new upload is this run's");
    assert_eq!(
        ui.lines.borrow()[..2],
        [
            CHECKING_UPLOAD.to_owned(),
            "Discarded submission 00000000, which an earlier run left waiting for its upload."
                .to_owned()
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_discard_that_races_the_upload_reads_hub_again() {
    let dir = folder(&submission_pointer());
    let hub = FakeHub::default()
        .discard_replies([Err(fake::api_error(409, "wrong_status"))])
        .submission_replies(states(
            std::iter::repeat_n(AwaitingUpload, 9).chain([Processing]),
        ));
    let interrupt = tokio::time::sleep(Duration::from_secs(40));

    let outcome = submit(
        &hub,
        dir.path(),
        &Script::default(),
        interrupt,
        None,
        SubmitOptions::default(),
    )
    .await
    .unwrap();

    assert!(matches!(outcome, Outcome::Stopped { .. }), "{outcome:?}");
    assert_eq!(
        hub.calls()[9..11],
        [Call::Discard(SUBMISSION), Call::Submission(SUBMISSION)]
    );
    assert_eq!(pointer(&dir).submission, Some(SUBMISSION.0));
}

#[tokio::test]
async fn an_unchanged_folder_changes_nothing_on_hub() {
    let dir = folder(&work_pointer());
    let hub = FakeHub::default().work_replies([Ok(work(Some(sha(&dir))))]);
    let before = fs::read(dir.path().join("valency.toml")).unwrap();

    let outcome = run(&hub, &dir, &Script::default()).await.unwrap();

    assert_eq!(
        outcome,
        Outcome::Unchanged {
            work: WORK,
            title: "Ocean heat uptake since 2005".into(),
            linked: false,
        }
    );
    assert_eq!(Exit::from(&outcome), Exit::Ok);
    assert_eq!(hub.calls(), [Call::Work(WORK)]);
    assert_eq!(fs::read(dir.path().join("valency.toml")).unwrap(), before);
    assert_eq!(
        outcome.lines(),
        ["Nothing changed since the version of \"Ocean heat uptake since 2005\" on Hub."]
    );
    assert_eq!(
        outcome.json(),
        json!({ "status": "unchanged", "work_id": WORK.to_string(), "title": "Ocean heat uptake since 2005", "linked": false })
    );
}

#[tokio::test(start_paused = true)]
async fn a_changed_folder_asks_then_submits_a_new_version() {
    let dir = folder(&work_pointer());
    let hub = finishes(creates(FakeHub::default()))
        .work_replies([Ok(work(Some(Sha256::from_hex(&"b".repeat(64)).unwrap())))])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize, Finalized]));
    let ui = Script::answering([true]);

    let outcome = run(&hub, &dir, &ui).await.unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
    assert_eq!(
        *ui.asked.borrow(),
        [
            "This folder changed since \"Ocean heat uptake since 2005\" was last submitted. \
             Submit it as a new version of \"Ocean heat uptake since 2005\"?"
        ]
    );
    let calls = hub.calls();
    assert_eq!(calls[1], Call::Check(Some(WORK)));
    assert_eq!(
        calls[2],
        Call::Create {
            sha256: sha(&dir).to_string(),
            target: Some(WORK)
        }
    );
    assert_eq!(
        pointer(&dir),
        HubPointer {
            submission: None,
            work: Some(WORK.0)
        }
    );
}

#[tokio::test(start_paused = true)]
async fn work_flag_sends_a_folder_with_no_hub_table_as_a_new_version() {
    let dir = folder("");
    let hub = finishes(creates(FakeHub::default()))
        .work_replies([Ok(work(Some(Sha256::from_hex(&"b".repeat(64)).unwrap())))])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize, Finalized]));
    let ui = Script::answering([true]);

    let outcome = submit(
        &hub,
        dir.path(),
        &ui,
        std::future::pending(),
        None,
        SubmitOptions {
            work: Some(WORK),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
    let calls = hub.calls();
    assert_eq!(calls[..2], [Call::Work(WORK), Call::Check(Some(WORK))]);
    assert_eq!(
        calls[2],
        Call::Create {
            sha256: sha(&dir).to_string(),
            target: Some(WORK)
        }
    );
    assert_eq!(
        pointer(&dir),
        HubPointer {
            submission: None,
            work: Some(WORK.0)
        }
    );
}

#[tokio::test]
async fn work_flag_against_another_hub_table_is_a_usage_error_naming_both() {
    let other = WorkId(Uuid::from_u128(0x0bad));
    for hub_table in [work_pointer(), submission_pointer()] {
        let dir = folder(&hub_table);
        let before = fs::read(dir.path().join("valency.toml")).unwrap();
        let hub = FakeHub::default();

        let err = submit(
            &hub,
            dir.path(),
            &Script::default(),
            std::future::pending(),
            None,
            SubmitOptions {
                work: Some(other),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();

        assert_eq!(err.code(), "work_mismatch");
        assert_eq!(Exit::from(&err), Exit::Usage);
        let message = err.to_string();
        assert!(message.contains(&other.to_string()), "{message}");
        let named = if hub_table.contains("work") {
            WORK.0
        } else {
            SUBMISSION.0
        };
        assert!(message.contains(&named.to_string()), "{message}");
        assert!(hub.calls().is_empty());
        assert_eq!(fs::read(dir.path().join("valency.toml")).unwrap(), before);
    }
}

#[tokio::test]
async fn work_flag_never_turns_into_a_new_paper_or_a_stale_hub_table() {
    let removed = Work {
        removed: true,
        ..work(None)
    };
    for (reply, code) in [
        (Ok(removed), "work_removed"),
        (Err(fake::api_error(404, "not_found")), "not_found"),
    ] {
        let dir = folder("");
        let before = fs::read(dir.path().join("valency.toml")).unwrap();
        let hub = FakeHub::default().work_replies([reply]);
        let ui = Script::answering([true]);

        let err = submit(
            &hub,
            dir.path(),
            &ui,
            std::future::pending(),
            None,
            SubmitOptions {
                work: Some(WORK),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();

        assert_eq!(err.code(), code);
        assert_eq!(Exit::from(&err), Exit::Error);
        assert_eq!(hub.calls(), [Call::Work(WORK)]);
        assert!(ui.asked.borrow().is_empty());
        assert_eq!(fs::read(dir.path().join("valency.toml")).unwrap(), before);
    }
}

#[tokio::test]
async fn work_flag_matching_the_hub_table_changes_nothing() {
    let dir = folder(&work_pointer());
    let hub = FakeHub::default().work_replies([Ok(work(Some(sha(&dir))))]);

    let outcome = submit(
        &hub,
        dir.path(),
        &Script::default(),
        std::future::pending(),
        None,
        SubmitOptions {
            work: Some(WORK),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert!(matches!(outcome, Outcome::Unchanged { .. }), "{outcome:?}");
    assert_eq!(hub.calls(), [Call::Work(WORK)]);
}

#[tokio::test(start_paused = true)]
async fn a_new_version_in_flight_keeps_its_work_in_the_pointer() {
    let dir = folder(&work_pointer());
    let hub = creates(FakeHub::default())
        .work_replies([Ok(work(None))])
        .submission_replies(states([AwaitingUpload, Processing]));
    let interrupt = tokio::time::sleep(Duration::from_secs(3));

    submit(
        &hub,
        dir.path(),
        &Script::answering([true]),
        interrupt,
        None,
        SubmitOptions::default(),
    )
    .await
    .unwrap();

    assert_eq!(
        pointer(&dir),
        HubPointer {
            submission: Some(SUBMISSION.0),
            work: Some(WORK.0)
        }
    );
}

#[tokio::test]
async fn declining_a_new_version_sends_nothing() {
    let dir = folder(&work_pointer());
    let hub = FakeHub::default().work_replies([Ok(work(None))]);

    let outcome = run(&hub, &dir, &Script::answering([false])).await.unwrap();

    assert_eq!(outcome, Outcome::Declined { review_url: None });
    assert_eq!(hub.calls(), [Call::Work(WORK)]);
}

#[tokio::test(start_paused = true)]
async fn a_removed_work_asks_then_submits_a_new_paper() {
    let dir = folder(&work_pointer());
    let hub = finishes(creates(FakeHub::default()))
        .work_replies([Ok(Work {
            removed: true,
            ..work(None)
        })])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize, Finalized]));
    let ui = Script::answering([true]);

    run(&hub, &dir, &ui).await.unwrap();

    assert_eq!(
        *ui.asked.borrow(),
        [
            "\"Ocean heat uptake since 2005\" was removed from Hub. Submit this folder again as a new paper?"
        ]
    );
    assert_eq!(
        hub.calls()[2],
        Call::Create {
            sha256: sha(&dir).to_string(),
            target: None
        }
    );
}

#[tokio::test]
async fn a_pointer_hub_answers_404_for_is_kept_and_reported() {
    let both = format!("[hub]\nsubmission = \"{SUBMISSION}\"\nwork = \"{WORK}\"\n");
    let dir = folder(&both);
    let hub = FakeHub::default().submission_replies([Err(fake::api_error(404, "not_found"))]);
    let before = fs::read(dir.path().join("valency.toml")).unwrap();

    let outcome = run(&hub, &dir, &Script::default()).await.unwrap();

    assert_eq!(outcome, Outcome::Gone(Gone::Submission(SUBMISSION)));
    assert_eq!(Exit::from(&outcome), Exit::Error);
    assert_eq!(outcome.json()["error"]["code"], "hub_pointer_not_found");
    assert_eq!(fs::read(dir.path().join("valency.toml")).unwrap(), before);
    assert!(
        outcome.lines()[0].contains("from `submission` in valency.toml's [hub] table"),
        "{:?}",
        outcome.lines()
    );
    assert_eq!(outcome.json()["error"]["who"], "researcher");

    let dir = folder(&work_pointer());
    let hub = FakeHub::default().work_replies([Err(fake::api_error(404, "not_found"))]);
    let outcome = run(&hub, &dir, &Script::default()).await.unwrap();
    assert_eq!(outcome, Outcome::Gone(Gone::Work(WORK)));
    assert_eq!(pointer(&dir).work, Some(WORK.0));
    assert!(outcome.lines()[0].contains("from valency.toml's [hub] table"));
    assert!(outcome.lines()[1].starts_with("Check that VALENCY_HUB_URL and VALENCY_TOKEN"));
}

#[tokio::test(start_paused = true)]
async fn a_duplicate_of_an_own_submission_continues_with_it() {
    let dir = folder("");
    let hub = finishes(FakeHub::default())
        .check_replies([Ok(())])
        .create_replies([Err(duplicate(
            "own_submission",
            Some((OTHER, "processing")),
            None,
        ))])
        .submission_replies(states([ReadyToFinalize, Finalized]));
    let ui = Script::answering([true]);

    let outcome = run(&hub, &dir, &ui).await.unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
    assert_eq!(
        ui.lines.borrow()[..2],
        [
            "Hub already has this archive as your submission 00000000.".to_owned(),
            format!(
                "Continuing submission 00000000 — {}",
                status(ReadyToFinalize).review_url
            ),
        ]
    );
    assert_eq!(hub.calls()[2], Call::Submission(OTHER));
    assert_eq!(ui.asked.borrow().len(), 1, "the wizard may have edited it");
}

#[tokio::test]
async fn a_duplicate_of_the_current_version_is_unchanged() {
    let dir = folder("");
    let hub = FakeHub::default()
        .check_replies([Ok(())])
        .create_replies([Err(duplicate("same_as_current_version", None, Some(WORK)))])
        .work_replies([Ok(work(Some(sha(&dir))))]);

    let outcome = run(&hub, &dir, &Script::default()).await.unwrap();

    assert!(matches!(outcome, Outcome::Unchanged { .. }), "{outcome:?}");
    assert_eq!(
        pointer(&dir),
        HubPointer {
            submission: None,
            work: Some(WORK.0)
        }
    );
}

#[tokio::test]
async fn a_folder_matching_its_own_paper_is_linked_and_read_again() {
    let dir = folder("");
    let hub = FakeHub::default()
        .check_replies([Ok(())])
        .create_replies([Err(duplicate("own_work", None, Some(WORK)))])
        .work_replies([Ok(work(Some(sha(&dir))))]);
    let ui = Script::default();

    let outcome = run(&hub, &dir, &ui).await.unwrap();

    assert!(
        matches!(outcome, Outcome::Unchanged { linked: true, .. }),
        "{outcome:?}"
    );
    assert_eq!(Exit::from(&outcome), Exit::Ok);
    assert_eq!(outcome.json()["linked"], true);
    assert!(
        outcome.lines()[1].contains("now names that paper"),
        "{:?}",
        outcome.lines()
    );
    assert_eq!(
        ui.lines.borrow()[0],
        "These files are already on Hub in your paper \"Ocean heat uptake since 2005\"; this \
         folder is now linked to it."
    );
    assert_eq!(
        pointer(&dir),
        HubPointer {
            submission: None,
            work: Some(WORK.0)
        }
    );
}

#[tokio::test]
async fn an_older_version_of_its_own_paper_is_refused_with_what_the_next_run_does() {
    let dir = folder("");
    let hub = FakeHub::default()
        .check_replies([Ok(())])
        .create_replies([Err(duplicate("own_work", None, Some(WORK)))])
        .work_replies([Ok(work(None))]);

    let ui = Script::default();

    let err = run(&hub, &dir, &ui).await.unwrap_err();

    assert_eq!(err.code(), "duplicate_file");
    assert!(
        err.next()
            .step
            .contains("the next run is refused the same way")
    );
    assert!(ui.asked.borrow().is_empty(), "no new-version question");
    let creates = hub
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Create { .. }))
        .count();
    assert_eq!(creates, 1);
    assert_eq!(
        pointer(&dir),
        HubPointer {
            submission: None,
            work: Some(WORK.0)
        }
    );
}

#[tokio::test]
async fn someone_elses_work_stops_and_links_nothing() {
    let dir = folder("");
    let hub = FakeHub::default()
        .check_replies([Ok(())])
        .create_replies([Err(duplicate("other_work", None, Some(WORK)))]);

    let err = run(&hub, &dir, &Script::default()).await.unwrap_err();

    assert_eq!(err.code(), "duplicate_file");
    assert_eq!(pointer(&dir), HubPointer::default());
}

#[tokio::test(start_paused = true)]
async fn a_second_duplicate_in_one_run_stops() {
    let dir = folder("");
    let hub = FakeHub::default()
        .check_replies([Ok(())])
        .create_replies([Err(duplicate(
            "own_submission",
            Some((OTHER, "awaiting_upload")),
            None,
        ))])
        .discard_replies([Ok(())])
        .submission_replies(states([AwaitingUpload]));

    let err = run(&hub, &dir, &Script::default()).await.unwrap_err();

    assert_eq!(err.code(), "duplicate_file");
    assert_eq!(
        calls_named(&hub, |c| matches!(c, Call::Create { .. })).len(),
        2
    );
}

#[tokio::test(start_paused = true)]
async fn a_detailed_parse_failure_during_the_save_is_reported() {
    let dir = folder("");
    let mut failed = status(Failed);
    failed.failure = Some(Failure {
        code: "parser_failed".into(),
        disposition: Disposition::FixAndResubmit,
    });
    let hub = creates(FakeHub::default())
        .metadata_replies([Ok(metadata("Parsed title"))])
        .save_metadata_replies([Err(fake::api_error(409, "wrong_status"))])
        .submission_replies([
            Ok(status(AwaitingUpload)),
            Ok(status(ReadyToFinalize)),
            Ok(failed.clone()),
        ]);

    let outcome = run(&hub, &dir, &Script::default()).await.unwrap();

    assert_eq!(
        outcome,
        Outcome::Failed {
            failure: failed.failure,
            review_url: failed.review_url.clone(),
            during_review: true
        }
    );
    assert!(outcome.lines()[0].starts_with(
        "Hub's detailed parse failed while the submission was in review (parser_failed)"
    ));
    assert_eq!(pointer(&dir), HubPointer::default());
}

#[tokio::test(start_paused = true)]
async fn a_finish_that_loses_to_the_wizard_says_what_was_applied() {
    let dir = folder("");
    let hub = creates(FakeHub::default())
        .metadata_replies([Ok(metadata("Parsed title"))])
        .save_metadata_replies([Ok(())])
        .finalize_replies([Err(fake::api_error(409, "wrong_status"))])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize, Finalized]));

    let outcome = run(&hub, &dir, &Script::default()).await.unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::WizardAfterSave));
    assert_eq!(outcome.json()["finalized_by"], "wizard_after_save");
    assert!(
        outcome.lines()[0]
            .starts_with("Your answers were saved, but it was finalized in the Hub wizard"),
        "{:?}",
        outcome.lines()
    );

    let dir = folder("");
    let hub = creates(FakeHub::default())
        .metadata_replies([Ok(metadata("Parsed title"))])
        .save_metadata_replies([Err(fake::api_error(409, "wrong_status"))])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize, Finalized]));

    let outcome = run(&hub, &dir, &Script::default()).await.unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::Wizard));
    assert!(
        outcome.lines()[0].contains("answers in valency.toml weren't applied"),
        "{:?}",
        outcome.lines()
    );
}

#[tokio::test(start_paused = true)]
async fn an_integrity_question_at_finalize_sends_the_researcher_to_it_with_the_link() {
    let dir = folder("");
    let hub = creates(FakeHub::default())
        .metadata_replies([Ok(metadata("Parsed title"))])
        .save_metadata_replies([Ok(())])
        .finalize_replies([Err(fake::api_error_body(
            422,
            json!({ "error": {
                "code": "finalize_refused",
                "message": "Hub has a question about this submission. Answer it on Hub, then finalize again.",
                "reason": "integrity_response_required",
            }}),
        ))])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize]));

    let err = run(&hub, &dir, &Script::default()).await.unwrap_err();

    let url = status(ReadyToFinalize).review_url;
    assert!(
        matches!(&err, CliError::FinalizeRefused { review_url, .. } if *review_url == url),
        "{err:?}"
    );
    assert!(
        err.to_string().ends_with(&format!("The submission: {url}")),
        "{err}"
    );
    let json = err.json();
    assert_eq!(json["error"]["reason"], "integrity_response_required");
    assert_eq!(json["error"]["review_url"], url.as_str());
    assert_eq!(json["error"]["who"], "researcher");
    // The folder keeps the submission, so the next run finds it once it is finalized on Hub.
    assert_eq!(pointer(&dir).submission, Some(SUBMISSION.0));
}

#[tokio::test(start_paused = true)]
async fn a_question_hub_names_at_finalize_names_the_paper_and_keeps_the_submission() {
    let dir = folder("");
    let hub = creates(FakeHub::default())
        .metadata_replies([Ok(metadata("Parsed title"))])
        .save_metadata_replies([Ok(())])
        .finalize_replies([Err(fake::api_error_body(
            422,
            json!({ "error": {
                "code": "finalize_refused",
                "message": "Hub has a question about this submission. Answer it on Hub, then finalize again.",
                "reason": "integrity_response_required",
                "notice_status": "unanswered",
                "match": {
                    "relationship": "own_work",
                    "work": {
                        "id": WORK.0,
                        "title": "Seasonal drift of freshwater lenses",
                        "state": "PUBLISHED",
                        "valency_identifier": "W_7h3pd2qa",
                        "version_number": 1,
                        "url": "https://hub.valency.io/works/W_7h3pd2qa",
                    },
                },
            }}),
        ))])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize]));

    let err = run(&hub, &dir, &Script::default()).await.unwrap_err();

    assert!(
        err.to_string().starts_with(
            "Hub thinks this paper may duplicate your paper \"Seasonal drift of freshwater \
             lenses\" (version 1)"
        ),
        "{err}"
    );
    assert!(
        err.next()
            .step
            .contains("answer its question about the matching paper")
    );
    let json = err.json();
    assert_eq!(json["error"]["match"]["work"]["id"], WORK.0.to_string());
    assert_eq!(json["error"]["notice_status"], "unanswered");
    // The next run picks the same submission up and finalizes it with valency.toml's answers.
    assert_eq!(pointer(&dir).submission, Some(SUBMISSION.0));
    assert_eq!(pointer(&dir).work, None);

    // Answered on Hub, the same command again: it asks, then finalizes.
    let hub = finishes(FakeHub::default()).submission_replies(states([ReadyToFinalize]));
    let ui = Script::answering([true]);
    let outcome = run(&hub, &dir, &ui).await.unwrap();
    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
    assert_eq!(ui.asked.borrow().len(), 1);
    assert_eq!(
        calls_named(&hub, |c| matches!(c, Call::Finalize(_))).len(),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn a_second_conflict_in_one_run_is_an_error() {
    let dir = folder(&submission_pointer());
    let hub = FakeHub::default()
        .metadata_replies([Ok(metadata("Parsed title"))])
        .save_metadata_replies([Err(fake::api_error(409, "etag_stale"))])
        .submission_replies(states([ReadyToFinalize]));

    let err = run(&hub, &dir, &Script::answering([true]))
        .await
        .unwrap_err();

    assert_eq!(err.code(), "etag_stale");
    assert_eq!(
        calls_named(&hub, |c| matches!(c, Call::SaveMetadata { .. })).len(),
        2
    );
}

#[tokio::test]
async fn hub_refusing_the_answers_stops_before_any_upload() {
    for (status, code) in [(422, "answers_invalid"), (426, "cli_upgrade_required")] {
        let dir = folder("");
        let hub = FakeHub::default().check_replies([Err(fake::api_error(status, code))]);

        let err = run(&hub, &dir, &Script::default()).await.unwrap_err();

        assert_eq!(err.code(), code);
        assert_eq!(Exit::from(&err), Exit::Error);
        assert_eq!(hub.calls(), [Call::Check(None)]);
        assert_eq!(pointer(&dir), HubPointer::default());
    }
}

#[tokio::test]
async fn storage_refusing_the_upload_names_the_link_and_the_fix() {
    let dir = folder("");
    let hub = FakeHub::default()
        .check_replies([Ok(())])
        .create_replies([Ok(created())])
        .submission_replies(states([AwaitingUpload]))
        .upload_replies([Err(UploadError::Rejected {
            status: 403,
            detail: "Policy expired".into(),
        })]);

    let err = run(&hub, &dir, &Script::default()).await.unwrap_err();

    assert_eq!(err.code(), "upload_failed");
    assert_eq!(Exit::from(&err), Exit::Error);
    let text = err.to_string();
    assert!(text.contains("Policy expired"), "{text}");
    assert!(text.ends_with(&status(AwaitingUpload).review_url), "{text}");
    assert!(err.next().step.contains("starts the upload over"));
    assert!(err.next().retry);
    assert_eq!(pointer(&dir).submission, Some(SUBMISSION.0));
}

#[tokio::test(start_paused = true)]
async fn a_rate_limit_that_outlasts_the_client_stops_the_run() {
    let dir = folder(&submission_pointer());
    let hub = FakeHub::default().submission_replies([
        Ok(status(Processing)),
        Err(HubError::RateLimited { retry_after: None }),
    ]);
    let ui = Script::default();

    let outcome = run(&hub, &dir, &ui).await.unwrap();

    let url = status(Processing).review_url;
    assert_eq!(
        outcome,
        Outcome::Stopped {
            review_url: Some(url.clone()),
            why: Stop::RateLimited
        }
    );
    assert_eq!(Exit::from(&outcome), Exit::Incomplete);
    assert_eq!(
        outcome.json(),
        json!({ "status": "incomplete", "review_url": url, "reason": "rate_limited",
                "next": "Wait a minute or two, then run the same command again.",
                "retry": true, "who": "agent" })
    );
    assert_eq!(
        outcome.lines()[0],
        "Hub is rate limiting requests (rate_limited)."
    );
}

#[tokio::test]
async fn a_state_newer_than_this_cli_prints_it_with_the_link() {
    let dir = folder(&submission_pointer());
    let hub = FakeHub::default().submission_replies(states([Unknown]));

    let outcome = run(&hub, &dir, &Script::default()).await.unwrap();

    let url = status(Unknown).review_url;
    assert_eq!(
        outcome,
        Outcome::UnknownState {
            review_url: url.clone()
        }
    );
    assert_eq!(Exit::from(&outcome), Exit::Error);
    assert_eq!(outcome.json()["error"]["code"], "submission_state_unknown");
    assert!(outcome.lines()[0].ends_with(&url));
}

#[tokio::test]
async fn the_folder_must_have_a_valid_valency_toml() {
    let hub = FakeHub::default();
    let dir = folder("");
    fs::remove_file(dir.path().join("valency.toml")).unwrap();
    let err = run(&hub, &dir, &Script::default()).await.unwrap_err();
    assert_eq!(err.code(), "valency_toml_missing");
    assert!(err.next().step.starts_with("Run valency init"), "{err}");

    let dir = folder("[hub]\nsubmission = \"7c1e\"\n");
    let err = run(&hub, &dir, &Script::default()).await.unwrap_err();
    assert_eq!(err.code(), "valency_toml_invalid");
    assert!(hub.calls().is_empty());
}

#[test]
fn a_pdf_finalized_on_its_seed_parse_says_the_render_is_still_running() {
    let outcome = Outcome::Finalized {
        submission: SUBMISSION,
        work: Some(WORK),
        review_url: "https://hub.valency.io/submit/x".into(),
        document: Some(DocumentState::Processing),
        by: FinalizedBy::ThisRun,
        review: ReviewSent::NotSent,
    };

    assert_eq!(
        outcome.lines(),
        [
            "Finalized. Preview and publish it on Hub: https://hub.valency.io/submit/x",
            "The full render is still running; the preview appears at the same link when it's done.",
        ]
    );
    assert_eq!(
        outcome.json(),
        json!({ "status": "finalized", "submission_id": SUBMISSION.to_string(),
                "review_url": "https://hub.valency.io/submit/x",
                "work_id": WORK.to_string(), "document": "processing", "finalized_by": "this_run",
                "review_choice": null })
    );
}

#[test]
fn report_prints_the_lines_and_with_json_one_object() {
    let ui = Script::default();
    let outcome = finalized(FinalizedBy::Earlier);

    assert_eq!(report(&outcome, &ui, false), Exit::Ok);
    assert_eq!(*ui.lines.borrow(), outcome.lines());
}

#[tokio::test(start_paused = true)]
async fn a_new_version_doesnt_adopt_a_matching_submission_past_its_upload() {
    let dir = folder(&work_pointer());
    let hub = FakeHub::default()
        .work_replies([Ok(work(None))])
        .check_replies([Ok(())])
        .create_replies([Err(duplicate(
            "own_submission",
            Some((OTHER, "ready_to_finalize")),
            None,
        ))]);

    let err = run(&hub, &dir, &Script::answering([true]))
        .await
        .unwrap_err();

    assert_eq!(err.code(), "duplicate_file");
    assert_eq!(
        pointer(&dir),
        HubPointer {
            submission: None,
            work: Some(WORK.0)
        }
    );
    assert!(calls_named(&hub, |c| matches!(c, Call::Submission(_))).is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_pointer_lets_go_before_the_delete() {
    let dir = folder(&format!(
        "[hub]\nsubmission = \"{SUBMISSION}\"\nwork = \"{WORK}\"\n"
    ));
    let hub = FakeHub::default()
        .discard_replies([Err(HubError::Network("connection reset".into()))])
        .submission_replies(states([AwaitingUpload]));

    let err = run(&hub, &dir, &Script::default()).await.unwrap_err();

    assert_eq!(err.code(), "hub_unreachable");
    assert_eq!(
        pointer(&dir),
        HubPointer {
            submission: None,
            work: Some(WORK.0)
        }
    );
}

#[tokio::test]
async fn an_unsafe_archive_names_each_path_and_why() {
    let dir = folder("");
    let refusal = fake::api_error_body(
        422,
        json!({ "error": {
            "code": "archive_unsafe",
            "message": "Hub can't take some files in this archive.",
            "reason": "duplicate_path",
            "paths": ["figs/a.png", "Figs/a.png"],
        }}),
    );
    let hub = FakeHub::default()
        .check_replies([Ok(())])
        .create_replies([Err(refusal)]);

    let err = run(&hub, &dir, &Script::default()).await.unwrap_err();

    assert_eq!(err.code(), "archive_unsafe");
    assert_eq!(
        err.to_string(),
        "Hub can't take some files in this archive (archive_unsafe).\n  \
         reason: duplicate_path\n  figs/a.png\n  Figs/a.png"
    );
    assert_eq!(
        err.json()["error"]["paths"],
        json!(["figs/a.png", "Figs/a.png"])
    );
}

#[test]
fn a_question_reaches_the_agent_as_the_whole_message() {
    let question = "Submission 7c1e2f4a is waiting in review on Hub. Finish it with the answers in \
                    valency.toml? Edits made in the Hub wizard will be replaced.";
    let err = CliError::ConfirmationNeeded(question.into());

    let body = err.json();
    assert_eq!(body["error"]["message"], question);
    assert_eq!(body["error"]["who"], "researcher");
    assert_eq!(body["error"]["retry"], false);
    assert_eq!(body["error"]["next"], err.next().step);
    assert!(err.to_string().starts_with(question));
}

#[tokio::test(start_paused = true)]
async fn a_short_wait_still_gets_past_an_upload_an_earlier_run_left() {
    let dir = folder(&submission_pointer());
    let hub = creates(FakeHub::default())
        .discard_replies([Ok(())])
        .submission_replies(states([AwaitingUpload]));
    let deadline = Instant::now() + Duration::from_secs(5);

    let outcome = submit(
        &hub,
        dir.path(),
        &Script::default(),
        std::future::pending(),
        Some(deadline),
        SubmitOptions::default(),
    )
    .await
    .unwrap();

    assert!(
        matches!(
            outcome,
            Outcome::Stopped {
                why: Stop::WaitExpired,
                ..
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(
        calls_named(&hub, |c| matches!(c, Call::Discard(_))).len(),
        1
    );
    assert_eq!(
        calls_named(&hub, |c| matches!(c, Call::Upload { .. })).len(),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn a_new_version_is_asked_once_per_run() {
    let dir = folder(&work_pointer());
    let hub = finishes(FakeHub::default())
        .check_replies([Ok(())])
        .upload_replies([Ok(())])
        .work_replies([Ok(work(None))])
        .create_replies([
            Err(duplicate(
                "own_submission",
                Some((OTHER, "awaiting_upload")),
                None,
            )),
            Ok(created()),
        ])
        .discard_replies([Ok(())])
        .submission_replies(states(
            std::iter::repeat_n(AwaitingUpload, 10).chain([ReadyToFinalize]),
        ));
    let ui = Script::answering([true]);

    let outcome = run(&hub, &dir, &ui).await.unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
    assert_eq!(ui.asked.borrow().len(), 1);
    assert_eq!(
        calls_named(&hub, |c| matches!(
            c,
            Call::Create {
                target: Some(_),
                ..
            }
        ))
        .len(),
        2
    );
}

#[tokio::test(start_paused = true)]
async fn the_wait_limit_returns_once_an_earlier_upload_arrives() {
    let dir = folder(&submission_pointer());
    let hub =
        FakeHub::default().submission_replies(states([AwaitingUpload, AwaitingUpload, Processing]));
    let ui = Script::default();
    let start = Instant::now();
    let deadline = start + Duration::from_secs(10);

    let outcome = submit(
        &hub,
        dir.path(),
        &ui,
        std::future::pending(),
        Some(deadline),
        SubmitOptions::default(),
    )
    .await
    .unwrap();

    assert!(
        matches!(
            outcome,
            Outcome::Stopped {
                why: Stop::WaitExpired,
                ..
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(start.elapsed(), Duration::from_secs(10));
    assert!(calls_named(&hub, |c| matches!(c, Call::Discard(_))).is_empty());
    assert_eq!(
        ui.lines
            .borrow()
            .iter()
            .filter(|l| *l == CHECKING_UPLOAD)
            .count(),
        1,
        "{:?}",
        ui.lines.borrow()
    );
}

#[tokio::test(start_paused = true)]
async fn declining_after_a_discard_shows_no_dead_link() {
    let dir = folder(&format!(
        "[hub]\nsubmission = \"{SUBMISSION}\"\nwork = \"{WORK}\"\n"
    ));
    let hub = FakeHub::default()
        .discard_replies([Ok(())])
        .submission_replies(states([AwaitingUpload]))
        .work_replies([Ok(work(None))]);

    let outcome = run(&hub, &dir, &Script::answering([false])).await.unwrap();

    assert_eq!(outcome, Outcome::Declined { review_url: None });
}

#[tokio::test(start_paused = true)]
async fn a_new_version_keeps_each_authors_key_and_says_who_hub_will_ask() {
    let dir = folder(&work_pointer());
    let held = json!([
        { "kind": "person", "given_names": "Ada", "family_name": "Lovelace", "me": true,
          "email": "ada@example.edu", "author_key": "k-ada", "carried": true },
        { "kind": "person", "given_names": "Charles", "family_name": "Babbage",
          "email": "cb@example.org", "author_key": "k-cb", "carried": true },
        { "kind": "organization", "organization": "O_7f3k2m9q", "author_key": "k-org", "carried": true },
    ]);
    let after_save = json!([
        { "kind": "person", "given_names": "Ada", "family_name": "Lovelace", "me": true,
          "author_key": "k-ada", "carried": false },
        { "kind": "person", "given_names": "Charles", "family_name": "Babbage",
          "author_key": "k-cb", "carried": false },
        { "kind": "person", "given_names": "Grace", "family_name": "Hopper" },
    ]);
    let hub = creates(FakeHub::default())
        .work_replies([Ok(work(None))])
        .metadata_replies([
            Ok(fake::metadata_with_authors(held)),
            Ok(fake::metadata_with_authors(after_save)),
        ])
        .save_metadata_replies([Ok(())])
        .finalize_replies([Ok(status(Finalized))])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize]));
    let ui = Script::answering([true]);

    let outcome = run(&hub, &dir, &ui).await.unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
    let Call::SaveMetadata { metadata, .. } =
        calls_named(&hub, |c| matches!(c, Call::SaveMetadata { .. })).remove(0)
    else {
        unreachable!()
    };
    let keys: Vec<_> = metadata["authors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["author_key"].as_str())
        .collect();
    assert_eq!(keys, [Some("k-ada"), Some("k-cb"), Some("k-org")]);
    assert_eq!(
        calls_named(&hub, |c| matches!(c, Call::Metadata(_))).len(),
        2
    );
    let lines = ui.lines.borrow();
    let saved = lines
        .iter()
        .position(|l| l == "Saved your answers")
        .unwrap();
    assert_eq!(
        lines[saved + 1..saved + 3],
        [
            "Charles Babbage's entry is unconfirmed on this version.".to_owned(),
            "Grace Hopper is new on this version.".to_owned(),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_first_submission_reads_its_metadata_once() {
    let dir = folder("");
    let hub = finishes(creates(FakeHub::default()))
        .submission_replies(states([AwaitingUpload, ReadyToFinalize]));

    run(&hub, &dir, &Script::default()).await.unwrap();

    assert_eq!(
        calls_named(&hub, |c| matches!(c, Call::Metadata(_))).len(),
        1
    );
}

#[tokio::test]
async fn hub_refusing_a_key_names_the_author() {
    let dir = folder(&submission_pointer());
    let refusal = fake::api_error_body(
        422,
        json!({ "error": {
            "code": "metadata_invalid",
            "message": "Some metadata needs fixing. Each error names the field.",
            "errors": [{ "path": "authors[1].author_key", "code": "author_key_invalid",
                         "message": "This key isn't one of the previous version's authors." }],
        }}),
    );
    let hub = FakeHub::default()
        .metadata_replies([Ok(fake::metadata_with_authors(json!([])))])
        .save_metadata_replies([Err(refusal)])
        .submission_replies(states([ReadyToFinalize]));

    let err = run(&hub, &dir, &Script::answering([true]))
        .await
        .unwrap_err();

    assert_eq!(err.code(), "metadata_invalid");
    assert!(err.to_string().contains("authors[1].author_key"), "{err}");
}

#[tokio::test(start_paused = true)]
async fn a_failed_notes_read_still_finalizes() {
    let dir = folder(&format!(
        "[hub]\nsubmission = \"{SUBMISSION}\"\nwork = \"{WORK}\"\n"
    ));
    let held = json!([
        { "kind": "person", "given_names": "Charles", "family_name": "Babbage",
          "email": "cb@example.org", "author_key": "k-cb", "carried": true },
    ]);
    let hub = FakeHub::default()
        .metadata_replies([
            Ok(fake::metadata_with_authors(held)),
            Err(fake::api_error(503, "hub_unavailable")),
        ])
        .save_metadata_replies([Ok(())])
        .finalize_replies([Ok(status(Finalized))])
        .submission_replies(states([ReadyToFinalize]));

    let outcome = run(&hub, &dir, &Script::answering([true])).await.unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
    assert_eq!(
        calls_named(&hub, |c| matches!(c, Call::Metadata(_))).len(),
        2
    );
}

#[tokio::test(start_paused = true)]
async fn a_new_version_with_a_wholly_new_byline_names_everyone_new() {
    let dir = folder(&format!(
        "[hub]\nsubmission = \"{SUBMISSION}\"\nwork = \"{WORK}\"\n"
    ));
    let held = json!([
        { "kind": "person", "given_names": "Mary", "family_name": "Somerville", "author_key": "k-ms", "carried": true },
    ]);
    let after_save = json!([
        { "kind": "person", "given_names": "Ada", "family_name": "Lovelace", "me": true },
        { "kind": "person", "given_names": "Charles", "family_name": "Babbage" },
    ]);
    let hub = FakeHub::default()
        .metadata_replies([
            Ok(fake::metadata_with_authors(held)),
            Ok(fake::metadata_with_authors(after_save)),
        ])
        .save_metadata_replies([Ok(())])
        .finalize_replies([Ok(status(Finalized))])
        .submission_replies(states([ReadyToFinalize]));
    let ui = Script::answering([true]);

    run(&hub, &dir, &ui).await.unwrap();

    let lines = ui.lines.borrow();
    assert!(
        lines.contains(&"Ada Lovelace is new on this version.".to_owned()),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"Charles Babbage is new on this version.".to_owned()),
        "{lines:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_new_printed_name_saves_twice_so_hub_keeps_the_name_parts() {
    let dir = folder("");
    let parsed = json!([
        { "kind": "person", "given_names": "Ada", "family_name": "Lovelace",
          "appears_as": "Ada Lovelace", "review_row_id": "r-ada", "lineage_id": "l-ada" },
    ]);
    let after_first = json!([
        { "kind": "person", "given_names": "", "no_given_name": true, "appears_as": "A. Lovelace",
          "email": "ada@example.edu", "review_row_id": "r-ada", "lineage_id": "l-ada" },
    ]);
    let hub = creates(FakeHub::default())
        .metadata_replies([
            Ok(fake::metadata_with_authors(parsed)),
            Ok(fake::metadata_with_authors(after_first)),
        ])
        .save_metadata_replies([Ok(())])
        .finalize_replies([Ok(status(Finalized))])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize]));

    run(&hub, &dir, &Script::default()).await.unwrap();

    let saves = calls_named(&hub, |c| matches!(c, Call::SaveMetadata { .. }));
    assert_eq!(saves.len(), 2);
    let Call::SaveMetadata { metadata, .. } = &saves[1] else {
        unreachable!()
    };
    let ada = &metadata["authors"][0];
    assert_eq!(
        (ada["given_names"].as_str(), ada["family_name"].as_str()),
        (Some("Ada"), Some("Lovelace"))
    );
    assert_eq!(ada["review_row_id"], "r-ada");
    assert_eq!(ada["no_given_name"], false);
}

#[tokio::test(start_paused = true)]
async fn the_second_save_sends_the_answers_name_parts_even_on_a_confirmed_row() {
    let dir = folder(&format!(
        "[hub]\nsubmission = \"{SUBMISSION}\"\nwork = \"{WORK}\"\n"
    ));
    let held = json!([
        { "kind": "person", "given_names": "Ada", "family_name": "Lovelace", "appears_as": "Ada Lovelace",
          "email": "ada@example.edu", "orcid": "0000-0002-1825-0097", "me": true,
          "affiliations": [{ "name": "University of London", "country": "GB" }],
          "author_key": "k-ada", "review_row_id": "r-ada", "carried": true },
    ]);
    let cleared = json!([
        { "kind": "person", "given_names": "A. Lovelace", "no_given_name": true, "appears_as": "A. Lovelace",
          "email": "ada@example.edu", "orcid": "0000-0002-1825-0097", "me": true,
          "affiliations": [{ "name": "University of London", "country": "GB" }],
          "author_key": "k-ada", "review_row_id": "r-ada", "carried": true },
    ]);
    let hub = FakeHub::default()
        .metadata_replies([
            Ok(fake::metadata_with_authors(held)),
            Ok(fake::metadata_with_authors(cleared)),
        ])
        .save_metadata_replies([Ok(())])
        .finalize_replies([Ok(status(Finalized))])
        .submission_replies(states([ReadyToFinalize]));

    run(&hub, &dir, &Script::answering([true])).await.unwrap();

    let saves = calls_named(&hub, |c| matches!(c, Call::SaveMetadata { .. }));
    let Call::SaveMetadata { metadata, .. } = &saves[1] else {
        unreachable!()
    };
    let ada = &metadata["authors"][0];
    assert_eq!(
        (ada["given_names"].as_str(), ada["family_name"].as_str()),
        (Some("Ada"), Some("Lovelace"))
    );
    assert_eq!(ada["no_given_name"], false);
    assert_eq!(ada["author_key"], "k-ada");
}

#[tokio::test(start_paused = true)]
async fn the_second_save_restores_only_the_rows_hub_cleared() {
    let dir = folder(&format!(
        "[hub]\nsubmission = \"{SUBMISSION}\"\nwork = \"{WORK}\"\n"
    ));
    let ada = |given: &str, no_given: bool, printed: &str| {
        json!({ "kind": "person", "given_names": given, "family_name": if no_given { None } else { Some("Lovelace") },
                "no_given_name": no_given, "appears_as": printed,
                "email": "ada@example.edu", "orcid": "0000-0002-1825-0097", "me": true,
                "affiliations": [{ "name": "University of London", "country": "GB" }],
                "author_key": "k-ada", "review_row_id": "r-ada", "carried": true })
    };
    let charles = json!({ "kind": "person", "given_names": "Charles Babbage", "no_given_name": true,
                          "appears_as": "Charles Babbage", "email": "cb@example.org",
                          "affiliations": [{ "name": "Analytical Engines Ltd" }],
                          "author_key": "k-cb", "review_row_id": "r-cb", "carried": true });
    let hub = FakeHub::default()
        .metadata_replies([
            Ok(fake::metadata_with_authors(json!([
                ada("Ada", false, "Ada Lovelace"),
                charles.clone()
            ]))),
            Ok(fake::metadata_with_authors(json!([
                ada("A. Lovelace", true, "A. Lovelace"),
                charles
            ]))),
        ])
        .save_metadata_replies([Ok(())])
        .finalize_replies([Ok(status(Finalized))])
        .submission_replies(states([ReadyToFinalize]));

    run(&hub, &dir, &Script::answering([true])).await.unwrap();

    let saves = calls_named(&hub, |c| matches!(c, Call::SaveMetadata { .. }));
    assert_eq!(saves.len(), 2);
    let Call::SaveMetadata { metadata, .. } = &saves[1] else {
        unreachable!()
    };
    let authors = metadata["authors"].as_array().unwrap();
    assert_eq!(authors[0]["given_names"], "Ada");
    assert_eq!(authors[0]["no_given_name"], false);
    assert_eq!(authors[1]["given_names"], "Charles Babbage");
    assert_eq!(authors[1]["no_given_name"], true);
    assert_eq!(authors[1]["carried"], true);
}

// ── Hub's possible-duplicate question, answered from the CLI ────────────────

const FINDING: Uuid = Uuid::from_u128(0x5d1c);

/// Finalize refused over an open question, from a Hub that takes the answer from the CLI.
fn question(allowed: serde_json::Value) -> HubError {
    fake::api_error_body(
        422,
        json!({ "error": {
            "code": "finalize_refused",
            "message": "Hub has a question about this submission. Answer it on Hub, then finalize again.",
            "reason": "integrity_response_required",
            "notice_status": "unanswered",
            "finding_id": FINDING,
            "allowed_answers": allowed,
            "match": {
                "relationship": "own_work",
                "work": {
                    "id": WORK.0,
                    "title": "Seasonal drift of freshwater lenses",
                    "state": "PUBLISHED",
                    "valency_identifier": "W_7h3pd2qa",
                    "version_number": 1,
                    "url": format!("https://hub.valency.io/works/{}/manage", WORK.0),
                },
            },
        }}),
    )
}

fn own_question() -> HubError {
    question(json!([
        { "answer": "new_version", "note_required": false },
        { "answer": "different_work", "note_required": true },
    ]))
}

fn answered(state: SubmissionState, version_of: Option<WorkId>) -> crate::hub::Answered {
    crate::hub::Answered {
        requested: false,
        version_of,
        submission: status(state),
    }
}

/// A run whose finalize Hub refuses over its question, then takes.
fn asked(hub: FakeHub) -> FakeHub {
    creates(hub)
        .metadata_replies([Ok(metadata("Parsed title"))])
        .save_metadata_replies([Ok(())])
        .finalize_replies([Err(own_question()), Ok(status(Finalized))])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize, Finalized]))
}

fn answering(answer: QuestionAnswer, work: WorkId, note: Option<&str>) -> Option<DuplicateAnswer> {
    Some(DuplicateAnswer {
        answer,
        work,
        note: note.map(str::to_owned),
        author_position: None,
    })
}

async fn run_answering(
    hub: &FakeHub,
    dir: &TempDir,
    ui: &Script,
    duplicate: Option<DuplicateAnswer>,
) -> Result<Outcome, CliError> {
    submit(
        hub,
        dir.path(),
        ui,
        std::future::pending(),
        None,
        SubmitOptions {
            duplicate,
            ..Default::default()
        },
    )
    .await
}

fn answers_sent(hub: &FakeHub) -> Vec<QuestionReply> {
    hub.calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Answer { reply, .. } => Some(reply),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn the_answer_flags_answer_hubs_question_and_finalize_runs_again() {
    let dir = folder("");
    let hub = asked(FakeHub::default()).answer_replies([Ok(answered(ReadyToFinalize, None))]);
    let ui = Script::without_terminal();

    let outcome = run_answering(
        &hub,
        &dir,
        &ui,
        answering(
            QuestionAnswer::DifferentWork,
            WORK,
            Some("  A methods note.  "),
        ),
    )
    .await
    .unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
    assert_eq!(
        answers_sent(&hub),
        [QuestionReply {
            finding: FINDING,
            answer: QuestionAnswer::DifferentWork,
            note: Some("A methods note.".into()),
            author_position: None,
        }]
    );
    assert_eq!(
        calls_named(&hub, |c| matches!(c, Call::Finalize(_))).len(),
        2
    );
    assert!(
        ui.transcript()
            .contains(&"Answered Hub's question: It's a different work.".to_owned()),
        "{:?}",
        ui.transcript()
    );
}

#[tokio::test(start_paused = true)]
async fn a_new_version_answer_converts_then_finalizes() {
    let dir = folder("");
    let hub = asked(FakeHub::default()).answer_replies([Ok(answered(ReadyToFinalize, Some(WORK)))]);
    let ui = Script::without_terminal();

    let outcome = run_answering(
        &hub,
        &dir,
        &ui,
        answering(QuestionAnswer::NewVersion, WORK, None),
    )
    .await
    .unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
    assert!(
        ui.transcript()
            .contains(&"This submission is now a new version of that paper.".to_owned())
    );
    // No save between the conversion and the second finalize: it would drop what Hub filled in.
    let after_answer: Vec<_> = hub
        .calls()
        .into_iter()
        .skip_while(|c| !matches!(c, Call::Answer { .. }))
        .collect();
    assert!(
        !after_answer
            .iter()
            .any(|c| matches!(c, Call::SaveMetadata { .. })),
        "{after_answer:?}"
    );
    assert_eq!(pointer(&dir).work, Some(WORK.0));
}

#[tokio::test(start_paused = true)]
async fn after_the_answer_a_wizard_finalize_or_a_new_question_is_handled() {
    // Finalized in the wizard between the answer and the second finalize.
    let dir = folder("");
    let hub = creates(FakeHub::default())
        .metadata_replies([Ok(metadata("Parsed title"))])
        .save_metadata_replies([Ok(())])
        .finalize_replies([
            Err(own_question()),
            Err(fake::api_error(409, "wrong_status")),
        ])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize, Finalized]))
        .answer_replies([Ok(answered(ReadyToFinalize, None))]);
    let outcome = run_answering(
        &hub,
        &dir,
        &Script::without_terminal(),
        answering(QuestionAnswer::DifferentWork, WORK, Some("A note.")),
    )
    .await
    .unwrap();
    assert!(matches!(outcome, Outcome::Finalized { .. }), "{outcome:?}");

    // Another question at the second finalize: put to the researcher, not answered again.
    let dir = folder("");
    let hub = creates(FakeHub::default())
        .metadata_replies([Ok(metadata("Parsed title"))])
        .save_metadata_replies([Ok(())])
        .finalize_replies([Err(own_question())])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize]))
        .answer_replies([Ok(answered(ReadyToFinalize, None))]);
    let err = run_answering(
        &hub,
        &dir,
        &Script::without_terminal(),
        answering(QuestionAnswer::DifferentWork, WORK, Some("A note.")),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), "confirmation_needed");
    assert_eq!(answers_sent(&hub).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn answer_flags_that_dont_fit_the_question_send_nothing() {
    let other = WorkId(Uuid::from_u128(0x0e7e));
    for (given, says) in [
        (
            answering(QuestionAnswer::DifferentWork, other, Some("x")),
            "Hub's question is about paper",
        ),
        (
            answering(QuestionAnswer::RequestWork, WORK, None),
            "Hub doesn't take --answer-duplicate request-work for this question. It takes: \
             new-version, different-work (with --duplicate-note)",
        ),
        (
            answering(QuestionAnswer::DifferentWork, WORK, Some("   ")),
            "--answer-duplicate different-work needs --duplicate-note",
        ),
        (
            answering(QuestionAnswer::NewVersion, WORK, Some("why")),
            "--duplicate-note goes with different-work or request-work",
        ),
        (
            answering(QuestionAnswer::DifferentWork, WORK, Some(&"x".repeat(2001))),
            "--duplicate-note is over 2000 characters",
        ),
        (
            Some(DuplicateAnswer {
                author_position: Some(2),
                ..answering(QuestionAnswer::NewVersion, WORK, None).unwrap()
            }),
            "--duplicate-author goes with request-work only",
        ),
    ] {
        let dir = folder("");
        let hub = asked(FakeHub::default());
        let err = run_answering(&hub, &dir, &Script::without_terminal(), given.clone())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "duplicate_answer_invalid");
        assert!(err.to_string().contains(says), "{err}");
        assert_eq!(Exit::from(&err), Exit::Usage);
        assert!(answers_sent(&hub).is_empty());
        let json = err.json();
        if given.unwrap().check().is_ok() {
            // Asked by Hub: the error carries the question, for the researcher.
            assert_eq!(
                json["error"]["match"]["work"]["id"],
                WORK.0.to_string(),
                "{json}"
            );
            assert!(json["error"]["allowed_answers"].is_array(), "{json}");
            assert!(json["error"]["answer_with"].is_string(), "{json}");
        } else {
            // Checked before the run: nothing created, nothing uploaded.
            assert!(hub.calls().is_empty(), "{:?}", hub.calls());
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_request_for_the_work_sends_the_byline_position_given() {
    let dir = folder("");
    let hub = creates(FakeHub::default())
        .metadata_replies([Ok(metadata("Parsed title"))])
        .save_metadata_replies([Ok(())])
        .finalize_replies([
            Err(question(json!([
                { "answer": "different_work", "note_required": true },
                { "answer": "request_work", "note_required": false },
            ]))),
            Ok(status(Finalized)),
        ])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize]))
        .answer_replies([Ok(answered(ReadyToFinalize, None))]);
    let given = Some(DuplicateAnswer {
        author_position: Some(2),
        ..answering(
            QuestionAnswer::RequestWork,
            WORK,
            Some("I'm the second author."),
        )
        .unwrap()
    });

    run_answering(&hub, &dir, &Script::without_terminal(), given)
        .await
        .unwrap();

    let sent = &answers_sent(&hub)[0];
    assert_eq!(
        (sent.answer, sent.author_position),
        (QuestionAnswer::RequestWork, Some(2))
    );
    assert_eq!(sent.note.as_deref(), Some("I'm the second author."));
}

#[tokio::test(start_paused = true)]
async fn a_question_with_no_answer_this_cli_knows_goes_to_the_review_page() {
    let dir = folder("");
    let hub = creates(FakeHub::default())
        .metadata_replies([Ok(metadata("Parsed title"))])
        .save_metadata_replies([Ok(())])
        .finalize_replies([Err(question(json!([
            { "answer": "a_newer_answer", "note_required": false },
        ])))])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize]));
    let err = run_answering(&hub, &dir, &Script::without_terminal(), None)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "finalize_refused");
}

#[tokio::test(start_paused = true)]
async fn without_a_terminal_or_an_answer_it_stops_for_the_researcher() {
    let dir = folder("");
    let hub = asked(FakeHub::default());

    let err = run_answering(&hub, &dir, &Script::without_terminal(), None)
        .await
        .unwrap_err();

    assert_eq!(err.code(), "confirmation_needed");
    assert_eq!(Exit::from(&err), Exit::Usage);
    assert!(answers_sent(&hub).is_empty());
    let text = err.to_string();
    assert!(
        text.starts_with(
            "Hub thinks this paper may duplicate your paper \"Seasonal drift of freshwater \
             lenses\" (version 1), and asks which it is before it finalizes (confirmation_needed)."
        ),
        "{text}"
    );
    assert!(text.contains("answers: new-version, different-work (with --duplicate-note)"));
    assert!(text.contains(&format!("--duplicate-work {}", WORK.0)));
    let json = err.json();
    let error = &json["error"];
    assert_eq!(error["code"], "confirmation_needed");
    assert_eq!(error["reason"], "integrity_response_required");
    assert_eq!(error["finding_id"], FINDING.to_string());
    assert_eq!(error["match"]["work"]["id"], WORK.0.to_string());
    assert_eq!(error["allowed_answers"][1]["note_required"], true);
    assert_eq!(
        error["answer_with"],
        format!(
            "--answer-duplicate <new-version|different-work> --duplicate-work {}",
            WORK.0
        )
    );
    assert_eq!(error["review_url"], status(ReadyToFinalize).review_url);
    assert_eq!(
        (&error["who"], &error["retry"]),
        (&"researcher".into(), &false.into())
    );
    assert!(
        error["next"]
            .as_str()
            .unwrap()
            .ends_with("Or the researcher answers it on Hub, at review_url.")
    );
    // The folder keeps the submission for the run with the answer.
    assert_eq!(pointer(&dir).submission, Some(SUBMISSION.0));
}

#[tokio::test(start_paused = true)]
async fn at_a_terminal_it_shows_the_match_and_asks() {
    use crate::ui::fake::Reply;
    let dir = folder("");
    let hub = asked(FakeHub::default()).answer_replies([Ok(answered(ReadyToFinalize, None))]);
    let ui = Script::new([
        ("Which is it?", Reply::Pick("It's a different work")),
        ("How it differs", Reply::Type("A methods note.")),
    ]);

    let outcome = run_answering(&hub, &dir, &ui, None).await.unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
    let transcript = ui.transcript();
    assert!(transcript.contains(
        &"Hub thinks this paper may duplicate your paper \"Seasonal drift of freshwater lenses\" \
          (version 1)."
            .to_owned()
    ));
    assert!(transcript.contains(&format!(
        "The matching paper: https://hub.valency.io/works/{}/manage",
        WORK.0
    )));
    assert_eq!(
        answers_sent(&hub)[0].note.as_deref(),
        Some("A methods note.")
    );
}

#[tokio::test(start_paused = true)]
async fn at_a_terminal_a_new_version_is_confirmed_and_hub_is_the_way_out() {
    use crate::ui::fake::Reply;
    // Declining the new version leaves the answer to Hub, with nothing sent.
    let dir = folder("");
    let hub = asked(FakeHub::default());
    let ui = Script::new([
        ("Which is it?", Reply::Pick("It's a new version")),
        (
            "Make this submission a new version of your paper",
            Reply::No,
        ),
    ]);
    let err = run_answering(&hub, &dir, &ui, None).await.unwrap_err();
    assert_eq!(err.code(), "finalize_refused");
    assert!(
        err.next()
            .step
            .contains("answer its question about the matching paper"),
        "{}",
        err.next().step
    );
    assert!(answers_sent(&hub).is_empty());

    let dir = folder("");
    let hub = asked(FakeHub::default());
    let ui = Script::new([("Which is it?", Reply::Pick("Answer it on Hub instead"))]);
    let err = run_answering(&hub, &dir, &ui, None).await.unwrap_err();
    assert_eq!(err.code(), "finalize_refused");
    assert!(answers_sent(&hub).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_request_for_the_work_leaves_finalize_waiting_on_valency() {
    let dir = folder("");
    let waiting = fake::api_error_body(
        422,
        json!({ "error": {
            "code": "finalize_refused",
            "message": "Hub can't finalize this submission while a request to Valency staff for the matching work stands.",
            "reason": "integrity_response_required",
            "notice_status": "work_requested",
            "finding_id": FINDING,
            "allowed_answers": [{ "answer": "different_work", "note_required": true }],
            "match": { "relationship": "other_work", "work": {
                "id": WORK.0, "title": "Seasonal drift", "state": "PUBLISHED",
                "valency_identifier": "W_7h3pd2qa", "version_number": 1,
            }},
        }}),
    );
    let hub = creates(FakeHub::default())
        .metadata_replies([Ok(metadata("Parsed title"))])
        .save_metadata_replies([Ok(())])
        .finalize_replies([
            Err(question(json!([
                { "answer": "different_work", "note_required": true },
                { "answer": "request_work", "note_required": false },
            ]))),
            Err(waiting),
        ])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize]))
        .answer_replies([Ok(crate::hub::Answered {
            requested: true,
            version_of: None,
            submission: status(ReadyToFinalize),
        })]);

    let err = run_answering(
        &hub,
        &dir,
        &Script::without_terminal(),
        answering(QuestionAnswer::RequestWork, WORK, None),
    )
    .await
    .unwrap_err();

    assert_eq!(answers_sent(&hub).len(), 1);
    assert_eq!(err.code(), "finalize_refused");
    assert!(
        err.next()
            .step
            .starts_with("You asked Valency for the matching paper")
    );
}

#[tokio::test(start_paused = true)]
async fn a_new_version_continuity_fails_is_reported_as_failed() {
    let dir = folder("");
    let mut failed = status(Failed);
    failed.failure = Some(crate::hub::Failure {
        code: "version_bounds_exceeded".into(),
        disposition: Disposition::Rejected,
    });
    let hub = asked(FakeHub::default()).answer_replies([Ok(crate::hub::Answered {
        requested: false,
        version_of: Some(WORK),
        submission: failed,
    })]);

    let outcome = run_answering(
        &hub,
        &dir,
        &Script::without_terminal(),
        answering(QuestionAnswer::NewVersion, WORK, None),
    )
    .await
    .unwrap();

    assert!(matches!(outcome, Outcome::Failed { .. }), "{outcome:?}");
    assert_eq!(
        calls_named(&hub, |c| matches!(c, Call::Finalize(_))).len(),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn esc_at_the_questions_prompts_leaves_the_answer_to_hub() {
    use crate::ui::fake::Reply;
    for replies in [
        vec![("Which is it?", Reply::Cancel)],
        vec![
            ("Which is it?", Reply::Pick("It's a different work")),
            ("How it differs", Reply::Cancel),
        ],
    ] {
        let dir = folder("");
        let hub = asked(FakeHub::default());
        let ui = Script::new(replies);
        let err = run_answering(&hub, &dir, &ui, None).await.unwrap_err();
        assert_eq!(err.code(), "finalize_refused");
        assert!(answers_sent(&hub).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn an_answer_hub_refuses_as_moved_on_reads_where_the_submission_stands() {
    let dir = folder("");
    let hub = creates(FakeHub::default())
        .metadata_replies([Ok(metadata("Parsed title"))])
        .save_metadata_replies([Ok(())])
        .finalize_replies([Err(own_question())])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize, Finalized]))
        .answer_replies([Err(fake::api_error(409, "conflict"))]);

    let outcome = run_answering(
        &hub,
        &dir,
        &Script::without_terminal(),
        answering(QuestionAnswer::DifferentWork, WORK, Some("A note.")),
    )
    .await
    .unwrap();

    assert!(matches!(outcome, Outcome::Finalized { .. }), "{outcome:?}");
}

async fn run_choosing(
    hub: &FakeHub,
    dir: &TempDir,
    ui: &Script,
    paper: Choice,
) -> Result<Outcome, CliError> {
    submit(
        hub,
        dir.path(),
        ui,
        std::future::pending(),
        None,
        SubmitOptions {
            paper: Some(paper),
            ..Default::default()
        },
    )
    .await
}

fn with_built_pdf(hub: &str) -> TempDir {
    let dir = folder(hub);
    fs::create_dir(dir.path().join("out")).unwrap();
    fs::write(dir.path().join("out/paper.pdf"), "%PDF-1.7 built").unwrap();
    dir
}

fn pdf_sha(dir: &TempDir) -> Sha256 {
    let (packed, _) = crate::paper::pack(
        dir.path(),
        Some(Choice::Pdf("out/paper.pdf".into())),
        &valency_toml::read(&dir.path().join("valency.toml")).unwrap(),
    )
    .unwrap();
    packed.sha256
}

fn unknown_field(path: &str) -> HubError {
    fake::api_error_body(
        422,
        json!({ "error": {
            "code": "request_invalid",
            "message": "Hub couldn't accept that request. Each error names the field.",
            "errors": [{ "path": path, "code": "extra_forbidden",
                         "message": "Extra inputs are not permitted" }],
        }}),
    )
}

#[tokio::test(start_paused = true)]
async fn tex_sends_the_folder_and_names_the_main_file() {
    let dir = folder("");
    fs::write(
        dir.path().join("sections/thesis.tex"),
        "\\documentclass{book}\\begin{document}",
    )
    .unwrap();
    let hub = finishes(creates(FakeHub::default())).submission_replies(states([
        AwaitingUpload,
        ReadyToFinalize,
        Finalized,
    ]));

    let outcome = run_choosing(
        &hub,
        &dir,
        &Script::default(),
        Choice::Tex("./sections/thesis.tex".into()),
    )
    .await
    .unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
    let body = &hub.created()[0];
    assert_eq!(body["declared_format"], "latex");
    assert_eq!(body["main_file"], "sections/thesis.tex");
    assert_eq!(body["file"]["sha256"], sha(&dir).to_string());
}

#[tokio::test(start_paused = true)]
async fn pdf_sends_only_the_pdf_and_declares_it() {
    let dir = with_built_pdf("");
    let hub = finishes(creates(FakeHub::default())).submission_replies(states([
        AwaitingUpload,
        ReadyToFinalize,
        Finalized,
    ]));

    run_choosing(
        &hub,
        &dir,
        &Script::default(),
        Choice::Pdf("out/paper.pdf".into()),
    )
    .await
    .unwrap();

    let body = &hub.created()[0];
    assert_eq!(body["declared_format"], "pdf");
    assert_eq!(body.get("main_file"), None);
    assert_eq!(body["file"]["sha256"], pdf_sha(&dir).to_string());
    assert_eq!(body["file"]["manifest"][0]["path"], "paper.pdf", "{body}");
    assert_eq!(body["file"]["manifest"].as_array().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn valency_toml_chooses_when_no_flag_does_and_the_flag_wins() {
    let choosing_pdf = || {
        let dir = with_built_pdf("");
        let toml = dir.path().join("valency.toml");
        let text = fs::read_to_string(&toml).unwrap().replacen(
            "schema_version = 1\n",
            "schema_version = 1\npdf = \"out/paper.pdf\"\n",
            1,
        );
        fs::write(&toml, text).unwrap();
        dir
    };
    let finishing = || {
        finishes(creates(FakeHub::default())).submission_replies(states([
            AwaitingUpload,
            ReadyToFinalize,
            Finalized,
        ]))
    };

    let dir = choosing_pdf();
    let hub = finishing();
    run(&hub, &dir, &Script::default()).await.unwrap();
    assert_eq!(hub.created()[0]["declared_format"], "pdf");

    let dir = choosing_pdf();
    let hub = finishing();
    run_choosing(
        &hub,
        &dir,
        &Script::default(),
        Choice::Tex("main.tex".into()),
    )
    .await
    .unwrap();
    assert_eq!(hub.created()[0]["declared_format"], "latex");
    assert_eq!(hub.created()[0]["main_file"], "main.tex");
}

#[tokio::test]
async fn a_file_that_cant_be_the_paper_stops_before_hub_is_asked_anything() {
    let dir = folder("");
    let hub = FakeHub::default();

    let err = run_choosing(
        &hub,
        &dir,
        &Script::default(),
        Choice::Tex("sections/intro.tex".into()),
    )
    .await
    .unwrap_err();

    assert_eq!(err.code(), "paper_file_invalid");
    assert_eq!(Exit::from(&err), Exit::Usage);
    assert!(hub.calls().is_empty());
}

#[tokio::test]
async fn tex_against_a_hub_without_main_file_stops_and_sends_nothing() {
    let dir = folder("");
    fs::write(
        dir.path().join("sections/thesis.tex"),
        "\\documentclass{book}\\begin{document}",
    )
    .unwrap();
    let hub = FakeHub::default()
        .check_replies([Ok(())])
        .create_replies([Err(unknown_field("main_file"))]);

    let err = run_choosing(
        &hub,
        &dir,
        &Script::default(),
        Choice::Tex("sections/thesis.tex".into()),
    )
    .await
    .unwrap_err();

    assert_eq!(err.code(), "main_file_unsupported");
    assert_eq!(
        err.to_string(),
        "This Hub can't take sections/thesis.tex as the LaTeX main file (main_file_unsupported), \
         so nothing was sent. It would pick the main file itself."
    );
    assert_eq!(err.next().who, crate::next::Who::Researcher);
    assert_eq!(
        calls_named(&hub, |c| matches!(
            c,
            Call::Create { .. } | Call::Upload { .. }
        ))
        .len(),
        1
    );
    assert_eq!(pointer(&dir), HubPointer::default());
}

#[tokio::test(start_paused = true)]
async fn pdf_against_a_hub_without_declared_format_sends_the_pdf_alone_without_it() {
    let dir = with_built_pdf("");
    let hub = finishes(FakeHub::default())
        .check_replies([Ok(())])
        .create_replies([Err(unknown_field("declared_format")), Ok(created())])
        .upload_replies([Ok(())])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize, Finalized]));

    let outcome = run_choosing(
        &hub,
        &dir,
        &Script::default(),
        Choice::Pdf("out/paper.pdf".into()),
    )
    .await
    .unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
    let bodies = hub.created();
    assert_eq!(bodies[0]["declared_format"], "pdf");
    assert_eq!(bodies[1].get("declared_format"), None);
    assert_eq!(bodies[1]["file"], bodies[0]["file"]);
}

#[tokio::test(start_paused = true)]
async fn switching_from_the_folder_to_its_pdf_asks_for_a_new_version() {
    let dir = with_built_pdf(&work_pointer());
    let folder_sha = sha(&dir);
    let hub = finishes(creates(FakeHub::default()))
        .work_replies([Ok(work(Some(folder_sha)))])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize, Finalized]));
    let ui = Script::answering([true]);

    run_choosing(&hub, &dir, &ui, Choice::Pdf("out/paper.pdf".into()))
        .await
        .unwrap();

    assert_eq!(
        *ui.asked.borrow(),
        [
            "This folder changed since \"Ocean heat uptake since 2005\" was last submitted. \
             Submit it as a new version of \"Ocean heat uptake since 2005\"?"
        ]
    );
    assert_eq!(
        hub.created()[0]["file"]["sha256"],
        pdf_sha(&dir).to_string()
    );
}

#[tokio::test]
async fn the_same_pdf_again_changes_nothing() {
    let dir = with_built_pdf(&work_pointer());
    let hub = FakeHub::default().work_replies([Ok(work(Some(pdf_sha(&dir))))]);

    let outcome = run_choosing(
        &hub,
        &dir,
        &Script::default(),
        Choice::Pdf("out/paper.pdf".into()),
    )
    .await
    .unwrap();

    assert!(matches!(outcome, Outcome::Unchanged { .. }), "{outcome:?}");
    assert_eq!(hub.calls(), [Call::Work(WORK)]);
}

#[tokio::test(start_paused = true)]
async fn continuing_an_earlier_submission_says_a_choice_may_not_apply_to_it() {
    let lines_for = |paper: Option<Choice>| async move {
        let dir = folder(&submission_pointer());
        let hub = finishes(FakeHub::default())
            .check_replies([Ok(())])
            .submission_replies(states([ReadyToFinalize, Finalized]));
        let ui = Script::answering([true]);
        submit(
            &hub,
            dir.path(),
            &ui,
            std::future::pending(),
            None,
            SubmitOptions {
                paper,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        ui.lines.borrow().clone()
    };
    let note = |named: &str| {
        format!(
            "Submission 00000000 keeps the files and the paper file it was uploaded with. If \
             that wasn't {named}, discard it on Hub, then run submit again to send this choice."
        )
    };

    let with = lines_for(Some(Choice::Tex("main.tex".into()))).await;
    assert!(with.contains(&note("--tex main.tex")), "{with:?}");
    let without = lines_for(None).await;
    assert!(
        !without.iter().any(|l| l.contains("keeps the files")),
        "{without:?}"
    );
}

fn with_notes(dir: &TempDir, notes: &str) {
    let toml = dir.path().join("valency.toml");
    let answers = fs::read_to_string(&toml).unwrap();
    fs::write(&toml, format!("version_notes = \"{notes}\"\n{answers}")).unwrap();
}

async fn with_note(hub: &FakeHub, dir: &TempDir, note: &str) -> Result<Outcome, CliError> {
    submit(
        hub,
        dir.path(),
        &Script::answering([true]),
        std::future::pending(),
        None,
        SubmitOptions {
            version_note: Some(note.to_owned()),
            ..Default::default()
        },
    )
    .await
}

fn saved_notes(hub: &FakeHub) -> Value {
    let Call::SaveMetadata { metadata, .. } =
        calls_named(hub, |c| matches!(c, Call::SaveMetadata { .. })).remove(0)
    else {
        unreachable!()
    };
    metadata["version_notes"].clone()
}

#[tokio::test(start_paused = true)]
async fn version_note_flag_wins_over_valency_toml_and_leaves_the_file_as_it_is() {
    let dir = folder(&work_pointer());
    with_notes(&dir, "From the file.");
    let hub = finishes(creates(FakeHub::default()))
        .work_replies([Ok(work(Some(Sha256::from_hex(&"b".repeat(64)).unwrap())))])
        .submission_replies(states([AwaitingUpload, ReadyToFinalize, Finalized]));

    let outcome = with_note(&hub, &dir, "  Adds the 2025 floats.\n")
        .await
        .unwrap();

    assert_eq!(outcome, finalized(FinalizedBy::ThisRun));
    assert_eq!(saved_notes(&hub), "Adds the 2025 floats.");
    let answers = valency_toml::read(&dir.path().join("valency.toml")).unwrap();
    assert_eq!(answers.version_notes.as_deref(), Some("From the file."));
}

#[tokio::test(start_paused = true)]
async fn version_note_flag_goes_with_a_first_version_too() {
    let dir = folder("");
    let hub = finishes(creates(FakeHub::default())).submission_replies(states([
        AwaitingUpload,
        ReadyToFinalize,
        Finalized,
    ]));

    with_note(&hub, &dir, "First draft for comments.")
        .await
        .unwrap();

    assert_eq!(hub.calls()[0], Call::Check(None));
    assert_eq!(saved_notes(&hub), "First draft for comments.");
}

#[tokio::test]
async fn version_note_flag_empty_or_over_hubs_limit_is_refused_before_hub_is_asked() {
    let at_limit = "é".repeat(NOTE_MAX_CHARS);
    assert_eq!(
        with_version_note(answers_fixture(), Some(&at_limit))
            .unwrap()
            .version_notes,
        Some(at_limit.clone())
    );
    for (note, problem) in [
        (" \n\t".to_owned(), "--version-note is empty."),
        (
            format!("{at_limit}é"),
            "--version-note is 2001 characters; Hub keeps at most 2000.",
        ),
    ] {
        let dir = folder(&work_pointer());
        let hub = FakeHub::default();

        let err = with_note(&hub, &dir, &note).await.unwrap_err();

        assert_eq!(err.code(), "answers_invalid");
        assert_eq!(Exit::from(&err), Exit::Error);
        let message = err.to_string();
        assert!(
            message
                .starts_with("Couldn't read the answers from --version-note (answers_invalid): "),
            "{message}"
        );
        assert!(message.contains(problem), "{message}");
        assert!(hub.calls().is_empty(), "{:?}", hub.calls());
    }
}

fn answers_fixture() -> Answers {
    toml::from_str(include_str!("../../../tests/fixtures/answers/example.toml")).unwrap()
}

mod review_choice {
    use super::*;
    use crate::answers::ReviewChoice;
    use crate::hub::ReviewReceipt;

    fn choosing(choice: ReviewChoice, hub: &str) -> TempDir {
        let dir = folder(hub);
        let toml = dir.path().join("valency.toml");
        let text = fs::read_to_string(&toml).unwrap().replacen(
            "schema_version = 1\n",
            &format!("schema_version = 1\nreview_choice = \"{}\"\n", choice.key()),
            1,
        );
        fs::write(toml, text).unwrap();
        dir
    }

    fn saves(hub: FakeHub) -> FakeHub {
        creates(hub)
            .metadata_replies([Ok(metadata("Parsed title"))])
            .save_metadata_replies([Ok(())])
    }

    fn sent(hub: &FakeHub) -> Vec<Call> {
        calls_named(hub, |c| {
            matches!(
                c,
                Call::SaveMetadata { .. } | Call::ReviewChoice { .. } | Call::Finalize(_)
            )
        })
        .into_iter()
        .map(|c| match c {
            Call::SaveMetadata { id, .. } => Call::SaveMetadata {
                id,
                etag: Etag(String::new()),
                metadata: Value::Null,
            },
            other => other,
        })
        .collect()
    }

    fn saved_then(choice: ReviewChoice, finalized: bool) -> Vec<Call> {
        let mut calls = vec![
            Call::SaveMetadata {
                id: SUBMISSION,
                etag: Etag(String::new()),
                metadata: Value::Null,
            },
            Call::ReviewChoice {
                id: SUBMISSION,
                choice,
            },
        ];
        if finalized {
            calls.push(Call::Finalize(SUBMISSION));
        }
        calls
    }

    #[tokio::test(start_paused = true)]
    async fn each_choice_is_sent_after_the_save_and_hubs_receipt_is_reported() {
        for choice in ReviewChoice::ALL {
            let dir = choosing(choice, "");
            let receipt = ReviewReceipt {
                review_request_id: Some(Uuid::from_u128(0x4e7)),
                ..fake::receipt(choice)
            };
            let hub = saves(FakeHub::default())
                .review_choice_replies([Ok(receipt)])
                .finalize_replies([Ok(status(Finalized))])
                .submission_replies(states([AwaitingUpload, ReadyToFinalize]));
            let ui = Script::default();

            let outcome = run(&hub, &dir, &ui).await.unwrap();

            assert_eq!(sent(&hub), saved_then(choice, true), "{choice:?}");
            let Outcome::Finalized { review, by, .. } = &outcome else {
                panic!("{outcome:?}");
            };
            assert_eq!(
                (*review, *by),
                (
                    ReviewSent::Saved {
                        receipt,
                        source: ChoiceSource::ValencyToml
                    },
                    FinalizedBy::ThisRun
                )
            );
            let (review, doi) = choice.review_and_doi();
            assert_eq!(
                outcome.json()["review_choice"],
                json!({ "review_requested": review, "doi_requested": doi,
                        "review_request_id": Uuid::from_u128(0x4e7), "source": "valency_toml" })
            );
            let lines = outcome.lines();
            let on_its_way = "Valency's review is on its way. Check or wait with: valency reviews status --wait 20m";
            let expected = match choice {
                ReviewChoice::ReviewAndDoi => vec![
                    "Valency review requested on the upload.",
                    "DOI preference saved on the upload. Confirm it when you publish on Hub.",
                    on_its_way,
                ],
                ReviewChoice::ReviewOnly => vec![
                    "Valency review requested on the upload.",
                    "No DOI preference saved on the upload.",
                    on_its_way,
                ],
                ReviewChoice::Neither => vec![
                    "No Valency review requested on the upload.",
                    "No DOI preference saved on the upload.",
                ],
            };
            assert_eq!(lines[1..], expected, "{choice:?}");
            assert!(!ui.transcript().contains(&NO_REVIEW_CHOICE.to_owned()));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_receipt_is_hubs_when_it_differs_from_the_choice() {
        let dir = choosing(ReviewChoice::Neither, "");
        let hub = saves(FakeHub::default())
            .review_choice_replies([Ok(fake::receipt(ReviewChoice::ReviewOnly))])
            .finalize_replies([Ok(status(Finalized))])
            .submission_replies(states([AwaitingUpload, ReadyToFinalize]));

        let outcome = run(&hub, &dir, &Script::default()).await.unwrap();

        assert_eq!(
            outcome.lines()[1],
            "Valency review requested on the upload."
        );
        assert_eq!(
            outcome.json()["review_choice"]["review_requested"],
            json!(true)
        );
    }

    fn limit_reached() -> HubError {
        fake::api_error_body(
            422,
            json!({ "error": {
                "code": "review_limit_reached",
                "message": "The weekly limit on Valency reviews is reached. `next_review_at` says when you can ask again. You can submit without one.",
                "next_review_at": "2026-12-14T09:30:00Z",
            }}),
        )
    }

    #[tokio::test(start_paused = true)]
    async fn the_weekly_limit_stops_before_finalize_and_keeps_the_upload() {
        let dir = choosing(ReviewChoice::ReviewAndDoi, "");
        let hub = saves(FakeHub::default())
            .review_choice_replies([Err(limit_reached())])
            .submission_replies(states([AwaitingUpload, ReadyToFinalize]));

        let err = run(&hub, &dir, &Script::default()).await.unwrap_err();

        assert_eq!(sent(&hub), saved_then(ReviewChoice::ReviewAndDoi, false));
        assert_eq!(err.code(), "review_limit_reached");
        assert_eq!(Exit::from(&err), Exit::Error);
        let url = status(ReadyToFinalize).review_url;
        let json = err.json();
        assert_eq!(json["error"]["next_review_at"], "2026-12-14T09:30:00Z");
        assert_eq!(json["error"]["review_url"], url);
        assert_eq!(
            (&json["error"]["who"], &json["error"]["retry"]),
            (&json!("researcher"), &json!(false))
        );
        let next = json["error"]["next"].as_str().unwrap();
        assert!(next.contains("after next_review_at"), "{next}");
        assert!(
            next.contains("run it now with --review-choice neither"),
            "{next}"
        );
        assert!(!next.contains("valency.toml and run"), "{next}");
        let text = err.to_string();
        assert!(
            text.contains("next_review_at: 2026-12-14T09:30:00Z"),
            "{text}"
        );
        assert!(text.ends_with(&url), "{text}");
        assert_eq!(pointer(&dir).submission, Some(SUBMISSION.0));
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_reply_stops_for_a_rerun_that_sends_it_again_to_the_same_upload() {
        let dir = choosing(ReviewChoice::ReviewAndDoi, "");
        let hub = saves(FakeHub::default())
            .review_choice_replies([
                Err(HubError::Network("operation timed out".into())),
                Ok(fake::receipt(ReviewChoice::ReviewAndDoi)),
            ])
            .finalize_replies([Ok(status(Finalized))])
            .submission_replies(states([AwaitingUpload, ReadyToFinalize]));

        let first = run(&hub, &dir, &Script::default()).await.unwrap();

        let url = status(ReadyToFinalize).review_url;
        assert_eq!(
            first,
            Outcome::Stopped {
                review_url: Some(url.clone()),
                why: Stop::ReviewChoiceUnconfirmed
            }
        );
        assert_eq!(Exit::from(&first), Exit::Incomplete);
        assert_eq!(first.json()["reason"], "review_choice_unconfirmed");
        assert_eq!(first.json()["retry"], true);
        assert_eq!(pointer(&dir).submission, Some(SUBMISSION.0));
        assert!(calls_named(&hub, |c| matches!(c, Call::Finalize(_))).is_empty());

        let second = run(&hub, &dir, &Script::answering([true])).await.unwrap();

        assert!(
            matches!(
                second,
                Outcome::Finalized {
                    review: ReviewSent::Saved { .. },
                    ..
                }
            ),
            "{second:?}"
        );
        let put = Call::ReviewChoice {
            id: SUBMISSION,
            choice: ReviewChoice::ReviewAndDoi,
        };
        assert_eq!(
            calls_named(&hub, |c| matches!(c, Call::ReviewChoice { .. })),
            [put.clone(), put]
        );
        assert_eq!(
            calls_named(&hub, |c| matches!(c, Call::Finalize(_))).len(),
            1
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_404_on_an_upload_finalized_elsewhere_settles_and_says_the_choice_is_unconfirmed() {
        let dir = choosing(ReviewChoice::ReviewOnly, "");
        let hub = saves(FakeHub::default())
            .review_choice_replies([Err(fake::api_error(404, "not_found"))])
            .submission_replies(states([AwaitingUpload, ReadyToFinalize, Finalized]));

        let outcome = run(&hub, &dir, &Script::default()).await.unwrap();

        assert_eq!(sent(&hub), saved_then(ReviewChoice::ReviewOnly, false));
        let Outcome::Finalized { review, by, .. } = &outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(
            (*review, *by),
            (ReviewSent::FinalizedElsewhere, FinalizedBy::WizardAfterSave)
        );
        assert_eq!(Exit::from(&outcome), Exit::Ok);
        assert_eq!(outcome.json()["review_choice"], Value::Null);
        assert!(
            outcome
                .lines()
                .iter()
                .any(|l| l.starts_with("This run couldn't confirm the review and DOI choice")),
            "{:?}",
            outcome.lines()
        );
        assert_eq!(pointer(&dir).work, Some(WORK.0));
    }

    #[tokio::test(start_paused = true)]
    async fn a_404_on_an_open_upload_stops_before_finalize() {
        let dir = choosing(ReviewChoice::ReviewAndDoi, "");
        let no_route = HubError::unexpected(404, r#"{"detail":"Not Found"}"#);
        let hub = saves(FakeHub::default())
            .review_choice_replies([Err(no_route)])
            .submission_replies(states([AwaitingUpload, ReadyToFinalize]));

        let err = run(&hub, &dir, &Script::default()).await.unwrap_err();

        assert_eq!(err.code(), "review_choice_unavailable");
        assert_eq!(Exit::from(&err), Exit::Error);
        assert_eq!(
            err.json()["error"]["review_url"],
            status(ReadyToFinalize).review_url
        );
        assert!(calls_named(&hub, |c| matches!(c, Call::Finalize(_))).is_empty());
        assert_eq!(pointer(&dir).submission, Some(SUBMISSION.0));
    }

    #[tokio::test(start_paused = true)]
    async fn a_404_on_an_upload_still_processing_stops_before_finalize() {
        let dir = choosing(ReviewChoice::ReviewAndDoi, "");
        let hub = saves(FakeHub::default())
            .review_choice_replies([Err(fake::api_error(404, "not_found"))])
            .submission_replies(states([AwaitingUpload, ReadyToFinalize, Processing]));

        let err = run(&hub, &dir, &Script::default()).await.unwrap_err();

        assert_eq!(err.code(), "review_choice_unavailable");
        assert_eq!(
            calls_named(&hub, |c| matches!(c, Call::ReviewChoice { .. })).len(),
            1
        );
        assert!(calls_named(&hub, |c| matches!(c, Call::Finalize(_))).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_5xx_from_hub_on_the_choice_is_unconfirmed() {
        let dir = choosing(ReviewChoice::ReviewAndDoi, "");
        let hub = saves(FakeHub::default())
            .review_choice_replies([Err(fake::api_error(502, "bad_gateway"))])
            .submission_replies(states([AwaitingUpload, ReadyToFinalize]));

        let outcome = run(&hub, &dir, &Script::default()).await.unwrap();

        assert!(
            matches!(
                outcome,
                Outcome::Stopped {
                    why: Stop::ReviewChoiceUnconfirmed,
                    ..
                }
            ),
            "{outcome:?}"
        );
        assert!(calls_named(&hub, |c| matches!(c, Call::Finalize(_))).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_404_on_an_upload_gone_from_hub_is_the_missing_pointer() {
        let dir = choosing(ReviewChoice::ReviewAndDoi, "");
        let hub = saves(FakeHub::default())
            .review_choice_replies([Err(fake::api_error(404, "not_found"))])
            .submission_replies([
                Ok(status(AwaitingUpload)),
                Ok(status(ReadyToFinalize)),
                Err(fake::api_error(404, "not_found")),
            ]);

        let outcome = run(&hub, &dir, &Script::default()).await.unwrap();

        assert_eq!(outcome, Outcome::Gone(Gone::Submission(SUBMISSION)));
        assert_eq!(Exit::from(&outcome), Exit::Error);
        assert_eq!(outcome.json()["error"]["code"], "hub_pointer_not_found");
        assert!(calls_named(&hub, |c| matches!(c, Call::Finalize(_))).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn the_second_finalize_after_hubs_question_sends_no_second_choice() {
        let dir = choosing(ReviewChoice::ReviewAndDoi, "");
        let hub = asked(FakeHub::default())
            .review_choice_replies([Ok(fake::receipt(ReviewChoice::ReviewAndDoi))])
            .answer_replies([Ok(answered(ReadyToFinalize, None))]);

        let outcome = run_answering(
            &hub,
            &dir,
            &Script::without_terminal(),
            answering(QuestionAnswer::DifferentWork, WORK, Some("A methods note.")),
        )
        .await
        .unwrap();

        assert!(
            matches!(
                outcome,
                Outcome::Finalized {
                    review: ReviewSent::Saved { .. },
                    ..
                }
            ),
            "{outcome:?}"
        );
        assert_eq!(
            calls_named(&hub, |c| matches!(c, Call::ReviewChoice { .. })).len(),
            1
        );
        assert_eq!(
            calls_named(&hub, |c| matches!(c, Call::Finalize(_))).len(),
            2
        );
    }

    async fn run_asking(hub: &FakeHub, dir: &TempDir, ui: &Script) -> Result<Outcome, CliError> {
        submit(
            hub,
            dir.path(),
            ui,
            std::future::pending(),
            None,
            SubmitOptions {
                ask: true,
                ..Default::default()
            },
        )
        .await
    }

    const ASKED: &str = "? Valency review and DOI";

    fn asked_at(ui: &Script) -> Option<usize> {
        ui.transcript().iter().position(|l| l == ASKED)
    }

    fn choices_sent(hub: &FakeHub) -> Vec<Call> {
        calls_named(hub, |c| matches!(c, Call::ReviewChoice { .. }))
    }

    /// A folder with no review_choice, with a comment and Windows line endings to keep.
    fn unchosen(hub: &str) -> (TempDir, String) {
        let dir = folder(hub);
        let toml = dir.path().join("valency.toml");
        let text =
            format!("# my notes\n{}", fs::read_to_string(&toml).unwrap()).replace('\n', "\r\n");
        fs::write(&toml, &text).unwrap();
        (dir, text)
    }

    #[tokio::test(start_paused = true)]
    async fn with_no_choice_anywhere_a_new_paper_asks_once_before_the_upload_and_saves_it() {
        let (dir, before) = unchosen("");
        let hub = saves(FakeHub::default())
            .review_choice_replies([Ok(fake::receipt(ReviewChoice::ReviewOnly))])
            .finalize_replies([Ok(status(Finalized))])
            .submission_replies(states([AwaitingUpload, ReadyToFinalize]));
        let ui = Script::new([(
            "Valency review and DOI",
            Reply::Pick("Request a Valency review only"),
        )]);

        let outcome = run_asking(&hub, &dir, &ui).await.unwrap();

        let lines = ui.transcript();
        let asked = asked_at(&ui).expect("asked");
        let uploading = lines
            .iter()
            .position(|l| l.starts_with("Uploading"))
            .unwrap();
        assert!(asked < uploading, "{lines:#?}");
        assert_eq!(lines.iter().filter(|l| *l == ASKED).count(), 1);
        assert!(!lines.contains(&NO_REVIEW_CHOICE.to_owned()), "{lines:#?}");
        assert_eq!(
            choices_sent(&hub),
            [Call::ReviewChoice {
                id: SUBMISSION,
                choice: ReviewChoice::ReviewOnly
            }]
        );
        assert!(
            matches!(
                outcome,
                Outcome::Finalized {
                    review: ReviewSent::Saved {
                        source: ChoiceSource::Prompt,
                        ..
                    },
                    ..
                }
            ),
            "{outcome:?}"
        );
        assert_eq!(outcome.json()["review_choice"]["source"], "prompt");
        let after = fs::read_to_string(dir.path().join("valency.toml")).unwrap();
        let attested = "attested = true                         # \"I am an author of this work and have the right to submit it\"\r\n";
        let expected = before.replacen(
            attested,
            &format!("{attested}review_choice = \"review_only\"\r\n"),
            1,
        );
        assert_eq!(&after[..expected.len()], expected, "{after}");
        assert_eq!(
            valency_toml::read(&dir.path().join("valency.toml"))
                .unwrap()
                .review_choice,
            Some(ReviewChoice::ReviewOnly)
        );

        // The next run, a new version, reads the saved choice and doesn't ask.
        fs::write(
            dir.path().join("main.tex"),
            "\\documentclass{article}\n% v2\n",
        )
        .unwrap();
        let hub = saves(FakeHub::default())
            .work_replies([Ok(work(None))])
            .review_choice_replies([Ok(fake::receipt(ReviewChoice::ReviewOnly))])
            .finalize_replies([Ok(status(Finalized))])
            .submission_replies(states([AwaitingUpload, ReadyToFinalize]));
        let ui = Script::answering([true]);

        let outcome = run_asking(&hub, &dir, &ui).await.unwrap();

        assert_eq!(asked_at(&ui), None);
        assert!(
            matches!(
                outcome,
                Outcome::Finalized {
                    review: ReviewSent::Saved {
                        source: ChoiceSource::ValencyToml,
                        ..
                    },
                    ..
                }
            ),
            "{outcome:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_resumed_upload_asks_before_the_save() {
        let (dir, _) = unchosen(&submission_pointer());
        let hub = FakeHub::default()
            .metadata_replies([Ok(metadata("Parsed title"))])
            .save_metadata_replies([Ok(())])
            .review_choice_replies([Ok(fake::receipt(ReviewChoice::ReviewAndDoi))])
            .finalize_replies([Ok(status(Finalized))])
            .submission_replies(states([ReadyToFinalize]));
        let ui = Script::new([("Valency review and DOI", Reply::Enter)]).with_answers([true]);

        let outcome = run_asking(&hub, &dir, &ui).await.unwrap();

        let lines = ui.transcript();
        let saved = lines
            .iter()
            .position(|l| l == "Saved your answers")
            .unwrap();
        assert!(asked_at(&ui).expect("asked") < saved, "{lines:#?}");
        assert_eq!(
            choices_sent(&hub),
            [Call::ReviewChoice {
                id: SUBMISSION,
                choice: ReviewChoice::ReviewAndDoi
            }]
        );
        assert!(matches!(outcome, Outcome::Finalized { .. }), "{outcome:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn esc_or_ctrl_c_at_the_prompt_stops_before_anything_is_sent_or_written() {
        let (dir, before) = unchosen("");
        let hub = FakeHub::default().check_replies([Ok(())]);
        let ui = Script::new([("Valency review and DOI", Reply::Cancel)]);

        let outcome = run_asking(&hub, &dir, &ui).await.unwrap();

        assert_eq!(
            outcome,
            Outcome::Stopped {
                review_url: None,
                why: Stop::Interrupted
            }
        );
        assert_eq!(Exit::from(&outcome), Exit::Incomplete);
        assert!(calls_named(&hub, |c| matches!(c, Call::Create { .. })).is_empty());
        assert_eq!(
            fs::read_to_string(dir.path().join("valency.toml")).unwrap(),
            before
        );
    }

    #[tokio::test(start_paused = true)]
    async fn no_prompt_with_yes_or_json_or_without_a_terminal() {
        // --yes or --json, or stdout not a terminal: the run isn't asked to ask.
        let not_asked = (false, Script::default());
        // stdin or stderr not a terminal.
        let no_terminal = (true, Script::without_terminal());
        for (ask, ui) in [not_asked, no_terminal] {
            let (dir, before) = unchosen("");
            let hub = finishes(creates(FakeHub::default()))
                .submission_replies(states([AwaitingUpload, ReadyToFinalize]));

            let outcome = submit(
                &hub,
                dir.path(),
                &ui,
                std::future::pending(),
                None,
                SubmitOptions {
                    ask,
                    ..Default::default()
                },
            )
            .await
            .unwrap();

            assert!(matches!(outcome, Outcome::Finalized { .. }), "{outcome:?}");
            assert_eq!(asked_at(&ui), None);
            assert!(ui.transcript().contains(&NO_REVIEW_CHOICE.to_owned()));
            assert!(choices_sent(&hub).is_empty());
            let after = fs::read_to_string(dir.path().join("valency.toml")).unwrap();
            assert!(after.starts_with(&before) && !after.contains("review_choice"));
        }
    }

    #[tokio::test]
    async fn no_prompt_for_a_run_that_finds_it_finalized_or_unchanged() {
        let (dir, _) = unchosen(&submission_pointer());
        let hub = FakeHub::default().submission_replies(states([Finalized]));
        let ui = Script::default();
        run_asking(&hub, &dir, &ui).await.unwrap();
        assert_eq!(asked_at(&ui), None);

        let (dir, _) = unchosen(&work_pointer());
        let hub = FakeHub::default().work_replies([Ok(work(Some(sha(&dir))))]);
        let ui = Script::default();
        let outcome = run_asking(&hub, &dir, &ui).await.unwrap();
        assert!(matches!(outcome, Outcome::Unchanged { .. }), "{outcome:?}");
        assert_eq!(asked_at(&ui), None);
    }

    const FINALIZE_ANYWAY: &str = "Finalize now without a Valency review?";

    #[tokio::test(start_paused = true)]
    async fn at_the_weekly_limit_yes_finalizes_without_a_second_choice() {
        let dir = choosing(ReviewChoice::ReviewAndDoi, "");
        let before = fs::read_to_string(dir.path().join("valency.toml")).unwrap();
        let hub = saves(FakeHub::default())
            .review_choice_replies([Err(limit_reached())])
            .finalize_replies([Ok(status(Finalized))])
            .submission_replies(states([AwaitingUpload, ReadyToFinalize]));
        let ui = Script::new([(FINALIZE_ANYWAY, Reply::Yes)]);

        let outcome = run_asking(&hub, &dir, &ui).await.unwrap();

        assert_eq!(sent(&hub), saved_then(ReviewChoice::ReviewAndDoi, true));
        let lines = ui.transcript();
        let refusal = lines
            .iter()
            .position(|l| l.contains("next_review_at: 2026-12-14T09:30:00Z"))
            .unwrap_or_else(|| panic!("{lines:#?}"));
        let question = lines
            .iter()
            .position(|l| *l == format!("? {FINALIZE_ANYWAY}"))
            .unwrap();
        assert!(refusal < question, "{lines:#?}");
        assert!(matches!(
            outcome,
            Outcome::Finalized {
                by: FinalizedBy::ThisRun,
                ..
            }
        ));
        assert_eq!(Exit::from(&outcome), Exit::Ok);
        assert!(
            outcome.lines()[1..]
                .iter()
                .any(|l| l.starts_with("Finalized without a Valency review: Hub's weekly limit")),
            "{:?}",
            outcome.lines()
        );
        let after = fs::read_to_string(dir.path().join("valency.toml")).unwrap();
        assert!(after.starts_with(&before), "{after}");
        assert!(!after[before.len()..].contains("review_choice"), "{after}");
    }

    #[tokio::test(start_paused = true)]
    async fn at_the_weekly_limit_no_stops_as_before() {
        let dir = choosing(ReviewChoice::ReviewOnly, "");
        let hub = saves(FakeHub::default())
            .review_choice_replies([Err(limit_reached())])
            .submission_replies(states([AwaitingUpload, ReadyToFinalize]));
        let ui = Script::new([(FINALIZE_ANYWAY, Reply::No)]);

        let err = run_asking(&hub, &dir, &ui).await.unwrap_err();

        assert_eq!(err.code(), "review_limit_reached");
        assert_eq!(Exit::from(&err), Exit::Error);
        assert!(calls_named(&hub, |c| matches!(c, Call::Finalize(_))).is_empty());
        assert_eq!(pointer(&dir).submission, Some(SUBMISSION.0));
    }

    #[tokio::test(start_paused = true)]
    async fn at_the_weekly_limit_without_a_terminal_it_stops_and_names_the_flag() {
        let dir = choosing(ReviewChoice::ReviewAndDoi, "");
        let hub = saves(FakeHub::default())
            .review_choice_replies([Err(limit_reached())])
            .submission_replies(states([AwaitingUpload, ReadyToFinalize]));

        let err = run_asking(&hub, &dir, &Script::without_terminal())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "review_limit_reached");
        assert_eq!(Exit::from(&err), Exit::Error);
        let next = err.json()["error"]["next"].as_str().unwrap().to_owned();
        assert!(next.contains("--review-choice neither"), "{next}");
        assert!(calls_named(&hub, |c| matches!(c, Call::Finalize(_))).is_empty());
    }

    #[tokio::test]
    async fn a_run_that_finds_it_finalized_or_unchanged_sends_no_choice() {
        let dir = choosing(ReviewChoice::ReviewAndDoi, &submission_pointer());
        let hub = FakeHub::default().submission_replies(states([Finalized]));
        let outcome = run(&hub, &dir, &Script::default()).await.unwrap();
        assert!(matches!(
            outcome,
            Outcome::Finalized {
                review: ReviewSent::NotSent,
                ..
            }
        ));

        let dir = choosing(ReviewChoice::ReviewAndDoi, &work_pointer());
        let hub = FakeHub::default().work_replies([Ok(work(Some(sha(&dir))))]);
        let outcome = run(&hub, &dir, &Script::default()).await.unwrap();
        assert!(matches!(outcome, Outcome::Unchanged { .. }), "{outcome:?}");

        assert!(calls_named(&hub, |c| matches!(c, Call::ReviewChoice { .. })).is_empty());
    }
}

mod prefer_pdf {
    use super::*;
    use crate::answers::StalePdf;

    fn built(toml_extra: &str) -> TempDir {
        let dir = folder("");
        fs::write(dir.path().join("main.pdf"), "%PDF-1.7 built").unwrap();
        let toml = dir.path().join("valency.toml");
        let text = fs::read_to_string(&toml).unwrap().replacen(
            "schema_version = 1\n",
            &format!("schema_version = 1\n{toml_extra}"),
            1,
        );
        fs::write(&toml, text).unwrap();
        dir
    }

    fn age(dir: &TempDir, path: &str, seconds_ago: u64) {
        let at = std::time::SystemTime::now() - Duration::from_secs(seconds_ago);
        fs::File::options()
            .write(true)
            .open(dir.path().join(path))
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    fn stale(toml_extra: &str) -> TempDir {
        let dir = built(toml_extra);
        age(&dir, "main.pdf", 3600);
        dir
    }

    fn finishing() -> FakeHub {
        finishes(creates(FakeHub::default()))
            .submission_replies(states([AwaitingUpload, ReadyToFinalize, Finalized]))
            .review_choice_replies([Ok(fake::receipt(ReviewChoice::Neither))])
    }

    async fn run_with(
        hub: &FakeHub,
        dir: &TempDir,
        ui: &Script,
        options: SubmitOptions,
    ) -> Result<Outcome, CliError> {
        submit(
            hub,
            dir.path(),
            ui,
            std::future::pending(),
            None,
            SubmitOptions {
                review_choice: options.review_choice.or(Some(ReviewChoice::Neither)),
                ..options
            },
        )
        .await
    }

    fn sent_files(hub: &FakeHub) -> Vec<String> {
        hub.created()[0]["file"]["manifest"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["path"].as_str().unwrap().to_owned())
            .collect()
    }

    fn saved(dir: &TempDir) -> (Option<String>, Option<String>) {
        valency_toml::read_paper(&dir.path().join("valency.toml")).unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn unattended_with_a_matching_pdf_and_no_choice_stops_before_anything_is_sent() {
        let dir = built("");
        let hub = FakeHub::default();

        let err = run_with(&hub, &dir, &Script::default(), SubmitOptions::default())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "paper_choice_needed");
        assert!(hub.calls().is_empty(), "{:?}", hub.calls());
        let text = err.to_string();
        assert!(
            text.contains("main.tex") && text.contains("main.pdf"),
            "{text}"
        );
        let next = err.next();
        assert_eq!(next.who, crate::next::Who::Researcher);
        assert!(!next.retry);
        assert!(
            next.step.contains("pdf or tex in valency.toml"),
            "{}",
            next.step
        );
        assert!(next.step.contains("--pdf"), "{}", next.step);
        let json = err.json();
        assert_eq!(
            json["error"]["candidates"],
            json!([{ "pdf": "main.pdf", "recommended": true }, { "tex": "main.tex" }])
        );
        assert_eq!(saved(&dir), (None, None));
    }

    #[tokio::test(start_paused = true)]
    async fn at_a_terminal_it_proposes_the_pdf_and_saves_the_answer() {
        let dir = built("");
        let hub = finishing();
        let ui = Script::new([("Which file is the paper?", Reply::Enter)]);

        run_with(
            &hub,
            &dir,
            &ui,
            SubmitOptions {
                ask: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let lines = ui.transcript();
        let asked = lines.iter().position(|l| l == "? Which file is the paper?");
        let asked = asked.expect("asked");
        assert!(
            lines[asked + 1].contains("Prefer submitting PDFs over LaTeX files where possible."),
            "{lines:?}"
        );
        assert_eq!(lines[asked + 2], "> main.pdf: this PDF alone");
        assert_eq!(saved(&dir), (Some("main.pdf".into()), None));
        assert_eq!(sent_files(&hub), ["main.pdf"]);
    }

    #[tokio::test(start_paused = true)]
    async fn at_a_terminal_the_researcher_can_keep_the_latex() {
        let dir = built("");
        let hub = finishing();
        let ui = Script::new([("Which file is the paper?", Reply::Pick("main.tex"))]);

        run_with(
            &hub,
            &dir,
            &ui,
            SubmitOptions {
                ask: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        assert_eq!(saved(&dir), (None, Some("main.tex".into())));
        assert!(sent_files(&hub).contains(&"main.tex".to_owned()));
        assert_eq!(hub.created()[0]["main_file"], "main.tex");
    }

    #[tokio::test(start_paused = true)]
    async fn a_folder_with_no_matching_pdf_is_sent_as_before() {
        let dir = folder("");
        let hub = finishing();
        run_with(&hub, &dir, &Script::default(), SubmitOptions::default())
            .await
            .unwrap();
        assert_eq!(hub.created()[0]["file"]["sha256"], sha(&dir).to_string());
    }

    #[tokio::test(start_paused = true)]
    async fn a_saved_or_flagged_choice_is_not_asked_again() {
        let dir = built("tex = \"main.tex\"\n");
        let hub = finishing();
        run_with(&hub, &dir, &Script::default(), SubmitOptions::default())
            .await
            .unwrap();
        assert!(sent_files(&hub).contains(&"main.tex".to_owned()));

        let dir = built("");
        let hub = finishing();
        run_with(
            &hub,
            &dir,
            &Script::default(),
            SubmitOptions {
                paper: Some(Choice::Pdf("main.pdf".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(sent_files(&hub), ["main.pdf"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_saved_pdf_older_than_the_source_stops_unattended_by_default() {
        let dir = stale("pdf = \"main.pdf\"\n");
        let hub = FakeHub::default();

        let err = run_with(&hub, &dir, &Script::default(), SubmitOptions::default())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "pdf_stale");
        assert!(hub.calls().is_empty());
        let text = err.to_string();
        assert!(text.contains("main.pdf is older than"), "{text}");
        assert!(err.next().step.contains("Rebuild"), "{}", err.next().step);
        assert!(err.next().step.contains("--tex"), "{}", err.next().step);
    }

    #[tokio::test(start_paused = true)]
    async fn stop_stops_even_at_a_terminal() {
        let dir = stale("pdf = \"main.pdf\"\nstale_pdf = \"stop\"\n");
        let err = run_with(
            &FakeHub::default(),
            &dir,
            &Script::default(),
            SubmitOptions {
                ask: true,
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "pdf_stale");
    }

    #[tokio::test(start_paused = true)]
    async fn latex_sends_the_folder_and_says_why_the_pdf_was_skipped() {
        let dir = stale("pdf = \"main.pdf\"\nstale_pdf = \"use_latex\"\n");
        let hub = finishing();
        let ui = Script::default();

        run_with(&hub, &dir, &ui, SubmitOptions::default())
            .await
            .unwrap();

        assert!(sent_files(&hub).contains(&"main.tex".to_owned()));
        assert_eq!(hub.created()[0].get("main_file"), None);
        let text = ui.transcript().join("\n");
        assert!(
            text.contains("Sending the LaTeX source, not main.pdf: it is older than"),
            "{text}"
        );
        assert_eq!(
            saved(&dir),
            (Some("main.pdf".into()), None),
            "the choice stays"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn pdf_sends_it_anyway_and_says_so() {
        let dir = stale("pdf = \"main.pdf\"\n");
        let hub = finishing();
        let ui = Script::default();

        run_with(
            &hub,
            &dir,
            &ui,
            SubmitOptions {
                stale_pdf: Some(StalePdf::Allow),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        assert_eq!(sent_files(&hub), ["main.pdf"]);
        assert!(
            ui.transcript()
                .join("\n")
                .contains("Sending main.pdf although it is older than"),
            "{:?}",
            ui.transcript()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn ask_at_a_terminal_lets_the_researcher_send_the_source() {
        let dir = stale("pdf = \"main.pdf\"\n");
        let hub = finishing();
        let ui = Script::new([("main.pdf is older than", Reply::Pick("Send the LaTeX"))]);

        run_with(
            &hub,
            &dir,
            &ui,
            SubmitOptions {
                ask: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        assert!(sent_files(&hub).contains(&"main.tex".to_owned()));
    }

    #[tokio::test(start_paused = true)]
    async fn the_flag_beats_valency_toml_which_beats_the_config_file() {
        let dir = stale("pdf = \"main.pdf\"\nstale_pdf = \"use_latex\"\n");
        let hub = finishing();
        run_with(
            &hub,
            &dir,
            &Script::default(),
            SubmitOptions {
                stale_pdf: Some(StalePdf::Allow),
                config_stale_pdf: Some(StalePdf::Stop),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(sent_files(&hub), ["main.pdf"]);

        let dir = stale("pdf = \"main.pdf\"\n");
        let err = run_with(
            &FakeHub::default(),
            &dir,
            &Script::default(),
            SubmitOptions {
                config_stale_pdf: Some(StalePdf::Stop),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "pdf_stale");
    }

    #[tokio::test(start_paused = true)]
    async fn an_explicit_pdf_flag_skips_the_stale_check() {
        let dir = stale("stale_pdf = \"stop\"\n");
        let hub = finishing();
        run_with(
            &hub,
            &dir,
            &Script::default(),
            SubmitOptions {
                paper: Some(Choice::Pdf("main.pdf".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(sent_files(&hub), ["main.pdf"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_pdf_chosen_at_the_prompt_is_checked_for_staleness() {
        let dir = stale("stale_pdf = \"use_latex\"\n");
        let hub = finishing();
        let ui = Script::new([("Which file is the paper?", Reply::Enter)]);
        run_with(
            &hub,
            &dir,
            &ui,
            SubmitOptions {
                ask: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(saved(&dir), (Some("main.pdf".into()), None));
        assert!(sent_files(&hub).contains(&"main.tex".to_owned()));
    }

    #[tokio::test(start_paused = true)]
    async fn esc_at_either_question_stops_before_anything_is_sent() {
        for (dir, question) in [
            (built(""), "Which file is the paper?"),
            (stale("pdf = \"main.pdf\"\n"), "main.pdf is older than"),
        ] {
            let hub = FakeHub::default();
            let ui = Script::new([(question, Reply::Cancel)]);

            let outcome = run_with(
                &hub,
                &dir,
                &ui,
                SubmitOptions {
                    ask: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();

            assert_eq!(
                outcome,
                Outcome::Stopped {
                    review_url: None,
                    why: Stop::Interrupted
                },
                "{question}"
            );
            assert!(hub.calls().is_empty(), "{question}: {:?}", hub.calls());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn latex_chosen_over_the_built_pdf_goes_to_a_hub_without_main_file() {
        let dir = built("tex = \"main.tex\"\n");
        let hub = finishes(FakeHub::default())
            .check_replies([Ok(())])
            .create_replies([Err(unknown_field("main_file")), Ok(created())])
            .upload_replies([Ok(())])
            .submission_replies(states([AwaitingUpload, ReadyToFinalize, Finalized]))
            .review_choice_replies([Ok(fake::receipt(ReviewChoice::Neither))]);

        run_with(&hub, &dir, &Script::default(), SubmitOptions::default())
            .await
            .unwrap();

        let created = hub.created();
        assert_eq!(created.len(), 2);
        assert_eq!(created[1].get("main_file"), None, "{}", created[1]);
        assert_eq!(created[1].get("declared_format"), None, "{}", created[1]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_stale_question_preselects_the_pdf() {
        let dir = stale("pdf = \"main.pdf\"\n");
        let hub = finishing();
        let ui = Script::new([("main.pdf is older than", Reply::Enter)]);

        run_with(
            &hub,
            &dir,
            &ui,
            SubmitOptions {
                ask: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        assert_eq!(sent_files(&hub), ["main.pdf"]);
    }

    #[tokio::test(start_paused = true)]
    async fn stop_to_rebuild_at_the_stale_question_sends_nothing() {
        let dir = stale("pdf = \"main.pdf\"\n");
        let hub = FakeHub::default();
        let ui = Script::new([("main.pdf is older than", Reply::Pick("Stop to rebuild"))]);

        let outcome = run_with(
            &hub,
            &dir,
            &ui,
            SubmitOptions {
                ask: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        assert!(matches!(outcome, Outcome::Stopped { .. }), "{outcome:?}");
        assert!(hub.calls().is_empty());
        assert!(
            ui.transcript().join("\n").contains("Rebuild main.pdf"),
            "{:?}",
            ui.transcript()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn another_file_takes_a_path_checked_like_pdf_and_saves_it() {
        let dir = built("");
        fs::create_dir(dir.path().join("drafts")).unwrap();
        fs::write(dir.path().join("drafts/v2.pdf"), "%PDF-1.7 v2").unwrap();
        let hub = finishing();
        let ui = Script::new([
            ("Which file is the paper?", Reply::Pick("Another file")),
            ("Path to the paper", Reply::Type("drafts/missing.pdf")),
            ("Path to the paper", Reply::Type("refs.bib")),
            ("Path to the paper", Reply::Type("drafts/v2.pdf")),
        ]);

        run_with(
            &hub,
            &dir,
            &ui,
            SubmitOptions {
                ask: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let text = ui.transcript().join("\n");
        assert!(text.contains("no such file"), "{text}");
        assert!(text.contains("a .pdf or a .tex file"), "{text}");
        assert_eq!(saved(&dir), (Some("drafts/v2.pdf".into()), None));
        assert_eq!(sent_files(&hub), ["v2.pdf"]);
    }

    #[tokio::test(start_paused = true)]
    async fn with_several_pdfs_the_first_is_preselected() {
        let dir = built("");
        fs::write(dir.path().join("slides.pdf"), "%PDF").unwrap();
        let hub = finishing();
        let ui = Script::new([("Which file is the paper?", Reply::Enter)]);

        run_with(
            &hub,
            &dir,
            &ui,
            SubmitOptions {
                ask: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let lines = ui.transcript();
        let asked = lines
            .iter()
            .position(|l| l == "? Which file is the paper?")
            .unwrap();
        assert_eq!(lines[asked + 2], "> main.pdf: this PDF alone");
        assert_eq!(saved(&dir), (Some("main.pdf".into()), None));
    }

    #[tokio::test(start_paused = true)]
    async fn unattended_with_several_pdfs_lists_them_all() {
        let dir = built("");
        fs::write(dir.path().join("slides.pdf"), "%PDF").unwrap();
        let err = run_with(
            &FakeHub::default(),
            &dir,
            &Script::default(),
            SubmitOptions::default(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "paper_choice_needed");
        assert_eq!(
            err.json()["error"]["candidates"],
            json!([{ "pdf": "main.pdf" }, { "pdf": "slides.pdf" }, { "tex": "main.tex" }])
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_pdf_only_folder_sends_its_one_pdf_and_asks_among_several() {
        let dir = folder("");
        fs::remove_file(dir.path().join("main.tex")).unwrap();
        fs::remove_file(dir.path().join("sections/intro.tex")).unwrap();
        fs::write(dir.path().join("paper.pdf"), "%PDF").unwrap();
        let hub = finishing();
        run_with(&hub, &dir, &Script::default(), SubmitOptions::default())
            .await
            .unwrap();
        assert!(sent_files(&hub).contains(&"paper.pdf".to_owned()));
        assert_eq!(saved(&dir), (None, None));
    }

    fn pdfs_only(names: &[&str]) -> TempDir {
        let dir = folder("");
        fs::remove_file(dir.path().join("main.tex")).unwrap();
        fs::remove_file(dir.path().join("sections/intro.tex")).unwrap();
        for name in names {
            fs::write(dir.path().join(name), "%PDF").unwrap();
        }
        dir
    }

    #[tokio::test(start_paused = true)]
    async fn several_pdfs_and_no_tex_stop_unattended_and_ask_at_a_terminal() {
        let dir = pdfs_only(&["draft.pdf", "paper.pdf"]);
        let err = run_with(
            &FakeHub::default(),
            &dir,
            &Script::default(),
            SubmitOptions::default(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "paper_choice_needed");
        assert_eq!(
            err.json()["error"]["candidates"],
            json!([{ "pdf": "draft.pdf" }, { "pdf": "paper.pdf" }])
        );

        let hub = finishing();
        let ui = Script::new([("Which file is the paper?", Reply::Pick("paper.pdf"))]);
        run_with(
            &hub,
            &dir,
            &ui,
            SubmitOptions {
                ask: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(saved(&dir), (Some("paper.pdf".into()), None));
        assert_eq!(sent_files(&hub), ["paper.pdf"]);
    }

    fn tree(files: &[(&str, &str)]) -> TempDir {
        let dir = folder("");
        fs::remove_file(dir.path().join(".gitignore")).unwrap();
        fs::remove_file(dir.path().join("main.tex")).unwrap();
        fs::remove_file(dir.path().join("sections/intro.tex")).unwrap();
        for (path, body) in files {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
        dir
    }

    #[tokio::test(start_paused = true)]
    async fn a_preprint_with_its_source_under_build_offers_paper_pdf() {
        let dir = tree(&[
            ("paper.pdf", "%PDF"),
            (
                "build/main.tex",
                "\\documentclass{article}\\graphicspath{{figures/}}\\begin{document}\n\
                 \\includegraphics{plot}\n\\end{document}\n",
            ),
            ("build/figures/plot.pdf", "%PDF"),
        ]);

        let err = run_with(
            &FakeHub::default(),
            &dir,
            &Script::default(),
            SubmitOptions::default(),
        )
        .await
        .unwrap_err();

        assert_eq!(err.code(), "paper_choice_needed");
        assert_eq!(
            err.json()["error"]["candidates"],
            json!([{ "pdf": "paper.pdf", "recommended": true }, { "tex": "build/main.tex" }])
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_top_level_figure_the_latex_includes_is_not_offered() {
        let dir = tree(&[
            (
                "main.tex",
                "\\documentclass{article}\\begin{document}\n\\includegraphics{diagram}\n\
                 \\end{document}\n",
            ),
            ("diagram.pdf", "%PDF"),
        ]);
        let hub = finishing();

        run_with(&hub, &dir, &Script::default(), SubmitOptions::default())
            .await
            .unwrap();

        let sent = sent_files(&hub);
        assert!(sent.contains(&"main.tex".to_owned()) && sent.contains(&"diagram.pdf".to_owned()));
        assert_eq!(saved(&dir), (None, None));
    }

    #[tokio::test(start_paused = true)]
    async fn finishing_an_upload_already_sent_neither_asks_nor_stops_on_the_paper() {
        for extra in ["pdf = \"main.pdf\"\n", ""] {
            let dir = stale(extra);
            let toml = dir.path().join("valency.toml");
            let text = fs::read_to_string(&toml).unwrap();
            fs::write(&toml, format!("{text}{}", submission_pointer())).unwrap();
            let hub = finishes(FakeHub::default())
                .submission_replies(states([ReadyToFinalize, ReadyToFinalize, Finalized]))
                .review_choice_replies([Ok(fake::receipt(ReviewChoice::Neither))]);

            let outcome = run_with(
                &hub,
                &dir,
                &Script::answering([true]),
                SubmitOptions::default(),
            )
            .await
            .unwrap();

            assert!(
                matches!(outcome, Outcome::Finalized { .. }),
                "{extra}: {outcome:?}"
            );
            assert!(hub.created().is_empty(), "{extra}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_rate_limit_on_the_resume_check_stops_before_any_question() {
        let dir = built("");
        let toml = dir.path().join("valency.toml");
        let text = fs::read_to_string(&toml).unwrap();
        fs::write(&toml, format!("{text}{}", submission_pointer())).unwrap();
        let hub = FakeHub::default()
            .submission_replies([Err(HubError::RateLimited { retry_after: None })]);

        let outcome = run_with(
            &hub,
            &dir,
            &Script::default(),
            SubmitOptions {
                ask: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        assert_eq!(
            outcome,
            Outcome::Stopped {
                review_url: None,
                why: Stop::RateLimited
            }
        );
        assert_eq!(saved(&dir), (None, None));
    }
}
