use std::time::Duration;

use serde_json::json;
use tempfile::TempDir;
use tokio::time::Instant;
use uuid::Uuid;

use super::filter::{
    FilterFlags, FindingFilter, KindFlag, Level, ResponseState, SeverityFlag, StateFlag,
};
use super::lifecycle::{FailedWhy, ReviewState, StopReason, Wait, observe};
use super::render::{self, Page};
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

fn options(target: TargetFlags, wait: Option<Duration>, show: Option<FilterFlags>) -> ReadOptions {
    ReadOptions {
        target,
        request: None,
        wait: waiting(wait),
        show: show.map(|flags| (flags, false)),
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
            options(TargetFlags::default(), None, None),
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
        options(TargetFlags::default(), None, None),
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
        options(TargetFlags::default(), None, None),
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
        options(exact, None, None),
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
    let mut asked = options(TargetFlags::default(), None, None);
    asked.request = Some(REQUEST.0);
    let err = read(&hub, &Script::default(), folder.path(), asked, never())
        .await
        .unwrap_err();
    assert_eq!(err.code(), "not_found");

    let hub = FakeHub::default().reviews_replies([
        Ok(on_its_way(RequestStage::Running)),
        Err(fake::api_error(404, "not_found")),
    ]);
    let waited = options(TargetFlags::default(), Some(Duration::from_secs(600)), None);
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
        for show in [None, Some(FilterFlags::default())] {
            let got = read(
                &hub,
                &Script::default(),
                dir.path(),
                options(exact(), wait, show),
                never(),
            )
            .await
            .unwrap();
            assert_eq!(got, exit, "{wait:?}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_id_the_target_doesnt_show_is_a_usage_error_listing_what_it_does() {
    let hub = FakeHub::default().reviews_replies([Ok(ready())]);
    let exact = TargetFlags {
        version: Some(VERSION.0),
        ..TargetFlags::default()
    };
    let flags = FilterFlags {
        findings: vec!["weakness-9".into()],
        ..FilterFlags::default()
    };
    let err = read(
        &hub,
        &Script::default(),
        Path::new("."),
        options(exact, None, Some(flags)),
        never(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), "review_selection_invalid");
    assert_eq!(Exit::from(&err), Exit::Usage);
    assert_eq!(err.json()["error"]["visible"], json!(["weakness-1"]));
}

fn varied() -> ReviewSnapshot {
    let mut s = ready();
    let ReviewContents::Full(reviews) = &mut s.contents else {
        unreachable!()
    };
    let answered = reviews[0].findings[0].clone();
    let finding = |id: &str, kind: FindingKind, severity: Option<&str>| Finding {
        id: FindingId::parse(id).unwrap(),
        kind,
        severity: severity.map(Severity::parse),
        responses: vec![],
        answerable: matches!(
            kind,
            FindingKind::Weakness | FindingKind::Question | FindingKind::Change
        ),
        title: Some(format!("{id} title")),
        ..answered.clone()
    };
    reviews[0].findings = vec![
        finding("strength-1", FindingKind::Strength, None),
        answered.clone(),
        finding("weakness-2", FindingKind::Weakness, Some("critical")),
        finding("weakness-3", FindingKind::Weakness, Some("trivial")),
        finding("weakness-4", FindingKind::Weakness, Some("catastrophic")),
        finding("question-1", FindingKind::Question, None),
        finding("change-1", FindingKind::Change, Some("minor")),
        finding("comment-1", FindingKind::Comment, Some("info")),
    ];
    reviews[0].unmatched_responses = vec![fake::review_response()];
    s
}

fn shown(s: &ReviewSnapshot, flags: FilterFlags) -> Vec<String> {
    let filter = FindingFilter::new(&flags);
    filter
        .apply(s)
        .reviews
        .iter()
        .flat_map(|r| r.findings.iter().map(|f| f.finding.id.to_string()))
        .collect()
}

#[test]
fn filters_or_within_a_flag_and_and_across_flags() {
    let s = varied();
    let all = shown(&s, FilterFlags::default());
    assert_eq!(all.len(), 8);
    assert_eq!(
        shown(
            &s,
            FilterFlags {
                kinds: vec![KindFlag::Question, KindFlag::Change],
                ..Default::default()
            }
        ),
        ["question-1", "change-1"]
    );
    assert_eq!(
        shown(
            &s,
            FilterFlags {
                kinds: vec![KindFlag::Weakness],
                severities: vec![SeverityFlag::Critical, SeverityFlag::Major],
                ..Default::default()
            }
        ),
        ["weakness-1", "weakness-2"]
    );
}

#[test]
fn severity_none_is_only_null_and_min_severity_leaves_out_null_and_unknown() {
    let s = varied();
    assert_eq!(
        shown(
            &s,
            FilterFlags {
                severities: vec![SeverityFlag::None],
                ..Default::default()
            }
        ),
        ["strength-1", "question-1"]
    );
    assert_eq!(
        shown(
            &s,
            FilterFlags {
                min_severity: Some(Level::Minor),
                ..Default::default()
            }
        ),
        ["weakness-1", "weakness-2", "change-1"]
    );
}

#[test]
fn needs_response_is_answerable_open_and_unanswered_for_the_author_team() {
    let s = varied();
    let needs = FilterFlags {
        needs_response: true,
        ..Default::default()
    };
    assert_eq!(
        shown(&s, needs.clone()),
        [
            "weakness-2",
            "weakness-3",
            "weakness-4",
            "question-1",
            "change-1"
        ]
    );
    assert_eq!(
        shown(
            &s,
            FilterFlags {
                states: vec![StateFlag::Unanswered],
                ..Default::default()
            }
        )
        .len(),
        7
    );
    assert_eq!(
        shown(
            &s,
            FilterFlags {
                states: vec![StateFlag::WillAddress],
                ..Default::default()
            }
        ),
        ["weakness-1"]
    );
    let mut coauthor_view = s.clone();
    coauthor_view.author_team = false;
    assert!(shown(&coauthor_view, needs.clone()).is_empty());
    let mut closed = s;
    if let ReviewContents::Full(reviews) = &mut closed.contents {
        reviews[0].accepts_responses = false;
    }
    assert!(shown(&closed, needs).is_empty());
}

#[test]
fn unmatched_responses_stay_only_without_finding_filters_and_counts_cover_everything() {
    let s = varied();
    let all = FindingFilter::new(&FilterFlags::default());
    let view = all.apply(&s);
    assert_eq!(view.reviews[0].unmatched.len(), 1);
    let narrowed = FindingFilter::new(&FilterFlags {
        kinds: vec![KindFlag::Comment],
        ..Default::default()
    });
    let view = narrowed.apply(&s);
    assert!(view.reviews[0].unmatched.is_empty());
    assert_eq!(
        view.counts.json(),
        json!({
            "reviews_total": 1, "reviews_shown": 1, "findings_total": 8, "findings_shown": 1,
            "needs_response": 5,
        })
    );
    assert_eq!(narrowed.json()["kind"], json!(["comment"]));
}

#[test]
fn findings_group_by_kind_and_sort_critical_first() {
    let s = varied();
    let filter = FindingFilter::new(&FilterFlags::default());
    let view = filter.apply(&s);
    let text = render::show(
        &Page::plain(),
        &s,
        &view,
        &filter,
        false,
        "The review is ready.",
    )
    .join("\n");
    let order: Vec<usize> = [
        "Strengths",
        "Weaknesses",
        "Questions",
        "Requested changes",
        "Comments",
    ]
    .iter()
    .map(|h| {
        text.find(&format!("\n{h}\n"))
            .unwrap_or_else(|| panic!("{h} in\n{text}"))
    })
    .collect();
    assert!(order.is_sorted(), "{text}");
    let w: Vec<usize> = ["weakness-2", "weakness-1", "weakness-3", "weakness-4"]
        .iter()
        .map(|id| text.find(&format!("  {id} ")).unwrap())
        .collect();
    assert!(w.is_sorted(), "{text}");
    assert!(
        text.contains("[CRITICAL]  NEEDS RESPONSE  weakness-2 title"),
        "{text}"
    );
    assert!(
        text.contains("[MAJOR]  WILL ADDRESS  The bound needs a variance assumption"),
        "{text}"
    );
    assert!(
        text.contains("[CATASTROPHIC]"),
        "an unknown severity still shows: {text}"
    );
    assert!(
        text.contains("Review 53097077-186c-4952-8902-18d94b741c3b"),
        "{text}"
    );
    assert!(text.contains("Responses still need acknowledgment before Publish/DOI."));
    assert!(
        !text.contains("Var(X)"),
        "compact leaves out the text: {text}"
    );
}

#[test]
fn full_shows_text_evidence_and_the_response_thread() {
    let s = ready();
    let filter = FindingFilter::new(&FilterFlags::default());
    let view = filter.apply(&s);
    let text = render::show(
        &Page::plain(),
        &s,
        &view,
        &filter,
        true,
        "The review is ready.",
    )
    .join("\n");
    for expected in [
        "$\\operatorname{Var}(X) < \\infty$",
        "Tags: math_error · Probability 0.82",
        "Evidence · p. 4 · § 3.2 · Eq. (7)",
        "> the bound holds for every training distribution",
        "Ada Lovelace · Will address · 2026-12-12 10:00 UTC",
        "Response 8d7c6b5a-4f3e-4d2c-9b1a-0e9f8d7c6b5a · revision q8v1nYbKXJ9m3FQx2c0wT7dLr5uHeZ4aPjS6gNoBi1k",
        "We will state the variance assumption next to the bound.",
    ] {
        assert!(text.contains(expected), "{expected:?} in\n{text}");
    }
    let one = FindingFilter::new(&FilterFlags {
        findings: vec!["weakness-1".into()],
        ..Default::default()
    });
    let view = one.apply(&s);
    let text = render::show(&Page::plain(), &s, &view, &one, false, "").join("\n");
    assert!(text.contains("Probability 0.82"), "{text}");
}

#[test]
fn terminal_text_loses_controls_but_json_keeps_hubs_text() {
    let mut s = ready();
    s.title = Some("Sparse\u{1b}[31m \u{202E}Kernel".into());
    if let ReviewContents::Full(reviews) = &mut s.contents {
        reviews[0].findings[0].text = "line one\u{1b}]0;title\u{7}\nline two\u{9b}".into();
    }
    let filter = FindingFilter::new(&FilterFlags::default());
    let view = filter.apply(&s);
    let text = render::show(&Page::plain(), &s, &view, &filter, true, "").join("\n");
    assert!(
        !text.contains('\u{1b}') && !text.contains('\u{202E}') && !text.contains('\u{9b}'),
        "{text:?}"
    );
    assert!(text.contains("line one]0;title\n"), "{text}");

    let seen = lifecycle::Observation {
        snapshot: Some(s.clone()),
        stop: None,
        selector: ReviewSelector::Version(VERSION),
        request: None,
    };
    let hint = report::Hint {
        step: None,
        retry: false,
        who: crate::next::Who::Agent,
    };
    let value = report::snapshot_json(&seen, Some((&view, &filter)), "m", &hint);
    assert_eq!(value["title"], "Sparse\u{1b}[31m \u{202E}Kernel");
}

#[test]
fn a_reviewers_finding_id_is_one_safe_line_and_a_long_one_pads_only_itself() {
    let mut s = ready();
    if let ReviewContents::Full(reviews) = &mut s.contents {
        let first = reviews[0].findings[0].clone();
        let mut sneaky = first.clone();
        sneaky.id = FindingId::parse("evil\u{1b}[31m\u{202E}id\nnext").unwrap();
        let mut long = first.clone();
        long.id = FindingId::parse(&"x".repeat(200)).unwrap();
        reviews[0].findings = vec![first, sneaky, long];
    }
    let filter = FindingFilter::new(&FilterFlags::default());
    let view = filter.apply(&s);
    for full in [false, true] {
        let text = render::show(&Page::plain(), &s, &view, &filter, full, "").join("\n");
        assert!(
            !text.contains('\u{1b}') && !text.contains('\u{202E}'),
            "{text:?}"
        );
        assert!(text.contains("  evil [31m id next"), "{text}");
        let short = text
            .lines()
            .find(|l| l.starts_with("  weakness-1"))
            .unwrap();
        assert!(
            short.starts_with(&format!("  weakness-1{}  [", " ".repeat(14))),
            "{short:?}"
        );
    }

    let err = filter_error("evil\u{1b}[31m");
    let shown = CliError::from(err).to_string();
    assert!(!shown.contains('\u{1b}'), "{shown:?}");
}

fn filter_error(id: &str) -> ReviewError {
    let mut s = ready();
    if let ReviewContents::Full(reviews) = &mut s.contents {
        reviews[0].findings[0].id = FindingId::parse(id).unwrap();
    }
    let filter = FindingFilter::new(&FilterFlags {
        findings: vec!["nope\u{1b}[0m".into()],
        ..Default::default()
    });
    let err = filter.check(s.reviews().unwrap()).unwrap_err();
    let ReviewError::SelectionInvalid { visible, .. } = &err else {
        panic!("{err:?}")
    };
    assert_eq!(
        visible,
        &[id.to_owned()],
        "JSON keeps the id as Hub sent it"
    );
    err
}

#[test]
fn an_untitled_multiline_finding_shows_all_its_text_when_expanded() {
    let mut s = ready();
    if let ReviewContents::Full(reviews) = &mut s.contents {
        let finding = &mut reviews[0].findings[0];
        finding.title = None;
        finding.text = "One\nTwo, the half that asks the question".into();
        finding.evidence[0].text_anchor = Some("holds for every distribution".into());
    }
    let filter = FindingFilter::new(&FilterFlags::default());
    let view = filter.apply(&s);
    let full = render::show(&Page::plain(), &s, &view, &filter, true, "").join("\n");
    assert!(
        full.contains("Two, the half that asks the question"),
        "{full}"
    );
    assert_eq!(
        full.matches("One").count(),
        1,
        "no snippet repeats it: {full}"
    );
    assert!(
        full.contains("> the bound holds for every training distribution"),
        "{full}"
    );
    assert!(
        full.contains("Anchor: holds for every distribution"),
        "{full}"
    );

    let compact =
        render::show(&Page::plain(), &s, &filter.apply(&s), &filter, false, "").join("\n");
    assert!(
        compact.contains("  One"),
        "the snippet stays in the list: {compact}"
    );
    assert!(!compact.contains("Two,"), "{compact}");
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
    let filter = FindingFilter::new(&FilterFlags::default());
    let view = filter.apply(&s);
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
    let full = report::snapshot_json(&observed, Some((&view, &filter)), "m", &hint);
    let bare = report::snapshot_json(&stopped, None, "m", &hint);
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
    assert_eq!(
        full["items"][0]["findings"][0]["response_state"],
        "will_address"
    );
    assert_eq!(full["target"]["work_version_id"], VERSION.to_string());
    assert_eq!(full["request"]["review_id"], REVIEW.to_string());
    assert_eq!(bare["status"], "incomplete");
    assert_eq!(
        bare["stop"],
        json!({ "reason": "rate_limited", "last_status": null, "retry_after_seconds": 3 })
    );
    assert_eq!(
        ResponseState::of(
            &varied().reviews().unwrap()[0].findings[2],
            &varied().reviews().unwrap()[0],
            true
        )
        .key(),
        "needs_response"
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
        let (step, retry, who) = ReviewState::AwaitingUpload.next(false);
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
            show: None,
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
    let lines = render::header(&Page::plain(), &s, "m");
    assert!(
        lines.contains(
            &"A newer review needs acknowledgment: read and acknowledge it on Hub.".to_owned()
        ),
        "{lines:?}"
    );
}

fn two_reviews() -> (ReviewSnapshot, ReviewId) {
    let mut s = varied();
    let second = ReviewId(Uuid::from_u128(0x9a8b7c6d_5e4f_4321_8765_43210fedcba9));
    let ReviewContents::Full(reviews) = &mut s.contents else {
        unreachable!()
    };
    let mut other = reviews[0].clone();
    other.id = second;
    reviews.push(other);
    (s, second)
}

#[test]
fn two_reviews_narrow_by_review_and_list_each_unknown_id_once() {
    let (s, second) = two_reviews();
    let one = FindingFilter::new(&FilterFlags {
        reviews: vec![second.0],
        ..Default::default()
    });
    one.check(s.reviews().unwrap()).unwrap();
    let view = one.apply(&s);
    assert_eq!(view.counts.reviews_total, 2);
    assert_eq!(view.counts.reviews_shown, 1);
    assert_eq!(view.reviews.len(), 1);
    assert_eq!(view.reviews[0].review.id, second);

    let unknown = FindingFilter::new(&FilterFlags {
        findings: vec!["weakness-9".into()],
        ..Default::default()
    });
    let err = unknown.check(s.reviews().unwrap()).unwrap_err();
    let ReviewError::SelectionInvalid { visible, .. } = &err else {
        panic!("{err:?}")
    };
    assert_eq!(
        visible,
        &[
            "strength-1",
            "weakness-1",
            "weakness-2",
            "weakness-3",
            "weakness-4",
            "question-1",
            "change-1",
            "comment-1",
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn show_reports_a_review_with_no_findings_yet_instead_of_refusing_the_selection() {
    let exact = || TargetFlags {
        version: Some(VERSION.0),
        ..TargetFlags::default()
    };
    let flags = || FilterFlags {
        reviews: vec![Uuid::from_u128(7)],
        findings: vec!["weakness-1".into()],
        ..FilterFlags::default()
    };
    for (reply, wait, exit) in [
        (
            on_its_way(RequestStage::Failed),
            Some(Duration::from_secs(60)),
            Exit::Error,
        ),
        (on_its_way(RequestStage::Cancelled), None, Exit::Ok),
        (on_its_way(RequestStage::Running), None, Exit::Ok),
        (preparing(PreparationStatus::None), None, Exit::Ok),
    ] {
        let hub = FakeHub::default().reviews_replies([Ok(reply)]);
        let got = read(
            &hub,
            &Script::default(),
            Path::new("."),
            options(exact(), wait, Some(flags())),
            never(),
        )
        .await
        .unwrap();
        assert_eq!(got, exit, "{wait:?}");
    }
}

#[test]
fn the_summary_says_needs_for_one_and_need_for_more() {
    let filter = FindingFilter::new(&FilterFlags::default());
    let s = varied();
    let text = render::show(&Page::plain(), &s, &filter.apply(&s), &filter, false, "").join("\n");
    assert!(text.contains(" 5 need a response."), "{text}");

    let mut one = ready();
    if let ReviewContents::Full(reviews) = &mut one.contents {
        reviews[0].findings[0].responses.clear();
    }
    let view = filter.apply(&one);
    assert_eq!(view.counts.needs_response, 1);
    let text = render::show(&Page::plain(), &one, &view, &filter, false, "").join("\n");
    assert!(text.contains(" 1 needs a response."), "{text}");
}

#[test]
fn a_response_revision_stays_dim_after_the_cyan_id() {
    let s = ready();
    let filter = FindingFilter::new(&FilterFlags::default());
    let page = Page {
        colors: true,
        width: 80,
    };
    let text = render::show(&page, &s, &filter.apply(&s), &filter, true, "").join("\n");
    let line = text
        .lines()
        .find(|l| l.contains("revision q8v1"))
        .unwrap_or_else(|| panic!("{text:?}"));
    assert!(line.contains("\u{1b}[2m · revision q8v1"), "{line:?}");
}
