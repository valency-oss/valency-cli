use std::time::Duration;

use serde_json::json;
use tempfile::TempDir;
use tokio::time::Instant;
use uuid::Uuid;

use super::lifecycle::{FailedWhy, ReviewState, StopReason, Wait, observe};
use super::*;
use crate::hub::fake::{self, Call, FakeHub, REQUEST, REVIEW, SUBMISSION, VERSION};
use crate::hub::*;
use crate::ui::fake::Script;

fn ready() -> ReviewSnapshot {
    fake::review_snapshot()
}

fn on_its_way(stage: RequestStage) -> ReviewSnapshot {
    let mut s = ready();
    let request = s.request.as_mut().unwrap();
    request.stage = stage;
    request.review = None;
    s.contents = ReviewContents::Full(vec![]);
    s.responses_pending = false;
    s
}

fn preparing(status: PreparationStatus) -> ReviewSnapshot {
    let mut s = on_its_way(RequestStage::Requested);
    s.request = None;
    s.pre_request.status = status;
    s
}

fn upload(mut s: ReviewSnapshot) -> ReviewSnapshot {
    s.target = ReviewTarget::Upload(SUBMISSION);
    s.lifecycle = ReviewLifecycle::Upload;
    s
}

fn waiting(wait: Option<Duration>) -> Wait {
    Wait {
        wait,
        jitter: Box::new(|| Duration::ZERO),
    }
}

fn never() -> std::future::Pending<()> {
    std::future::pending()
}

async fn watch(
    hub: &FakeHub,
    selector: ReviewSelector,
    full: bool,
    wait: Option<Duration>,
) -> lifecycle::Observation {
    observe(
        hub,
        &Script::default(),
        selector,
        None,
        full,
        &waiting(wait),
        never(),
    )
    .await
    .unwrap()
}

fn reads(hub: &FakeHub) -> Vec<(ReviewSelector, ReviewReadView, Option<ReviewRequestId>)> {
    hub.calls()
        .into_iter()
        .map(|call| match call {
            Call::Reviews {
                selector,
                view,
                request,
            } => (selector, view, request),
            other => panic!("only reads: {other:?}"),
        })
        .collect()
}

#[test]
fn each_snapshot_maps_to_one_state() {
    use RequestStage as R;
    for (stage, state) in [
        (R::Requested, ReviewState::Requested),
        (R::Sent, ReviewState::Sent),
        (R::Running, ReviewState::Running),
        (R::Delivering, ReviewState::Delivering),
        (R::Done, ReviewState::Delivering),
        (R::Cancelled, ReviewState::Cancelled),
        (R::Unknown, ReviewState::Unknown),
    ] {
        assert_eq!(ReviewState::of(&on_its_way(stage)), state, "{stage:?}");
    }
    use PreparationStatus as P;
    for (status, state) in [
        (P::AwaitingUpload, ReviewState::AwaitingUpload),
        (P::AwaitingParse, ReviewState::AwaitingParse),
        (P::AwaitingRequest, ReviewState::AwaitingRequest),
        (P::UploadFailed, ReviewState::Failed(FailedWhy::Upload)),
        (P::RequestUnavailable, ReviewState::Unavailable),
        (P::NotVisible, ReviewState::Unavailable),
        (P::Unknown, ReviewState::Unknown),
        (P::None, ReviewState::NotRequested),
    ] {
        assert_eq!(ReviewState::of(&preparing(status)), state, "{status:?}");
    }
    assert_eq!(ReviewState::of(&ready()), ReviewState::Ready);
    let mut budget = on_its_way(R::Failed);
    budget.request.as_mut().unwrap().failure = Some(FailureKind::Budget);
    assert_eq!(
        ReviewState::of(&budget),
        ReviewState::Failed(FailedWhy::Budget)
    );
}

#[test]
fn an_older_review_doesnt_make_a_failed_or_pending_request_ready() {
    let older = ready().contents;
    for stage in [RequestStage::Failed, RequestStage::Running] {
        let mut s = on_its_way(stage);
        s.contents = older.clone();
        assert_ne!(ReviewState::of(&s), ReviewState::Ready, "{stage:?}");
    }
    let mut imported = ready();
    imported.request = None;
    assert_eq!(ReviewState::of(&imported), ReviewState::Ready);
    imported.pre_request.status = PreparationStatus::NotVisible;
    imported.author_team = false;
    assert_eq!(ReviewState::of(&imported), ReviewState::Ready);
    let mut done = ready();
    done.request.as_mut().unwrap().review = Some(ReviewId(Uuid::from_u128(9)));
    assert_eq!(ReviewState::of(&done), ReviewState::Delivering);
}

#[tokio::test(start_paused = true)]
async fn a_read_without_wait_is_one_get_of_the_view_it_shows_whatever_the_state() {
    let failed = on_its_way(RequestStage::Failed);
    let hub = FakeHub::default().reviews_replies([Ok(failed.clone())]);
    let status = watch(&hub, ReviewSelector::Version(VERSION), false, None).await;
    let shown = watch(&hub, ReviewSelector::Version(VERSION), true, None).await;

    assert_eq!(status.stop, None);
    assert_eq!(status.state(), Some(ReviewState::Failed(FailedWhy::Other)));
    assert_eq!(shown.state(), Some(ReviewState::Failed(FailedWhy::Other)));
    let views: Vec<_> = reads(&hub).into_iter().map(|(_, view, _)| view).collect();
    assert_eq!(views, [ReviewReadView::Status, ReviewReadView::Full]);

    let running = FakeHub::default().reviews_replies([Ok(on_its_way(RequestStage::Running))]);
    let seen = watch(&running, ReviewSelector::Version(VERSION), false, None).await;
    assert_eq!(
        (seen.stop, seen.state()),
        (None, Some(ReviewState::Running))
    );
}

#[tokio::test(start_paused = true)]
async fn a_wait_polls_every_five_seconds_then_every_thirty() {
    let mut replies: Vec<_> = (0..62)
        .map(|_| Ok(on_its_way(RequestStage::Running)))
        .collect();
    replies.push(Ok(ready()));
    let hub = FakeHub::default().reviews_replies(replies);
    let start = Instant::now();

    let seen = watch(
        &hub,
        ReviewSelector::Version(VERSION),
        false,
        Some(Duration::from_secs(3600)),
    )
    .await;

    assert_eq!((seen.stop, seen.state()), (None, Some(ReviewState::Ready)));
    assert_eq!(reads(&hub).len(), 63);
    assert_eq!(start.elapsed(), Duration::from_secs(60 * 5 + 2 * 30));
}

#[tokio::test(start_paused = true)]
async fn the_jitter_adds_to_each_pause() {
    let hub = FakeHub::default().reviews_replies([Ok(on_its_way(RequestStage::Sent)), Ok(ready())]);
    let start = Instant::now();
    let wait = Wait {
        wait: Some(Duration::from_secs(60)),
        jitter: Box::new(|| Duration::from_millis(700)),
    };

    observe(
        &hub,
        &Script::default(),
        ReviewSelector::Version(VERSION),
        None,
        false,
        &wait,
        never(),
    )
    .await
    .unwrap();

    assert_eq!(start.elapsed(), Duration::from_millis(5700));
}

#[tokio::test(start_paused = true)]
async fn wait_zero_observes_once_and_stops_if_still_pending() {
    let hub = FakeHub::default().reviews_replies([Ok(on_its_way(RequestStage::Running))]);
    let seen = watch(
        &hub,
        ReviewSelector::Version(VERSION),
        true,
        Some(Duration::ZERO),
    )
    .await;

    assert_eq!(seen.stop.unwrap().reason, StopReason::WaitExpired);
    assert_eq!(seen.state(), Some(ReviewState::Running));
    assert_eq!(reads(&hub).len(), 1);
    assert_eq!(
        reads(&hub)[0].1,
        ReviewReadView::Full,
        "show's one read is full"
    );
}

#[tokio::test(start_paused = true)]
async fn the_wait_ends_at_its_deadline_without_a_read_after_it() {
    let hub = FakeHub::default().reviews_replies([Ok(on_its_way(RequestStage::Running))]);
    let start = Instant::now();

    let seen = watch(
        &hub,
        ReviewSelector::Version(VERSION),
        false,
        Some(Duration::from_secs(12)),
    )
    .await;

    assert_eq!(seen.stop.unwrap().reason, StopReason::WaitExpired);
    assert_eq!(start.elapsed(), Duration::from_secs(12));
    assert_eq!(reads(&hub).len(), 3, "at 0, 5 and 10 seconds");
}

#[tokio::test(start_paused = true)]
async fn a_wait_pins_the_version_and_request_it_first_sees() {
    let hub = FakeHub::default().reviews_replies([
        Ok(upload(preparing(PreparationStatus::AwaitingParse))),
        Ok(upload(on_its_way(RequestStage::Requested))),
        Ok(on_its_way(RequestStage::Running)),
        Ok(ready()),
    ]);

    watch(
        &hub,
        ReviewSelector::Submission(SUBMISSION),
        false,
        Some(Duration::from_secs(60)),
    )
    .await;

    let reads = reads(&hub);
    let submission = ReviewSelector::Submission(SUBMISSION);
    let version = ReviewSelector::Version(VERSION);
    assert_eq!(
        reads
            .iter()
            .map(|(s, _, r)| (s.clone(), *r))
            .collect::<Vec<_>>(),
        [
            (submission.clone(), None),
            (submission.clone(), None),
            (submission, Some(REQUEST)),
            (version, Some(REQUEST)),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_work_key_is_pinned_to_the_exact_version_it_resolved_to() {
    let hub =
        FakeHub::default().reviews_replies([Ok(on_its_way(RequestStage::Running)), Ok(ready())]);
    let key = ReviewSelector::Work(WorkKey::parse("W_7h3pd2qa").unwrap());

    let seen = watch(&hub, key.clone(), false, Some(Duration::from_secs(60))).await;

    assert_eq!(reads(&hub)[0].0, key);
    assert_eq!(reads(&hub)[1].0, ReviewSelector::Version(VERSION));
    assert_eq!(seen.selector, ReviewSelector::Version(VERSION));
}

#[tokio::test(start_paused = true)]
async fn show_reads_in_full_once_the_review_settles() {
    let hub =
        FakeHub::default().reviews_replies([Ok(on_its_way(RequestStage::Delivering)), Ok(ready())]);

    let seen = watch(
        &hub,
        ReviewSelector::Version(VERSION),
        true,
        Some(Duration::from_secs(60)),
    )
    .await;

    let views: Vec<_> = reads(&hub).into_iter().map(|(_, view, _)| view).collect();
    assert_eq!(
        views,
        [
            ReviewReadView::Status,
            ReviewReadView::Status,
            ReviewReadView::Full
        ]
    );
    assert!(seen.snapshot.unwrap().reviews().is_some());
}

#[tokio::test(start_paused = true)]
async fn rate_limits_back_off_and_give_up_after_a_minute() {
    let limited = || Err(HubError::RateLimited { retry_after: None });
    let hub = FakeHub::default().reviews_replies([
        Ok(on_its_way(RequestStage::Running)),
        limited(),
        limited(),
        Ok(ready()),
    ]);
    let start = Instant::now();
    let seen = watch(
        &hub,
        ReviewSelector::Version(VERSION),
        false,
        Some(Duration::from_secs(600)),
    )
    .await;
    assert_eq!(seen.state(), Some(ReviewState::Ready));
    assert_eq!(start.elapsed(), Duration::from_secs(8));

    let always = FakeHub::default().reviews_replies([
        Ok(on_its_way(RequestStage::Running)),
        Err(HubError::RateLimited {
            retry_after: Some(Duration::from_secs(20)),
        }),
    ]);
    let seen = watch(
        &always,
        ReviewSelector::Version(VERSION),
        false,
        Some(Duration::from_secs(600)),
    )
    .await;
    let stop = seen.stop.unwrap();
    assert_eq!(stop.reason, StopReason::RateLimited);
    assert_eq!(stop.retry_after, Some(Duration::from_secs(20)));
    assert_eq!(
        seen.state(),
        Some(ReviewState::Running),
        "the last snapshot stays"
    );
    assert_eq!(reads(&always).len(), 5);

    let outage = FakeHub::default().reviews_replies([Err(fake::api_error(503, "hub_unavailable"))]);
    let seen = watch(&outage, ReviewSelector::Version(VERSION), false, None).await;
    assert_eq!(seen.stop.unwrap().reason, StopReason::HubUnavailable);
    assert_eq!(
        reads(&outage).len(),
        1,
        "a read without --wait doesn't retry"
    );
}

#[tokio::test(start_paused = true)]
async fn an_outage_asking_for_longer_than_the_wait_stops_with_its_delay() {
    let wait = Some(Duration::from_secs(120));
    let gateway = HubError::Unexpected {
        status: 503,
        detail: "<html>busy</html>".into(),
        retry_after: wait,
    };
    let hub = FakeHub::default().reviews_replies([Err(gateway), Ok(ready())]);
    let seen = watch(
        &hub,
        ReviewSelector::Version(VERSION),
        false,
        Some(Duration::from_secs(3)),
    )
    .await;
    let stop = seen.stop.unwrap();
    assert_eq!(stop.reason, StopReason::HubUnavailable);
    assert_eq!(stop.retry_after, wait);
    assert_eq!(reads(&hub).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_slow_retry_cant_outlast_the_minute_and_a_huge_delay_doesnt_panic() {
    let hub = FakeHub::default()
        .reviews_replies([
            Err(HubError::RateLimited {
                retry_after: Some(Duration::from_secs(59)),
            }),
            Ok(ready()),
        ])
        .review_delay(Duration::from_secs(3));
    let start = Instant::now();
    let seen = watch(
        &hub,
        ReviewSelector::Version(VERSION),
        false,
        Some(Duration::from_secs(90)),
    )
    .await;
    assert_eq!(seen.stop.unwrap().reason, StopReason::RateLimited);
    assert_eq!(
        start.elapsed(),
        Duration::from_secs(63),
        "first refusal at 3 s, plus 60"
    );

    let hub = FakeHub::default().reviews_replies([Err(HubError::RateLimited {
        retry_after: Some(Duration::from_secs(u64::MAX)),
    })]);
    let seen = watch(
        &hub,
        ReviewSelector::Version(VERSION),
        false,
        Some(Duration::from_secs(90)),
    )
    .await;
    let stop = seen.stop.unwrap();
    assert_eq!(stop.reason, StopReason::RateLimited);
    assert_eq!(stop.retry_after, Some(Duration::from_secs(u64::MAX)));
    assert_eq!(reads(&hub).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn other_refusals_are_errors_at_once() {
    let hub = FakeHub::default().reviews_replies([Err(fake::api_error(404, "not_found"))]);
    let err = observe(
        &hub,
        &Script::default(),
        ReviewSelector::Version(VERSION),
        None,
        false,
        &waiting(Some(Duration::from_secs(60))),
        never(),
    )
    .await
    .unwrap_err();
    let ReadError::Initial(err) = err else {
        panic!("{err:?}")
    };
    assert_eq!(err.code(), "not_found");
}

#[tokio::test(start_paused = true)]
async fn ctrl_c_stops_the_wait_without_another_read() {
    let hub = FakeHub::default().reviews_replies([Ok(on_its_way(RequestStage::Running))]);
    let interrupt = tokio::time::sleep(Duration::from_secs(7));

    let seen = observe(
        &hub,
        &Script::default(),
        ReviewSelector::Version(VERSION),
        None,
        false,
        &waiting(Some(Duration::from_secs(600))),
        interrupt,
    )
    .await
    .unwrap();

    assert_eq!(seen.stop.unwrap().reason, StopReason::Interrupted);
    assert_eq!(reads(&hub).len(), 2);
}

#[tokio::test(start_paused = true)]
async fn the_stage_shows_once_per_change() {
    let hub = FakeHub::default().reviews_replies([
        Ok(on_its_way(RequestStage::Sent)),
        Ok(on_its_way(RequestStage::Sent)),
        Ok(on_its_way(RequestStage::Running)),
        Ok(ready()),
    ]);
    let ui = Script::default();
    observe(
        &hub,
        &ui,
        ReviewSelector::Version(VERSION),
        None,
        false,
        &waiting(Some(Duration::from_secs(60))),
        never(),
    )
    .await
    .unwrap();
    let shown: Vec<String> = ui
        .transcript()
        .into_iter()
        .map(|l| l.split(" This is").next().unwrap().to_owned())
        .collect();
    assert_eq!(
        shown,
        [
            "The review is queued.",
            "The reviewer is reading the paper."
        ]
    );
}

fn folder(hub_table: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("valency.toml"), hub_table).unwrap();
    dir
}

fn options(target: TargetFlags, wait: Option<Duration>) -> ReadOptions {
    ReadOptions {
        target,
        request: None,
        wait: waiting(wait),
        json: true,
    }
}

#[tokio::test(start_paused = true)]
async fn without_flags_the_hub_table_names_the_target_upload_first() {
    let both = folder(&format!(
        "[hub]\nsubmission = \"{SUBMISSION}\"\nwork = \"{}\"\n",
        fake::WORK
    ));
    let work_only = folder(&format!("[hub]\nwork = \"{}\"\n", fake::WORK));
    let hub = FakeHub::default().reviews_replies([Ok(ready())]);
    let ui = Script::default();

    for dir in [&both, &work_only] {
        let exit = read(
            &hub,
            &ui,
            dir.path(),
            options(TargetFlags::default(), None),
            never(),
        )
        .await
        .unwrap();
        assert_eq!(exit, Exit::Ok);
    }

    let selectors: Vec<_> = reads(&hub).into_iter().map(|(s, _, _)| s).collect();
    assert_eq!(
        selectors,
        [
            ReviewSelector::Submission(SUBMISSION),
            ReviewSelector::Work(WorkKey::parse(&fake::WORK.to_string()).unwrap()),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn no_target_and_a_stale_upload_are_their_own_errors() {
    let empty = TempDir::new().unwrap();
    let hub = FakeHub::default();
    let err = read(
        &hub,
        &Script::default(),
        empty.path(),
        options(TargetFlags::default(), None),
        never(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), "review_target_missing");
    assert_eq!(Exit::from(&err), Exit::Usage);

    let stale = folder(&format!(
        "[hub]\nsubmission = \"{SUBMISSION}\"\nwork = \"{}\"\n",
        fake::WORK
    ));
    let hub = FakeHub::default().reviews_replies([Err(fake::api_error(404, "not_found"))]);
    let err = read(
        &hub,
        &Script::default(),
        stale.path(),
        options(TargetFlags::default(), None),
        never(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), "hub_pointer_not_found");
    assert!(err.next().step.contains("--work"), "{}", err.next().step);
    assert_eq!(err.json()["error"]["work_id"], fake::WORK.to_string());

    let hub = FakeHub::default().reviews_replies([Err(fake::api_error(404, "not_found"))]);
    let exact = TargetFlags {
        version: Some(VERSION.0),
        ..TargetFlags::default()
    };
    let err = read(
        &hub,
        &Script::default(),
        stale.path(),
        options(exact, None),
        never(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), "not_found");
}

#[tokio::test(start_paused = true)]
async fn only_the_first_folder_lookup_without_a_request_is_a_stale_pointer() {
    let folder = folder(&format!("[hub]\nsubmission = \"{SUBMISSION}\"\n"));
    let hub = FakeHub::default().reviews_replies([Err(fake::api_error(404, "not_found"))]);
    let mut asked = options(TargetFlags::default(), None);
    asked.request = Some(REQUEST.0);
    let err = read(&hub, &Script::default(), folder.path(), asked, never())
        .await
        .unwrap_err();
    assert_eq!(err.code(), "not_found");

    let hub = FakeHub::default().reviews_replies([
        Ok(on_its_way(RequestStage::Running)),
        Err(fake::api_error(404, "not_found")),
    ]);
    let waited = options(TargetFlags::default(), Some(Duration::from_secs(600)));
    let err = read(&hub, &Script::default(), folder.path(), waited, never())
        .await
        .unwrap_err();
    assert_eq!(err.code(), "not_found");
}

#[tokio::test(start_paused = true)]
async fn a_wait_exits_0_when_ready_1_when_it_wont_be_and_75_when_cut_short() {
    let exact = || TargetFlags {
        version: Some(VERSION.0),
        ..TargetFlags::default()
    };
    let dir = TempDir::new().unwrap();
    for (reply, wait, exit) in [
        (ready(), Some(Duration::from_secs(60)), Exit::Ok),
        (
            on_its_way(RequestStage::Failed),
            Some(Duration::from_secs(60)),
            Exit::Error,
        ),
        (
            preparing(PreparationStatus::None),
            Some(Duration::from_secs(60)),
            Exit::Error,
        ),
        (on_its_way(RequestStage::Failed), None, Exit::Ok),
        (on_its_way(RequestStage::Running), None, Exit::Ok),
        (
            on_its_way(RequestStage::Running),
            Some(Duration::ZERO),
            Exit::Incomplete,
        ),
    ] {
        let hub = FakeHub::default().reviews_replies([Ok(reply)]);
        let got = read(
            &hub,
            &Script::default(),
            dir.path(),
            options(exact(), wait),
            never(),
        )
        .await
        .unwrap();
        assert_eq!(got, exit, "{wait:?}");
    }
}

#[test]
fn the_json_has_every_key_whatever_happened() {
    let keys = [
        "status",
        "message",
        "target",
        "title",
        "review_url",
        "author_team",
        "pre_request",
        "request",
        "review_ids",
        "responses_done",
        "responses_pending",
        "items",
        "counts",
        "filters",
        "stop",
        "next",
        "retry",
        "who",
    ];
    let hint = report::Hint {
        step: Some("x".into()),
        retry: true,
        who: crate::next::Who::Agent,
    };
    let s = ready();
    let observed = lifecycle::Observation {
        snapshot: Some(s.clone()),
        stop: None,
        selector: ReviewSelector::Version(VERSION),
        request: None,
    };
    let stopped = lifecycle::Observation {
        snapshot: None,
        stop: Some(lifecycle::Stop {
            reason: StopReason::RateLimited,
            retry_after: Some(Duration::from_millis(2500)),
        }),
        selector: ReviewSelector::Version(VERSION),
        request: None,
    };
    let full = report::snapshot_json(&observed, "m", &hint);
    let bare = report::snapshot_json(&stopped, "m", &hint);
    for value in [&full, &bare] {
        let got: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut want = keys.to_vec();
        want.sort_unstable();
        let mut got = got;
        got.sort_unstable();
        assert_eq!(got, want);
    }
    assert_eq!(full["status"], "ready");
    assert_eq!(full["items"], serde_json::Value::Null);
    assert_eq!(full["target"]["work_version_id"], VERSION.to_string());
    assert_eq!(full["request"]["review_id"], REVIEW.to_string());
    assert_eq!(bare["status"], "incomplete");
    assert_eq!(
        bare["stop"],
        json!({ "reason": "rate_limited", "last_status": null, "retry_after_seconds": 3 })
    );
}

#[test]
fn a_wait_stopped_on_a_state_that_wont_move_by_itself_says_what_will_move_it() {
    for reason in [StopReason::WaitExpired, StopReason::Interrupted] {
        let seen = lifecycle::Observation {
            snapshot: Some(upload(preparing(PreparationStatus::AwaitingUpload))),
            stop: Some(lifecycle::Stop {
                reason,
                retry_after: None,
            }),
            selector: ReviewSelector::Submission(SUBMISSION),
            request: None,
        };
        let (message, hint) = report::stopped(&seen, again(&seen));
        let (step, retry, who) = ReviewState::AwaitingUpload.next();
        assert!(
            message.ends_with(ReviewState::AwaitingUpload.message()),
            "{message}"
        );
        assert_eq!(hint.step.as_deref(), step);
        assert!(!retry);
        assert!(!hint.retry);
        assert_eq!(hint.who, who);
    }
}

#[test]
fn a_wait_stopped_while_the_review_moves_says_to_run_it_again_in_place_of_the_target_flags() {
    let seen = lifecycle::Observation {
        snapshot: Some(on_its_way(RequestStage::Running)),
        stop: Some(lifecycle::Stop {
            reason: StopReason::WaitExpired,
            retry_after: None,
        }),
        selector: ReviewSelector::Version(VERSION),
        request: Some(REQUEST),
    };
    let (_, hint) = report::stopped(&seen, again(&seen));
    assert_eq!(
        hint.step.as_deref(),
        Some(
            format!(
                "Run the same command with --version {VERSION} --request {REQUEST} in place of \
                 its target flags to keep waiting."
            )
            .as_str()
        )
    );
    assert!(hint.retry);
}

#[tokio::test]
async fn a_no_wait_read_surfaces_network_errors_instead_of_hiding_the_cause() {
    let hub =
        FakeHub::default().reviews_replies([Err(HubError::Network("dns lookup failed".into()))]);
    let target = TargetFlags {
        version: Some(VERSION.0),
        ..TargetFlags::default()
    };
    let err = super::read(
        &hub,
        &Script::default(),
        Path::new("."),
        ReadOptions {
            target,
            request: None,
            wait: waiting(None),
            json: true,
        },
        never(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), "hub_unreachable");
    assert!(err.to_string().contains("dns lookup failed"));
}

#[tokio::test(start_paused = true)]
async fn a_wait_that_never_reaches_hub_names_the_network_cause() {
    let dns = || Err(HubError::Network("dns lookup failed".into()));
    let hub = FakeHub::default().reviews_replies([dns()]);
    let start = Instant::now();
    let err = observe(
        &hub,
        &Script::default(),
        ReviewSelector::Version(VERSION),
        None,
        false,
        &waiting(Some(Duration::from_secs(600))),
        never(),
    )
    .await
    .unwrap_err();
    let ReadError::Initial(err) = err else {
        panic!("{err:?}")
    };
    assert_eq!(err.code(), "hub_unreachable");
    assert!(err.to_string().contains("dns lookup failed"), "{err}");
    assert!(reads(&hub).len() > 1, "the wait retried first");
    assert!(start.elapsed() <= Duration::from_secs(60));

    let short = FakeHub::default().reviews_replies([dns()]);
    let err = observe(
        &short,
        &Script::default(),
        ReviewSelector::Version(VERSION),
        None,
        false,
        &waiting(Some(Duration::from_secs(3))),
        never(),
    )
    .await
    .unwrap_err();
    let ReadError::Initial(err) = err else {
        panic!("{err:?}")
    };
    assert_eq!(err.code(), "hub_unreachable");

    let seen_once =
        FakeHub::default().reviews_replies([Ok(on_its_way(RequestStage::Running)), dns()]);
    let seen = watch(
        &seen_once,
        ReviewSelector::Version(VERSION),
        false,
        Some(Duration::from_secs(600)),
    )
    .await;
    assert_eq!(seen.stop.unwrap().reason, StopReason::HubUnavailable);
    assert_eq!(seen.state(), Some(ReviewState::Running));
}

#[test]
fn a_mark_that_misses_a_newer_review_says_where_to_acknowledge_it() {
    let mut s = ready();
    s.responses_done = Some(ResponsesDone {
        done_at: "2026-12-12T10:00:00Z".parse().unwrap(),
        done_by: "Ada".into(),
        covers_latest: false,
    });
    let lines = render::header(&render::Page { colors: false }, &s, "m");
    assert!(
        lines.contains(
            &"A newer review needs acknowledgment: read and acknowledge it on Hub.".to_owned()
        ),
        "{lines:?}"
    );
}
