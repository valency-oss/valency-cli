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
            "needs_response": 5, "needs_response_shown": 0,
        })
    );
    let text = render::show(&Page::plain(), &s, &view, &narrowed, false, "").join("\n");
    assert!(
        text.contains(
            "Showing 1 of 8 findings from 1 review. 0 shown need a response (5 overall)."
        ),
        "{text}"
    );
    let major = FindingFilter::new(&FilterFlags {
        min_severity: Some(Level::Major),
        ..Default::default()
    });
    let major_view = major.apply(&s);
    assert_eq!(major_view.counts.needs_response, 5);
    assert_eq!(major_view.counts.needs_response_shown, 1);
    let major_text = render::show(&Page::plain(), &s, &major_view, &major, false, "").join("\n");
    assert!(
        major_text.contains("1 shown needs a response (5 overall)."),
        "{major_text}"
    );
    let minor = FindingFilter::new(&FilterFlags {
        min_severity: Some(Level::Minor),
        ..Default::default()
    });
    let minor_view = minor.apply(&s);
    assert_eq!(minor_view.counts.needs_response, 5);
    assert_eq!(minor_view.counts.needs_response_shown, 2);
    let minor_text = render::show(&Page::plain(), &s, &minor_view, &minor, false, "").join("\n");
    assert!(
        minor_text.contains("2 shown need a response (5 overall)."),
        "{minor_text}"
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

    let finding = &s.reviews().unwrap()[0].findings[0];
    let view = filter::FindingView {
        finding,
        state: ResponseState::NeedsResponse,
    };
    let walk = render::one_finding(&Page::plain(), &view).join("\n");
    assert!(
        walk.contains("Two, the half that asks the question"),
        "{walk}"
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
        "valency_review",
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

mod writes {
    use super::*;
    use crate::hub::fake::RESPONSE;
    use crate::ui::fake::Reply;

    fn exact() -> TargetFlags {
        TargetFlags {
            version: Some(VERSION.0),
            ..TargetFlags::default()
        }
    }

    fn one(status: Option<ResponseStance>, body: Option<&str>) -> RespondOptions {
        RespondOptions {
            target: exact(),
            filters: FilterFlags {
                reviews: vec![REVIEW.0],
                findings: vec!["weakness-1".into()],
                ..FilterFlags::default()
            },
            response_id: Some(RESPONSE.0),
            status,
            body: body.map(|b| BodySource::Text(b.into())),
            batch: None,
            json: true,
        }
    }

    fn posted(created: bool) -> PostedResponse {
        PostedResponse {
            response: fake::review_response(),
            created,
        }
    }

    fn writes(hub: &FakeHub) -> Vec<Call> {
        hub.calls()
            .into_iter()
            .filter(|c| !matches!(c, Call::Reviews { .. }))
            .collect()
    }

    #[tokio::test]
    async fn one_response_from_flags_posts_to_the_exact_target_with_its_id() {
        let hub = FakeHub::default()
            .reviews_replies([Ok(ready())])
            .post_response_replies([Ok(posted(true))]);
        let options = one(Some(ResponseStance::WillAddress), Some("We will state it."));

        let exit = respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            options,
            never(),
        )
        .await
        .unwrap();

        assert_eq!(exit, Exit::Ok);
        assert_eq!(
            writes(&hub),
            [Call::PostResponse {
                scope: ReviewScope::Version(VERSION),
                review: REVIEW,
                new: NewResponse {
                    id: RESPONSE,
                    finding: FindingId::parse("weakness-1").unwrap(),
                    stance: ResponseStance::WillAddress,
                    body: ResponseBody::parse("We will state it.").unwrap(),
                },
            }]
        );
    }

    #[tokio::test]
    async fn one_response_takes_one_review_and_one_finding() {
        let hub = FakeHub::default();
        for (reviews, findings) in [
            (
                vec![REVIEW.0, Uuid::new_v4()],
                vec!["weakness-1".to_owned()],
            ),
            (
                vec![REVIEW.0],
                vec!["weakness-1".into(), "weakness-2".into()],
            ),
        ] {
            let mut options = one(Some(ResponseStance::Clarified), Some("x"));
            options.filters.reviews = reviews;
            options.filters.findings = findings;
            let err = respond(&hub, &Script::default(), Path::new("."), options, never())
                .await
                .unwrap_err();
            assert_eq!(err.code(), "review_input_invalid");
            assert_eq!(Exit::from(&err), Exit::Usage);
            assert!(
                err.to_string()
                    .contains("one response takes exactly one --review and one --finding"),
                "{err}"
            );
        }
        assert!(hub.calls().is_empty());
    }

    #[tokio::test]
    async fn a_missing_flag_names_why_it_wasnt_asked_for() {
        let cases = [
            (Script::without_terminal(), true, "without a terminal"),
            (Script::default(), true, "with --json nothing is asked"),
            (
                Script::default(),
                false,
                "the rest of the response comes from flags",
            ),
        ];
        for (ui, json, why) in cases {
            let mut options = one(Some(ResponseStance::Clarified), None);
            options.json = json;
            let err = respond(&FakeHub::default(), &ui, Path::new("."), options, never())
                .await
                .unwrap_err();
            assert_eq!(err.code(), "review_input_required");
            assert!(err.to_string().contains(why), "{json}: {err}");
            if ui.is_terminal() {
                assert!(!err.to_string().contains("without a terminal"), "{err}");
            }
        }
        let mut editing = change(None, Some(ResponseStance::Addressed));
        editing.json = true;
        let err = edit(
            &FakeHub::default(),
            &Script::default(),
            Path::new("."),
            editing,
            never(),
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("with --json nothing is asked"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn without_a_terminal_every_input_is_a_flag_and_the_target_exact() {
        let hub = FakeHub::default();
        let err = respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            one(None, None),
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "review_input_required");
        assert_eq!(Exit::from(&err), Exit::Usage);
        assert!(
            err.to_string()
                .contains("--status STANCE, --body TEXT or --body-file FILE"),
            "{err}"
        );

        let mut loose = one(Some(ResponseStance::Clarified), Some("x"));
        loose.target = TargetFlags {
            work: Some(WorkKey::parse("W_7h3pd2qa").unwrap()),
            ..TargetFlags::default()
        };
        let err = respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            loose,
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "review_exact_target_required");
        assert!(hub.calls().is_empty());
    }

    #[tokio::test]
    async fn a_left_off_response_id_is_made_and_a_bad_finding_sends_nothing() {
        let hub = FakeHub::default()
            .reviews_replies([Ok(ready())])
            .post_response_replies([Ok(posted(true))]);
        let mut options = one(Some(ResponseStance::Clarified), Some("Because."));
        options.response_id = None;
        respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            options,
            never(),
        )
        .await
        .unwrap();
        let Call::PostResponse { new, .. } = &writes(&hub)[0] else {
            panic!()
        };
        assert_eq!(new.id.0.get_version_num(), 4);

        let hub = FakeHub::default().reviews_replies([Ok(ready())]);
        let mut options = one(Some(ResponseStance::Clarified), Some("Because."));
        options.filters.findings = vec!["weakness-9".into()];
        let err = respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            options,
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "review_selection_invalid");
        assert!(writes(&hub).is_empty());
    }

    #[tokio::test]
    async fn a_lost_answer_is_uncertain_and_a_refusal_is_hubs() {
        let hub = FakeHub::default()
            .reviews_replies([Ok(ready())])
            .post_response_replies([Err(HubError::Network("connection reset".into()))]);
        let err = respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            one(Some(ResponseStance::Addressed), Some("Done.")),
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "review_write_uncertain");
        assert_eq!(Exit::from(&err), Exit::Incomplete);
        let json = err.json();
        assert_eq!(json["error"]["response_id"], RESPONSE.to_string());
        assert_eq!(json["error"]["work_version_id"], VERSION.to_string());
        assert_eq!(
            (&json["error"]["retry"], &json["error"]["who"]),
            (&json!(true), &json!("agent"))
        );

        let hub = FakeHub::default()
            .reviews_replies([Ok(ready())])
            .post_response_replies([Err(fake::api_error(409, "review_response_id_conflict"))]);
        let err = respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            one(Some(ResponseStance::Addressed), Some("Done.")),
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "review_response_id_conflict");
        assert_eq!(Exit::from(&err), Exit::Error);
    }

    fn batch_file(dir: &TempDir, body: serde_json::Value) -> std::path::PathBuf {
        let path = dir.path().join("replies.json");
        std::fs::write(&path, body.to_string()).unwrap();
        path
    }

    fn entry(id: u128, finding: &str, body: &str) -> serde_json::Value {
        json!({
            "response_id": Uuid::from_u128(id), "review_id": REVIEW.0, "finding_id": finding,
            "status": "will_address", "body": body,
        })
    }

    #[test]
    fn an_uncertain_cause_never_carries_hubs_own_code() {
        use crate::commands::reviews::UncertainCause as C;
        assert_eq!(
            C::from_server_code("hub_unavailable").key(),
            "hub_unavailable"
        );
        assert_eq!(
            C::from_server_code("identity_unavailable").key(),
            "identity_unavailable"
        );
        assert_eq!(
            C::from_server_code("unpublished words").key(),
            "hub_server_error"
        );
    }

    #[test]
    fn a_body_file_takes_the_longest_reply_hub_takes_and_no_more() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("reply.md");
        let longest = format!("{}\r\n", "\u{1F600}".repeat(crate::hub::MAX_BODY_CHARS));
        std::fs::write(&path, &longest).unwrap();
        let read = BodySource::File(path.clone()).read().unwrap();
        assert_eq!(read.as_str().chars().count(), crate::hub::MAX_BODY_CHARS);

        std::fs::write(&path, format!("{longest}x")).unwrap();
        let err = BodySource::File(path).read().unwrap_err();
        assert!(err.to_string().contains("is over 40002 bytes"), "{err}");
    }

    #[test]
    fn a_batch_file_is_checked_whole_without_echoing_bodies() {
        let parse = |v: serde_json::Value| respond::parse_batch(v.to_string().as_bytes());
        assert_eq!(
            parse(json!({ "version": 1, "responses": [entry(1, "weakness-1", "ok")] }))
                .unwrap()
                .len(),
            1
        );
        for (file, says) in [
            (
                json!({ "version": 2, "responses": [entry(1, "w", "ok")] }),
                "version 2",
            ),
            (json!({ "version": 1, "responses": [] }), "0 entries"),
            (
                json!({ "version": 1, "responses": [entry(1, "w", "a"), entry(1, "w", "b")] }),
                "responses[1].response_id repeats",
            ),
            (
                json!({ "version": 1, "responses": [entry(1, "w", "   ")] }),
                "responses[0].body",
            ),
            (
                json!({ "version": 1, "responses": [entry(1, "", "x")] }),
                "responses[0].finding_id",
            ),
            (
                json!({ "version": 1, "extra": true, "responses": [] }),
                "doesn't match the format",
            ),
        ] {
            let err = parse(file).unwrap_err().to_string();
            assert!(err.contains(says), "{says:?} in {err}");
        }
        let mut item = entry(1, "w", "secret words");
        item["status"] = json!("agreed");
        let err = parse(json!({ "version": 1, "responses": [item] }))
            .unwrap_err()
            .to_string();
        assert!(!err.contains("secret"), "{err}");
        let many: Vec<_> = (0..101).map(|i| entry(i, "w", "x")).collect();
        assert!(parse(json!({ "version": 1, "responses": many })).is_err());
    }

    #[tokio::test]
    async fn a_batch_posts_in_order_and_stops_at_the_first_failure() {
        let dir = TempDir::new().unwrap();
        let file = batch_file(
            &dir,
            json!({ "version": 1, "responses": [
                entry(1, "weakness-1", "one"), entry(2, "weakness-1", "two"),
                entry(3, "weakness-1", "three"),
            ]}),
        );
        let hub = FakeHub::default()
            .reviews_replies([Ok(ready())])
            .post_response_replies([
                Ok(posted(false)),
                Err(fake::api_error(409, "review_responses_closed")),
            ]);
        let options = RespondOptions {
            batch: Some(file.clone()),
            ..one(None, None)
        };

        let exit = respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            options,
            never(),
        )
        .await
        .unwrap();

        assert_eq!(exit, Exit::Error);
        assert_eq!(writes(&hub).len(), 2, "the third isn't attempted");

        let hub = FakeHub::default()
            .reviews_replies([Ok(ready())])
            .post_response_replies([Ok(posted(true)), Err(HubError::Network("reset".into()))]);
        let options = RespondOptions {
            batch: Some(file.clone()),
            ..one(None, None)
        };
        let exit = respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            options,
            never(),
        )
        .await
        .unwrap();
        assert_eq!(exit, Exit::Incomplete);

        let hub = FakeHub::default()
            .reviews_replies([Ok(ready())])
            .post_response_replies([Ok(posted(true))]);
        let options = RespondOptions {
            batch: Some(file),
            ..one(None, None)
        };
        let exit = respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            options,
            never(),
        )
        .await
        .unwrap();
        assert_eq!(exit, Exit::Ok);
        assert_eq!(writes(&hub).len(), 3);
    }

    #[tokio::test]
    async fn a_batch_names_unknown_findings_before_sending_any() {
        let dir = TempDir::new().unwrap();
        let file = batch_file(
            &dir,
            json!({ "version": 1, "responses": [entry(1, "weakness-1", "a"), entry(2, "nope", "b")] }),
        );
        let hub = FakeHub::default().reviews_replies([Ok(ready())]);
        let options = RespondOptions {
            batch: Some(file),
            ..one(None, None)
        };
        let err = respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            options,
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "review_selection_invalid");
        assert!(writes(&hub).is_empty());
    }

    const REV: &str = "-8v1nYbKXJ9m3FQx2c0wT7dLr5uHeZ4aPjS6gNoBi1k";

    #[tokio::test]
    async fn a_loose_target_with_json_or_yes_at_a_terminal_isnt_blamed_on_the_terminal() {
        let hub = FakeHub::default();
        let loose = || TargetFlags {
            work: Some(WorkKey::parse("W_7h3pd2qa").unwrap()),
            ..TargetFlags::default()
        };
        let mut edited = change(Some(REV), Some(ResponseStance::Addressed));
        edited.target = loose();
        let mut deleted = change(Some(REV), None);
        deleted.target = loose();
        deleted.json = false;
        let errs = [
            edit(&hub, &Script::default(), Path::new("."), edited, never())
                .await
                .unwrap_err(),
            delete(
                &hub,
                &Script::default(),
                Path::new("."),
                deleted,
                true,
                never(),
            )
            .await
            .unwrap_err(),
        ];
        for err in errs {
            assert_eq!(err.code(), "review_exact_target_required");
            let text = err.to_string();
            assert!(!text.contains("Without a terminal"), "{text}");
            assert!(
                text.contains("Unless the write is confirmed at a terminal prompt"),
                "{text}"
            );
        }
        assert!(hub.calls().is_empty());
    }

    /// The loose targets a terminal write may name: `--work`, and the `[hub]` table.
    fn loose_targets() -> Vec<(TargetFlags, Option<TempDir>)> {
        let work = TargetFlags {
            work: Some(WorkKey::parse("W_7h3pd2qa").unwrap()),
            ..TargetFlags::default()
        };
        let table = folder(&format!("[hub]\nsubmission = \"{SUBMISSION}\"\n"));
        vec![(work, None), (TargetFlags::default(), Some(table))]
    }

    fn at(dir: &Option<TempDir>) -> &Path {
        dir.as_ref().map_or(Path::new("."), TempDir::path)
    }

    #[tokio::test]
    async fn a_terminal_no_sends_nothing_and_a_yes_writes_to_the_scope_read_resolved() {
        let resolved = ReviewScope::Version(VERSION);
        for answer in [false, true] {
            for (target, dir) in loose_targets() {
                let hub = FakeHub::default()
                    .reviews_replies([Ok(ready())])
                    .post_response_replies([Ok(posted(true))])
                    .edit_response_replies([Ok(fake::review_response())])
                    .delete_response_replies([Ok(())])
                    .set_done_replies([Ok(ready().responses_done)]);
                let mut posting = one(Some(ResponseStance::Clarified), Some("It holds."));
                posting.target = target.clone();
                posting.json = false;
                let mut editing = change(Some(REV), Some(ResponseStance::Addressed));
                editing.body = Some(BodySource::Text("It holds now.".into()));
                editing.target = target.clone();
                editing.json = false;
                let mut deleting = change(Some(REV), None);
                deleting.target = target.clone();
                deleting.json = false;
                let marking = DoneOptions {
                    target,
                    seen: vec![REVIEW.0],
                    undo: false,
                    json: false,
                };
                let ui = Script::answering([answer; 4]);
                let results = [
                    respond(&hub, &ui, at(&dir), posting, never()).await,
                    edit(&hub, &ui, at(&dir), editing, never()).await,
                    delete(&hub, &ui, at(&dir), deleting, false, never()).await,
                    done(&hub, &ui, at(&dir), marking, false, never()).await,
                ];
                if answer {
                    for result in results {
                        assert_eq!(result.unwrap(), Exit::Ok);
                    }
                    let scopes: Vec<ReviewScope> = writes(&hub)
                        .into_iter()
                        .map(|call| match call {
                            Call::PostResponse { scope, .. }
                            | Call::EditResponse { scope, .. }
                            | Call::DeleteResponse { scope, .. }
                            | Call::SetDone { scope, .. } => scope,
                            other => panic!("{other:?}"),
                        })
                        .collect();
                    assert_eq!(scopes, [resolved; 4]);
                    assert!(matches!(
                        writes(&hub).last(),
                        Some(Call::SetDone {
                            change: CompletionChange::Acknowledge(_),
                            ..
                        })
                    ));
                } else {
                    for result in results {
                        let err = result.unwrap_err();
                        assert_eq!(err.code(), "interrupted");
                        assert_eq!(Exit::from(&err), Exit::Incomplete);
                    }
                    assert!(writes(&hub).is_empty(), "{:?}", writes(&hub));
                }
            }
        }
    }

    fn change(revision: Option<&str>, status: Option<ResponseStance>) -> ChangeOptions {
        ChangeOptions {
            target: exact(),
            review: Some(REVIEW.0),
            response: Some(RESPONSE.0),
            revision: revision.map(str::to_owned),
            status,
            body: None,
            json: true,
        }
    }

    #[tokio::test]
    async fn an_edit_and_a_delete_send_the_given_revision() {
        let hub = FakeHub::default()
            .edit_response_replies([Ok(fake::review_response())])
            .delete_response_replies([Ok(())]);
        let ui = Script::without_terminal();

        edit(
            &hub,
            &ui,
            Path::new("."),
            change(Some(REV), Some(ResponseStance::Addressed)),
            never(),
        )
        .await
        .unwrap();
        let unconfirmed = delete(
            &hub,
            &ui,
            Path::new("."),
            change(Some(REV), None),
            false,
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(unconfirmed.code(), "confirmation_needed");

        let revision = ResponseRevision::parse(REV).unwrap();
        assert_eq!(
            writes(&hub),
            [Call::EditResponse {
                scope: ReviewScope::Version(VERSION),
                review: REVIEW,
                response: RESPONSE,
                revision,
                patch: ResponsePatch::new(Some(ResponseStance::Addressed), None).unwrap(),
            }]
        );
        let err = edit(
            &hub,
            &ui,
            Path::new("."),
            change(None, Some(ResponseStance::Addressed)),
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "review_input_required");
        assert!(err.to_string().contains("--if-revision"), "{err}");
    }

    #[tokio::test]
    async fn delete_with_yes_sends_it() {
        let hub = FakeHub::default().delete_response_replies([Ok(())]);
        let ui = Script::answering([true]);
        let mut options = change(Some(&format!("\"{REV}\"")), None);
        options.json = true;
        delete(&hub, &ui, Path::new("."), options, true, never())
            .await
            .unwrap();
        assert!(
            matches!(&writes(&hub)[0], Call::DeleteResponse { revision, .. } if revision.as_str() == REV)
        );
    }

    #[tokio::test]
    async fn done_names_the_reviews_read_and_undo_clears() {
        let hub = FakeHub::default().set_done_replies([Ok(fake::review_snapshot().responses_done)]);
        let ui = Script::answering([true, true]);
        let seen = DoneOptions {
            target: exact(),
            seen: vec![REVIEW.0, REVIEW.0],
            undo: false,
            json: true,
        };
        let clear = DoneOptions {
            target: exact(),
            seen: vec![],
            undo: true,
            json: true,
        };
        done(&hub, &ui, Path::new("."), seen, true, never())
            .await
            .unwrap();
        done(&hub, &ui, Path::new("."), clear, true, never())
            .await
            .unwrap();
        assert_eq!(
            writes(&hub),
            [
                Call::SetDone {
                    scope: ReviewScope::Version(VERSION),
                    change: CompletionChange::Acknowledge(SeenReviews::new([REVIEW]).unwrap()),
                },
                Call::SetDone {
                    scope: ReviewScope::Version(VERSION),
                    change: CompletionChange::Clear,
                },
            ]
        );

        let unseen = DoneOptions {
            target: exact(),
            seen: vec![],
            undo: false,
            json: true,
        };
        let err = done(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            unseen,
            true,
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "review_input_required");
        assert!(err.to_string().contains("--seen-review"), "{err}");
    }

    #[tokio::test]
    async fn a_lost_post_with_a_made_up_id_says_to_rerun_with_that_id() {
        let hub = FakeHub::default()
            .reviews_replies([Ok(ready())])
            .post_response_replies([Err(HubError::Network("reset".into())), Ok(posted(false))]);
        let mut options = one(Some(ResponseStance::Addressed), Some("private reply words"));
        options.response_id = None;
        let err = respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            options,
            never(),
        )
        .await
        .unwrap_err();
        let Call::PostResponse { new, .. } = &writes(&hub)[0] else {
            panic!()
        };
        let id = new.id;
        assert_eq!(Exit::from(&err), Exit::Incomplete);
        let json = err.json()["error"].clone();
        assert_eq!(json["retry"], false, "the command must change");
        assert_eq!(json["response_id"], id.to_string());
        assert_eq!(json["response_id_generated"], true);
        assert_eq!(json["finding_id"], "weakness-1");
        assert_eq!(json["response_status"], "addressed");
        assert!(json["next"].as_str().unwrap().contains("--response-id"));
        let text = err.to_string();
        assert!(
            text.contains(&format!(
                "valency reviews respond --version {VERSION} --review {REVIEW} --finding \
                 weakness-1 --status addressed --response-id {id}"
            )),
            "{text}"
        );
        assert!(!text.contains("private") && !json.to_string().contains("private"));

        let mut rerun = one(Some(ResponseStance::Addressed), Some("private reply words"));
        rerun.response_id = Some(id.0);
        respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            rerun,
            never(),
        )
        .await
        .unwrap();
        let ids: Vec<ResponseId> = writes(&hub)
            .iter()
            .map(|c| match c {
                Call::PostResponse { new, .. } => new.id,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(ids, [id, id]);
    }

    #[tokio::test]
    async fn a_lost_edit_delete_or_done_says_to_read_back_first() {
        let lost = || HubError::Network("reset".into());
        let hub = FakeHub::default()
            .edit_response_replies([Err(lost())])
            .delete_response_replies([Err(lost())])
            .set_done_replies([Err(lost())]);
        let ui = Script::without_terminal();
        let seen = DoneOptions {
            target: exact(),
            seen: vec![REVIEW.0],
            undo: false,
            json: true,
        };
        let errs = [
            edit(
                &hub,
                &ui,
                Path::new("."),
                change(Some(REV), Some(ResponseStance::Addressed)),
                never(),
            )
            .await
            .unwrap_err(),
            delete(
                &hub,
                &ui,
                Path::new("."),
                change(Some(REV), None),
                true,
                never(),
            )
            .await
            .unwrap_err(),
            done(&hub, &ui, Path::new("."), seen, true, never())
                .await
                .unwrap_err(),
        ];
        for err in errs {
            assert_eq!(err.code(), "review_write_uncertain");
            assert_eq!(Exit::from(&err), Exit::Incomplete);
            assert!(!err.next().retry);
            assert!(
                err.next().step.contains("valency reviews show"),
                "{}",
                err.next().step
            );
            assert!(
                err.to_string()
                    .contains(&format!("valency reviews show --version {VERSION} --json")),
                "{err}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn ctrl_c_while_a_write_is_out_is_uncertain_and_before_it_sends_nothing() {
        let hub = || {
            FakeHub::default()
                .reviews_replies([Ok(ready())])
                .post_response_replies([Ok(posted(true))])
                .edit_response_replies([Ok(fake::review_response())])
                .delete_response_replies([Ok(())])
                .set_done_replies([Ok(ready().responses_done)])
                .review_delay(Duration::from_secs(10))
        };
        let soon = || tokio::time::sleep(Duration::from_secs(5));
        let ui = Script::without_terminal();
        let seen = || DoneOptions {
            target: exact(),
            seen: vec![REVIEW.0],
            undo: false,
            json: true,
        };
        let one_hub = hub();
        let posted = respond(
            &one_hub,
            &ui,
            Path::new("."),
            one(Some(ResponseStance::Addressed), Some("x")),
            tokio::time::sleep(Duration::from_secs(15)),
        )
        .await
        .unwrap_err();
        let edit_hub = hub();
        let edited = edit(
            &edit_hub,
            &ui,
            Path::new("."),
            change(Some(REV), Some(ResponseStance::Addressed)),
            soon(),
        )
        .await
        .unwrap_err();
        let delete_hub = hub();
        let deleted = delete(
            &delete_hub,
            &ui,
            Path::new("."),
            change(Some(REV), None),
            true,
            soon(),
        )
        .await
        .unwrap_err();
        let done_hub = hub();
        let marked = done(&done_hub, &ui, Path::new("."), seen(), true, soon())
            .await
            .unwrap_err();
        for (err, hub) in [
            (posted, one_hub),
            (edited, edit_hub),
            (deleted, delete_hub),
            (marked, done_hub),
        ] {
            assert_eq!(err.code(), "review_write_uncertain", "{err}");
            assert_eq!(err.json()["error"]["cause"], "interrupted");
            assert_eq!(writes(&hub).len(), 1);
        }
        let early = hub();
        let err = respond(
            &early,
            &ui,
            Path::new("."),
            one(Some(ResponseStance::Addressed), Some("x")),
            tokio::time::sleep(Duration::from_secs(5)),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "interrupted");
        assert!(writes(&early).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn ctrl_c_during_the_walks_post_and_done_mark_is_uncertain() {
        let script = || {
            Script::new([
                ("How are you responding", Reply::Pick("Will address")),
                ("Write the reply", Reply::Compose("We will.")),
            ])
            .with_answers([true])
        };
        let walk = || RespondOptions {
            target: exact(),
            filters: FilterFlags::default(),
            response_id: None,
            status: None,
            body: None,
            batch: None,
            json: false,
        };
        let hub = FakeHub::default()
            .reviews_replies([Ok(unanswered())])
            .post_response_replies([Ok(posted(true))]);
        let hub = hub.review_delay(Duration::from_secs(10));
        let err = respond(
            &hub,
            &script(),
            Path::new("."),
            walk(),
            tokio::time::sleep(Duration::from_secs(15)),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "review_write_uncertain", "{err}");
        assert_eq!(writes(&hub).len(), 1);

        let hub = FakeHub::default()
            .reviews_replies([Ok(unanswered()), Ok(ready())])
            .post_response_replies([Ok(posted(true))])
            .set_done_replies([Ok(ready().responses_done)])
            .review_delay(Duration::from_secs(10));
        let err = respond(
            &hub,
            &script().with_answers([true]),
            Path::new("."),
            walk(),
            tokio::time::sleep(Duration::from_secs(35)),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "review_write_uncertain", "{err}");
        assert_eq!(err.json()["error"]["response_id"], serde_json::Value::Null);
        assert!(matches!(writes(&hub).last(), Some(Call::SetDone { .. })));
    }

    #[tokio::test]
    async fn json_never_prompts_for_a_delete_or_done_mark() {
        let hub = FakeHub::default();
        let ui = Script::default();
        let err = delete(
            &hub,
            &ui,
            Path::new("."),
            change(Some(REV), None),
            false,
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "confirmation_needed");
        for undo in [false, true] {
            let options = DoneOptions {
                target: exact(),
                seen: if undo { vec![] } else { vec![REVIEW.0] },
                undo,
                json: true,
            };
            let err = done(&hub, &ui, Path::new("."), options, false, never())
                .await
                .unwrap_err();
            assert_eq!(err.code(), "confirmation_needed");
            assert_eq!(Exit::from(&err), Exit::Usage);
        }
        assert!(ui.asked.borrow().is_empty(), "nothing asked");
        assert!(hub.calls().is_empty());
    }

    #[tokio::test]
    async fn every_write_without_a_prompt_needs_an_exact_target() {
        let hub = FakeHub::default();
        let ui = Script::without_terminal();
        let loose = || TargetFlags {
            work: Some(WorkKey::parse("W_7h3pd2qa").unwrap()),
            ..TargetFlags::default()
        };
        let mut edited = change(Some(REV), Some(ResponseStance::Addressed));
        edited.target = loose();
        let mut deleted = change(Some(REV), None);
        deleted.target = loose();
        let marked = DoneOptions {
            target: loose(),
            seen: vec![REVIEW.0],
            undo: false,
            json: true,
        };
        let errs = [
            edit(&hub, &ui, Path::new("."), edited, never())
                .await
                .unwrap_err(),
            delete(&hub, &ui, Path::new("."), deleted, true, never())
                .await
                .unwrap_err(),
            done(&hub, &ui, Path::new("."), marked, true, never())
                .await
                .unwrap_err(),
        ];
        for err in errs {
            assert_eq!(err.code(), "review_exact_target_required");
        }
        assert!(hub.calls().is_empty());
    }

    #[tokio::test]
    async fn a_missing_flag_at_a_terminal_says_why_nothing_asked() {
        let hub = FakeHub::default();
        let mut partial = one(Some(ResponseStance::Addressed), None);
        partial.json = false;
        let err = respond(&hub, &Script::default(), Path::new("."), partial, never())
            .await
            .unwrap_err();
        let text = err.to_string();
        assert!(!text.contains("Without a terminal"), "{text}");
        assert!(text.contains("once --status, --body"), "{text}");

        let yes = DoneOptions {
            target: exact(),
            seen: vec![],
            undo: false,
            json: false,
        };
        let err = done(&hub, &Script::default(), Path::new("."), yes, true, never())
            .await
            .unwrap_err();
        let text = err.to_string();
        assert!(!text.contains("Without a terminal"), "{text}");
        assert!(text.contains("with --yes"), "{text}");
        assert!(hub.calls().is_empty());
    }

    #[tokio::test]
    async fn one_response_refuses_the_walks_filters() {
        let hub = FakeHub::default();
        for filters in [
            FilterFlags {
                kinds: vec![KindFlag::Comment],
                ..FilterFlags::default()
            },
            FilterFlags {
                needs_response: true,
                ..FilterFlags::default()
            },
            FilterFlags {
                min_severity: Some(Level::Major),
                ..FilterFlags::default()
            },
        ] {
            let mut options = one(Some(ResponseStance::Addressed), Some("x"));
            options.filters.kinds = filters.kinds;
            options.filters.needs_response = filters.needs_response;
            options.filters.min_severity = filters.min_severity;
            let err = respond(
                &hub,
                &Script::without_terminal(),
                Path::new("."),
                options,
                never(),
            )
            .await
            .unwrap_err();
            assert_eq!(err.code(), "review_input_invalid");
            assert_eq!(Exit::from(&err), Exit::Usage);
        }
        assert!(hub.calls().is_empty());
    }

    #[tokio::test]
    async fn replies_to_strengths_say_the_web_may_not_show_them() {
        let mut strength = unanswered();
        if let ReviewContents::Full(reviews) = &mut strength.contents {
            reviews[0].findings[0].kind = FindingKind::Strength;
        }
        let note = "may not show there";

        let hub = FakeHub::default()
            .reviews_replies([Ok(strength.clone())])
            .post_response_replies([Ok(posted(true))]);
        let ui = Script::without_terminal();
        respond(
            &hub,
            &ui,
            Path::new("."),
            one(Some(ResponseStance::Clarified), Some("Thanks.")),
            never(),
        )
        .await
        .unwrap();
        assert!(ui.transcript().join("\n").contains(note));

        let hub = FakeHub::default()
            .reviews_replies([Ok(strength.clone())])
            .post_response_replies([Ok(posted(true))]);
        let ui = Script::new([
            ("How are you responding", Reply::Pick("Clarified")),
            ("Write the reply", Reply::Compose("Thanks.")),
        ])
        .with_answers([true]);
        let named = FilterFlags {
            findings: vec!["weakness-1".into()],
            ..FilterFlags::default()
        };
        let walk = RespondOptions {
            target: exact(),
            filters: named,
            response_id: None,
            status: None,
            body: None,
            batch: None,
            json: false,
        };
        respond(&hub, &ui, Path::new("."), walk, never())
            .await
            .unwrap();
        assert!(ui.transcript().join("\n").contains(note));

        let dir = TempDir::new().unwrap();
        let file = batch_file(
            &dir,
            json!({ "version": 1, "responses": [entry(1, "weakness-1", "Thanks.")] }),
        );
        let hub = FakeHub::default()
            .reviews_replies([Ok(strength)])
            .post_response_replies([Ok(posted(true))]);
        let ui = Script::without_terminal();
        let options = RespondOptions {
            batch: Some(file),
            ..one(None, None)
        };
        respond(&hub, &ui, Path::new("."), options, never())
            .await
            .unwrap();
        assert!(ui.transcript().join("\n").contains("Item 0: "));
        assert!(ui.transcript().join("\n").contains(note));
    }

    #[tokio::test]
    async fn a_nul_anywhere_in_a_batch_sends_nothing() {
        let dir = TempDir::new().unwrap();
        let file = batch_file(
            &dir,
            json!({ "version": 1, "responses": [
                entry(1, "weakness-1", "first"), entry(2, "weakness-1", "second\u{0}secret"),
            ]}),
        );
        let hub = FakeHub::default();
        let options = RespondOptions {
            batch: Some(file),
            ..one(None, None)
        };
        let err = respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            options,
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "review_input_invalid");
        let text = err.to_string();
        assert!(text.contains("responses[1].body"), "{text}");
        assert!(!text.contains("secret"), "{text}");
        assert!(hub.calls().is_empty());

        let mut nul = one(Some(ResponseStance::Addressed), Some("a\u{0}b"));
        nul.response_id = None;
        let err = respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            nul,
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "review_input_invalid");
        assert!(hub.calls().is_empty());
    }

    #[tokio::test]
    async fn a_batch_stops_as_its_failed_items_error_says() {
        let dir = TempDir::new().unwrap();
        let file = batch_file(
            &dir,
            json!({ "version": 1, "responses": [entry(1, "weakness-1", "one")] }),
        );
        let run = |reply: HubError| {
            let file = file.clone();
            async move {
                let hub = FakeHub::default()
                    .reviews_replies([Ok(ready())])
                    .post_response_replies([Err(reply)]);
                let ui = Script::without_terminal();
                let options = RespondOptions {
                    batch: Some(file),
                    ..one(None, None)
                };
                let exit = respond(&hub, &ui, Path::new("."), options, never())
                    .await
                    .unwrap();
                (exit, ui.transcript().join("\n"))
            }
        };
        let (exit, text) = run(HubError::RateLimited {
            retry_after: Some(Duration::from_secs(120)),
        })
        .await;
        assert_eq!(exit, Exit::Incomplete);
        assert!(text.contains("120 seconds"), "{text}");

        let (exit, text) = run(fake::api_error(403, "token_permission")).await;
        assert_eq!(exit, Exit::Error);
        assert!(text.contains("Settings > Access tokens"), "{text}");

        let limited = CliError::from(HubError::RateLimited { retry_after: None });
        let (status, exit, hint) = respond::batch_outcome(Some(&(0, limited)));
        assert_eq!((status, exit), ("incomplete", Exit::Incomplete));
        assert_eq!((hint.retry, hint.who), (true, crate::next::Who::Agent));
        for code in ["token_permission", "review_response_forbidden"] {
            let refused = CliError::from(fake::api_error(403, code));
            let (status, exit, hint) = respond::batch_outcome(Some(&(0, refused)));
            assert_eq!((status, exit), ("failed", Exit::Error));
            assert_eq!(
                (hint.retry, hint.who),
                (false, crate::next::Who::Researcher)
            );
        }
    }

    #[tokio::test]
    async fn an_uncertain_write_never_shows_hubs_unreadable_answer() {
        let echo = || HubError::unexpected(502, "PRIVATE-SENTINEL from the proxy");
        let hub = FakeHub::default()
            .reviews_replies([Ok(ready())])
            .post_response_replies([Err(echo())]);
        let err = respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            one(Some(ResponseStance::Addressed), Some("x")),
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "review_write_uncertain");
        assert!(!err.to_string().contains("SENTINEL"), "{err}");
        assert!(!err.json().to_string().contains("SENTINEL"));
        assert_eq!(err.json()["error"]["http_status"], 502);

        let dir = TempDir::new().unwrap();
        let file = batch_file(
            &dir,
            json!({ "version": 1, "responses": [entry(1, "weakness-1", "one")] }),
        );
        let hub = FakeHub::default()
            .reviews_replies([Ok(ready())])
            .post_response_replies([Err(echo())]);
        let ui = Script::without_terminal();
        let options = RespondOptions {
            batch: Some(file),
            ..one(None, None)
        };
        respond(&hub, &ui, Path::new("."), options, never())
            .await
            .unwrap();
        assert!(!ui.transcript().join("\n").contains("SENTINEL"));
    }

    #[tokio::test]
    async fn the_walk_offers_done_only_for_its_own_target_when_it_waits() {
        let script = || {
            Script::new([
                ("How are you responding", Reply::Pick("Will address")),
                ("Write the reply", Reply::Compose("We will.")),
            ])
            .with_answers([true])
        };
        let work = || RespondOptions {
            target: TargetFlags {
                work: Some(WorkKey::parse("W_7h3pd2qa").unwrap()),
                ..TargetFlags::default()
            },
            filters: FilterFlags::default(),
            response_id: None,
            status: None,
            body: None,
            batch: None,
            json: false,
        };
        let mut not_pending = ready();
        not_pending.responses_pending = false;
        let mut closed = ready();
        if let ReviewContents::Full(reviews) = &mut closed.contents {
            let mut other = reviews[0].clone();
            other.id = ReviewId(Uuid::from_u128(7));
            other.viewer_can_respond = false;
            other.findings[0].responses.clear();
            reviews.push(other);
        }
        let mut published = ready();
        if let ReviewContents::Full(reviews) = &mut published.contents {
            reviews[0].accepts_responses = false;
            reviews[0].findings[0].responses.clear();
        }
        for again in [not_pending, closed, published] {
            let hub = FakeHub::default()
                .reviews_replies([Ok(unanswered()), Ok(again)])
                .post_response_replies([Ok(posted(true))]);
            let ui = script();
            respond(&hub, &ui, Path::new("."), work(), never())
                .await
                .unwrap();
            assert_eq!(*ui.asked.borrow(), ["Post this reply?"], "no done offer");
            let selectors: Vec<ReviewSelector> = hub
                .calls()
                .into_iter()
                .filter_map(|c| match c {
                    Call::Reviews { selector, .. } => Some(selector),
                    _ => None,
                })
                .collect();
            assert_eq!(
                selectors[1],
                ReviewSelector::Version(VERSION),
                "the pinned version, not --work"
            );
        }

        let moved = upload(unanswered());
        let hub = FakeHub::default()
            .reviews_replies([Ok(moved), Ok(ready())])
            .post_response_replies([Ok(posted(true))]);
        let ui = script();
        let mut options = work();
        options.target = TargetFlags {
            submission: Some(SUBMISSION.0),
            ..TargetFlags::default()
        };
        respond(&hub, &ui, Path::new("."), options, never())
            .await
            .unwrap();
        assert_eq!(*ui.asked.borrow(), ["Post this reply?"]);
        assert!(ui.transcript().join("\n").contains("became a version"));
        assert!(!matches!(writes(&hub).last(), Some(Call::SetDone { .. })));
    }

    #[tokio::test]
    async fn the_response_picker_cancels_on_esc() {
        let mut two = ready();
        if let ReviewContents::Full(reviews) = &mut two.contents {
            let mut second = reviews[0].findings[0].responses[0].clone();
            second.id = ResponseId(Uuid::from_u128(5));
            reviews[0].findings[0].responses.push(second);
        }
        for deleting in [false, true] {
            let hub = FakeHub::default().reviews_replies([Ok(two.clone())]);
            let ui = Script::new([("Which response?", Reply::Cancel)]);
            let mut options = change(None, None);
            options.json = false;
            options.review = None;
            options.response = None;
            let err = if deleting {
                delete(&hub, &ui, Path::new("."), options, false, never()).await
            } else {
                edit(&hub, &ui, Path::new("."), options, never()).await
            }
            .unwrap_err();
            assert_eq!(err.code(), "interrupted");
            assert_eq!(ui.esc_cancels_from.get(), Some(0), "set before the picker");
        }
    }

    fn unanswered() -> ReviewSnapshot {
        let mut s = ready();
        if let ReviewContents::Full(reviews) = &mut s.contents {
            reviews[0].findings[0].responses.clear();
        }
        s
    }

    #[tokio::test]
    async fn the_walk_asks_writes_previews_posts_then_offers_done() {
        let hub = FakeHub::default()
            .reviews_replies([Ok(unanswered()), Ok(ready())])
            .post_response_replies([Ok(posted(true))])
            .set_done_replies([Ok(ready().responses_done)]);
        let ui = Script::new([
            (
                "How are you responding to weakness-1?",
                Reply::Pick("Will address"),
            ),
            ("Write the reply", Reply::Discard),
            (
                "How are you responding to weakness-1?",
                Reply::Pick("Will address"),
            ),
            (
                "Write the reply",
                Reply::Compose("We will state it\nin Lemma 2."),
            ),
        ])
        .with_answers([true, true]);
        let options = RespondOptions {
            target: exact(),
            filters: FilterFlags::default(),
            response_id: None,
            status: None,
            body: None,
            batch: None,
            json: false,
        };

        let exit = respond(&hub, &ui, Path::new("."), options, never())
            .await
            .unwrap();

        assert_eq!(exit, Exit::Ok);
        let w = writes(&hub);
        let Call::PostResponse { new, .. } = &w[0] else {
            panic!("{w:?}")
        };
        assert_eq!(new.body.as_str(), "We will state it\nin Lemma 2.");
        assert_eq!(new.stance, ResponseStance::WillAddress);
        assert!(matches!(
            &w[1],
            Call::SetDone {
                change: CompletionChange::Acknowledge(_),
                ..
            }
        ));
        assert_eq!(
            *ui.asked.borrow(),
            [
                "Post this reply?",
                "Mark these reviews as read and responses finished?"
            ]
        );
        let transcript = ui.transcript().join("\n");
        assert!(transcript.contains(POSTED_VISIBLE), "{transcript}");
        assert!(
            transcript.contains(&format!("── 1 of 1 · review {REVIEW} ──")),
            "{transcript}"
        );
    }

    const POSTED_VISIBLE: &str =
        "This reply may be visible with the review once the version is published.";

    fn walk(filters: FilterFlags) -> RespondOptions {
        RespondOptions {
            target: exact(),
            filters,
            response_id: None,
            status: None,
            body: None,
            batch: None,
            json: false,
        }
    }

    #[tokio::test]
    async fn a_review_that_arrives_during_the_walk_is_never_marked_done_unread() {
        let mut newer = ready();
        if let ReviewContents::Full(reviews) = &mut newer.contents {
            let mut other = reviews[0].clone();
            other.id = ReviewId(Uuid::from_u128(7));
            other.findings.clear();
            reviews.push(other);
        }
        let hub = FakeHub::default()
            .reviews_replies([Ok(unanswered()), Ok(newer)])
            .post_response_replies([Ok(posted(true))]);
        let ui = Script::new([
            ("How are you responding", Reply::Pick("Will address")),
            ("Write the reply", Reply::Compose("We will.")),
        ])
        .with_answers([true]);

        let exit = respond(
            &hub,
            &ui,
            Path::new("."),
            walk(FilterFlags::default()),
            never(),
        )
        .await
        .unwrap();

        assert_eq!(exit, Exit::Ok);
        assert_eq!(*ui.asked.borrow(), ["Post this reply?"], "no done offer");
        assert!(
            !writes(&hub)
                .iter()
                .any(|c| matches!(c, Call::SetDone { .. })),
            "{:?}",
            writes(&hub)
        );
        let transcript = ui.transcript().join("\n");
        assert!(
            transcript.contains("A newer review arrived while you were answering"),
            "{transcript}"
        );
    }

    fn done_here() -> DoneOptions {
        DoneOptions {
            target: exact(),
            seen: vec![],
            undo: false,
            json: false,
        }
    }

    #[tokio::test]
    async fn done_at_a_terminal_lists_the_reviews_then_marks_the_ones_it_read() {
        let hub = FakeHub::default()
            .reviews_replies([Ok(unanswered())])
            .set_done_replies([Ok(ready().responses_done)]);
        let ui = Script::answering([true]);

        let exit = done(&hub, &ui, Path::new("."), done_here(), false, never())
            .await
            .unwrap();

        assert_eq!(exit, Exit::Ok);
        let transcript = ui.transcript();
        for line in [
            "1 review(s):".to_owned(),
            format!("  {REVIEW} · received 2026-12-12T09:04:00Z"),
            "1 finding(s) that ask for a response have none yet.".to_owned(),
        ] {
            assert!(
                transcript.iter().any(|l| l.lines().any(|l| l == line)),
                "{line:?} in {transcript:?}"
            );
        }
        assert_eq!(*ui.asked.borrow(), [respond::DONE_QUESTION]);
        assert_eq!(
            writes(&hub),
            [Call::SetDone {
                scope: ReviewScope::Version(VERSION),
                change: CompletionChange::Acknowledge(SeenReviews::new([REVIEW]).unwrap()),
            }]
        );
    }

    #[tokio::test]
    async fn done_at_a_terminal_sends_nothing_on_no_or_without_a_review() {
        let hub = FakeHub::default().reviews_replies([Ok(ready())]);
        let ui = Script::answering([false]);
        let err = done(&hub, &ui, Path::new("."), done_here(), false, never())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "interrupted");
        assert_eq!(Exit::from(&err), Exit::Incomplete);
        assert!(writes(&hub).is_empty());

        let hub = FakeHub::default().reviews_replies([Ok(on_its_way(RequestStage::Running))]);
        let ui = Script::default();
        let err = done(&hub, &ui, Path::new("."), done_here(), false, never())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "review_responses_no_review");
        assert!(ui.asked.borrow().is_empty());
        assert!(writes(&hub).is_empty());
    }

    fn without_revision() -> ReviewSnapshot {
        let mut s = ready();
        if let ReviewContents::Full(reviews) = &mut s.contents {
            reviews[0].findings[0].responses[0].revision = None;
        }
        s
    }

    #[tokio::test]
    async fn a_response_without_a_revision_is_refused_before_any_prompt() {
        let hub = FakeHub::default().reviews_replies([Ok(without_revision())]);
        let ui =
            Script::new([("How are you responding", Reply::Pick("Skip"))]).with_answers([false]);
        let filters = FilterFlags {
            kinds: vec![KindFlag::Weakness],
            ..FilterFlags::default()
        };
        let exit = respond(&hub, &ui, Path::new("."), walk(filters), never())
            .await
            .unwrap();
        assert_eq!(exit, Exit::Ok);
        let transcript = ui.transcript().join("\n");
        assert!(
            transcript.contains("so the walk can't edit or delete it"),
            "{transcript}"
        );
        assert!(writes(&hub).is_empty());

        for deleting in [false, true] {
            let hub = FakeHub::default().reviews_replies([Ok(without_revision())]);
            let ui = Script::default();
            let mut options = change(None, None);
            options.json = false;
            let err = if deleting {
                delete(&hub, &ui, Path::new("."), options, false, never()).await
            } else {
                edit(&hub, &ui, Path::new("."), options, never()).await
            }
            .unwrap_err();
            assert_eq!(err.code(), "review_input_required");
            assert!(err.to_string().contains("--if-revision"), "{err}");
            assert!(ui.asked.borrow().is_empty());
            assert!(writes(&hub).is_empty());
        }
    }

    #[tokio::test]
    async fn the_walk_visits_a_kind_asked_for_and_says_when_filters_match_nothing() {
        let hub = FakeHub::default().reviews_replies([Ok(varied())]);
        let ui = Script::new([("How are you responding to strength-1?", Reply::Pick("Skip"))]);
        let filters = FilterFlags {
            kinds: vec![KindFlag::Strength],
            ..FilterFlags::default()
        };
        respond(&hub, &ui, Path::new("."), walk(filters), never())
            .await
            .unwrap();
        assert!(writes(&hub).is_empty());

        let hub = FakeHub::default().reviews_replies([Ok(ready())]);
        let ui = Script::default().with_answers([false]);
        let filters = FilterFlags {
            kinds: vec![KindFlag::Comment],
            ..FilterFlags::default()
        };
        respond(&hub, &ui, Path::new("."), walk(filters), never())
            .await
            .unwrap();
        let transcript = ui.transcript().join("\n");
        assert!(
            transcript.contains("No finding matched those filters."),
            "{transcript}"
        );
        assert!(
            !transcript.contains("needs a response from you"),
            "{transcript}"
        );
    }

    #[tokio::test]
    async fn a_question_starts_on_clarified_and_stop_ends_the_walk() {
        let mut s = unanswered();
        if let ReviewContents::Full(reviews) = &mut s.contents {
            reviews[0].findings[0].kind = FindingKind::Question;
        }
        let hub = FakeHub::default()
            .reviews_replies([Ok(s)])
            .post_response_replies([Ok(posted(true))]);
        let ui = Script::new([
            ("How are you responding", Reply::Enter),
            ("Write the reply", Reply::Compose("Because.")),
        ])
        .with_answers([true]);
        let options = RespondOptions {
            target: exact(),
            filters: FilterFlags::default(),
            response_id: None,
            status: None,
            body: None,
            batch: None,
            json: false,
        };
        respond(&hub, &ui, Path::new("."), options, never())
            .await
            .unwrap();
        let Call::PostResponse { new, .. } = &writes(&hub)[0] else {
            panic!()
        };
        assert_eq!(new.stance, ResponseStance::Clarified);
    }

    #[tokio::test]
    async fn an_interactive_edit_that_keeps_both_sends_nothing() {
        let hub = FakeHub::default().reviews_replies([Ok(ready())]);
        let ui = Script::new([
            ("Which stance?", Reply::Pick("Keep")),
            ("The reply?", Reply::Pick("Keep")),
        ]);
        let mut options = change(None, None);
        options.json = false;
        options.target = TargetFlags::default();
        options.target.version = Some(VERSION.0);
        edit(&hub, &ui, Path::new("."), options, never())
            .await
            .unwrap();
        assert!(writes(&hub).is_empty());
    }

    #[tokio::test]
    async fn declining_a_walk_delete_returns_to_the_finding_instead_of_aborting() {
        let hub = FakeHub::default().reviews_replies([Ok(ready())]);
        let ui = Script::new([
            (
                "How are you responding",
                Reply::Pick("Delete your response"),
            ),
            ("How are you responding", Reply::Pick("Skip")),
        ])
        .with_answers([false, false]);
        let mut options = RespondOptions {
            target: exact(),
            filters: FilterFlags::default(),
            response_id: None,
            status: None,
            body: None,
            batch: None,
            json: false,
        };
        options.filters.kinds = vec![KindFlag::Weakness];
        let exit = respond(&hub, &ui, Path::new("."), options, never())
            .await
            .unwrap();
        assert_eq!(exit, Exit::Ok);
        assert!(writes(&hub).is_empty());
    }

    #[tokio::test]
    async fn a_walk_edit_saves_the_change_and_keeps_going() {
        let hub = FakeHub::default()
            .reviews_replies([Ok(ready())])
            .edit_response_replies([Ok(posted(false).response)]);
        let ui = Script::new([
            ("How are you responding", Reply::Pick("Edit your response")),
            ("Which stance?", Reply::Pick("Addressed")),
            ("The reply?", Reply::Pick("Keep")),
        ])
        .with_answers([true, false]);
        let mut options = RespondOptions {
            target: exact(),
            filters: FilterFlags::default(),
            response_id: None,
            status: None,
            body: None,
            batch: None,
            json: false,
        };
        options.filters.kinds = vec![KindFlag::Weakness];
        let exit = respond(&hub, &ui, Path::new("."), options, never())
            .await
            .unwrap();
        assert_eq!(exit, Exit::Ok);
        assert!(matches!(
            writes(&hub).as_slice(),
            [Call::EditResponse { .. }]
        ));
    }

    #[tokio::test]
    async fn a_failed_reread_after_the_walk_keeps_its_posts_and_points_to_done() {
        let hub = FakeHub::default()
            .reviews_replies([
                Ok(unanswered()),
                Err(HubError::Network("connection reset".into())),
            ])
            .post_response_replies([Ok(posted(true))]);
        let ui = Script::new([
            ("How are you responding", Reply::Pick("Will address")),
            ("Write the reply", Reply::Compose("We will.")),
        ])
        .with_answers([true]);

        let exit = respond(
            &hub,
            &ui,
            Path::new("."),
            walk(FilterFlags::default()),
            never(),
        )
        .await
        .unwrap();

        assert_eq!(exit, Exit::Ok);
        assert!(matches!(
            writes(&hub).as_slice(),
            [Call::PostResponse { .. }]
        ));
        assert_eq!(*ui.asked.borrow(), ["Post this reply?"], "no done offer");
        let transcript = ui.transcript().join("\n");
        assert!(
            transcript.contains("The done mark couldn't be offered")
                && transcript.contains("connection reset")
                && transcript.contains("valency reviews done"),
            "{transcript}"
        );
    }

    #[tokio::test]
    async fn an_empty_reply_is_refused_and_asked_for_again() {
        let hub = FakeHub::default()
            .reviews_replies([Ok(unanswered()), Ok(ready())])
            .post_response_replies([Ok(posted(true))]);
        let ui = Script::new([
            ("How are you responding", Reply::Pick("Will address")),
            ("Write the reply", Reply::Compose("")),
            ("Write the reply", Reply::Compose("We will.")),
        ])
        .with_answers([true, false]);

        respond(
            &hub,
            &ui,
            Path::new("."),
            walk(FilterFlags::default()),
            never(),
        )
        .await
        .unwrap();

        let Call::PostResponse { new, .. } = &writes(&hub)[0] else {
            panic!("{:?}", writes(&hub))
        };
        assert_eq!(new.body.as_str(), "We will.");
        let transcript = ui.transcript().join("\n");
        assert!(
            transcript.contains("Hub won't take that: the reply is empty. Write it again."),
            "{transcript}"
        );
    }

    #[tokio::test]
    async fn an_edit_can_compose_a_new_reply() {
        let hub = FakeHub::default()
            .reviews_replies([Ok(ready())])
            .edit_response_replies([Ok(fake::review_response())]);
        let ui = Script::new([
            ("Which stance?", Reply::Pick("Keep")),
            ("The reply?", Reply::Pick("Write a new reply")),
            ("Write the reply", Reply::Compose("Now stated in Lemma 2.")),
        ])
        .with_answers([true]);
        let mut options = change(None, None);
        options.json = false;

        let exit = edit(&hub, &ui, Path::new("."), options, never())
            .await
            .unwrap();

        assert_eq!(exit, Exit::Ok);
        assert_eq!(*ui.asked.borrow(), ["Save this edit?"]);
        let w = writes(&hub);
        let [Call::EditResponse { patch, .. }] = w.as_slice() else {
            panic!("{w:?}")
        };
        assert_eq!(patch.stance(), None);
        assert_eq!(
            patch.body().map(ResponseBody::as_str),
            Some("Now stated in Lemma 2.")
        );
    }

    #[tokio::test]
    async fn the_response_picker_acts_on_the_one_picked() {
        let mut two = ready();
        let second_id = ResponseId(Uuid::from_u128(5));
        if let ReviewContents::Full(reviews) = &mut two.contents {
            let responses = &mut reviews[0].findings[0].responses;
            responses[0].stance = ReplyStance::Known(ResponseStance::Addressed);
            let mut second = responses[0].clone();
            second.id = second_id;
            second.stance = ReplyStance::Known(ResponseStance::Disputed);
            responses.push(second);
        }
        let finding = match &two.contents {
            ReviewContents::Full(reviews) => reviews[0].findings[0].id.as_str().to_owned(),
            ReviewContents::Headers(_) => unreachable!(),
        };
        let pick: &'static str = format!("{finding} · Disputed").leak();
        let hub = FakeHub::default()
            .reviews_replies([Ok(two)])
            .delete_response_replies([Ok(())]);
        let ui = Script::new([("Which response?", Reply::Pick(pick))]).with_answers([true]);
        let mut options = change(None, None);
        options.json = false;
        options.review = None;
        options.response = None;

        delete(&hub, &ui, Path::new("."), options, false, never())
            .await
            .unwrap();

        let w = writes(&hub);
        let [Call::DeleteResponse { response, .. }] = w.as_slice() else {
            panic!("{w:?}")
        };
        assert_eq!(*response, second_id);
    }

    #[tokio::test]
    async fn a_standalone_interactive_delete_confirms_and_deletes() {
        let hub = FakeHub::default()
            .reviews_replies([Ok(ready())])
            .delete_response_replies([Ok(())]);
        let ui = Script::default().with_answers([true]);
        let mut options = change(None, None);
        options.json = false;
        options.target = TargetFlags::default();
        options.target.version = Some(VERSION.0);
        let exit = delete(&hub, &ui, Path::new("."), options, false, never())
            .await
            .unwrap();
        assert_eq!(exit, Exit::Ok);
        assert!(matches!(
            writes(&hub).as_slice(),
            [Call::DeleteResponse { .. }]
        ));
    }

    #[tokio::test]
    async fn a_no_wait_read_surfaces_network_errors_instead_of_hiding_the_cause() {
        let hub = FakeHub::default()
            .reviews_replies([Err(HubError::Network("dns lookup failed".into()))]);
        let err = super::read(
            &hub,
            &Script::default(),
            Path::new("."),
            ReadOptions {
                target: exact(),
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

    #[tokio::test]
    async fn a_non_envelope_4xx_write_refusal_is_not_treated_as_uncertain() {
        let hub = FakeHub::default()
            .reviews_replies([Ok(ready())])
            .post_response_replies([Err(HubError::unexpected(403, "<html>blocked</html>"))]);
        let err = respond(
            &hub,
            &Script::without_terminal(),
            Path::new("."),
            one(Some(ResponseStance::Clarified), Some("See section 2.")),
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "hub_response_invalid");
        assert_eq!(Exit::from(&err), Exit::Error);
    }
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
            &"A newer review needs acknowledgment: read it, then run valency reviews done."
                .to_owned()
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

mod request_tests {
    use super::*;
    use crate::hub::{
        RequestedReview, ReviewLifecycle, ReviewScope, ValencyReviewOffer, ValencyReviewOutcome,
    };

    fn requested_reply(
        outcome: ValencyReviewOutcome,
        stage: Option<RequestStage>,
    ) -> RequestedReview {
        let mut req = ready().request.unwrap();
        if let Some(stage) = stage {
            req.stage = stage;
            if stage != RequestStage::Done {
                req.review = None;
                req.finished_at = None;
            }
        }
        RequestedReview {
            outcome,
            target: ReviewTarget::Version {
                work: fake::EXAMPLE_WORK,
                version: VERSION,
                number: None,
            },
            lifecycle: ReviewLifecycle::Draft,
            request: stage.map(|_| req),
            review_url: Some(format!(
                "https://hub.example/works/{}/manage",
                fake::EXAMPLE_WORK
            )),
        }
    }

    #[tokio::test]
    async fn exact_version_calls_post_directly_without_reading_status_first() {
        let hub = FakeHub::default().request_valency_review_replies([Ok(requested_reply(
            ValencyReviewOutcome::Requested,
            Some(RequestStage::Requested),
        ))]);
        let opts = RequestOptions {
            target: TargetFlags {
                version: Some(VERSION.0),
                ..TargetFlags::default()
            },
            wait: Wait {
                wait: None,
                jitter: Box::new(|| Duration::ZERO),
            },
            json: true,
        };

        let exit = request(&hub, &Script::default(), Path::new("."), opts, never())
            .await
            .unwrap();
        assert_eq!(exit, Exit::Ok);
        assert_eq!(
            hub.calls(),
            vec![Call::RequestValencyReview {
                scope: ReviewScope::Version(VERSION),
            }]
        );
    }

    #[tokio::test]
    async fn no_flag_resolves_hub_table_and_follows_finalized_submission_to_version() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("valency.toml"),
            format!(
                "[hub]\nsubmission = \"{}\"\nwork = \"{}\"\n",
                fake::SUBMISSION,
                fake::EXAMPLE_WORK
            ),
        )
        .unwrap();
        let hub = FakeHub::default()
            .reviews_replies([Ok(on_its_way(RequestStage::Failed))])
            .request_valency_review_replies([Ok(requested_reply(
                ValencyReviewOutcome::Requested,
                Some(RequestStage::Requested),
            ))]);
        let opts = RequestOptions {
            target: TargetFlags::default(),
            wait: Wait {
                wait: None,
                jitter: Box::new(|| Duration::ZERO),
            },
            json: true,
        };

        let exit = request(&hub, &Script::default(), dir.path(), opts, never())
            .await
            .unwrap();
        assert_eq!(exit, Exit::Ok);
        assert_eq!(
            hub.calls(),
            vec![
                Call::Reviews {
                    selector: ReviewSelector::Submission(fake::SUBMISSION),
                    view: ReviewReadView::Status,
                    request: None,
                },
                Call::RequestValencyReview {
                    scope: ReviewScope::Version(VERSION),
                },
            ]
        );
    }

    #[tokio::test]
    async fn implicit_target_follows_review_target_moved_once() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("valency.toml"),
            format!("[hub]\nsubmission = \"{}\"\n", fake::SUBMISSION),
        )
        .unwrap();
        let moved = fake::api_error_body(
            409,
            json!({
                "error": {
                    "code": "review_target_moved",
                    "message": "Finalized.",
                    "work_version_id": VERSION.to_string(),
                }
            }),
        );
        let hub = FakeHub::default()
            .reviews_replies([Ok(upload(preparing(PreparationStatus::None)))])
            .request_valency_review_replies([
                Err(moved),
                Ok(requested_reply(
                    ValencyReviewOutcome::Requested,
                    Some(RequestStage::Requested),
                )),
            ]);
        let opts = RequestOptions {
            target: TargetFlags::default(),
            wait: Wait {
                wait: None,
                jitter: Box::new(|| Duration::ZERO),
            },
            json: true,
        };

        let exit = request(&hub, &Script::default(), dir.path(), opts, never())
            .await
            .unwrap();
        assert_eq!(exit, Exit::Ok);
        assert_eq!(
            hub.calls(),
            vec![
                Call::Reviews {
                    selector: ReviewSelector::Submission(fake::SUBMISSION),
                    view: ReviewReadView::Status,
                    request: None,
                },
                Call::RequestValencyReview {
                    scope: ReviewScope::Submission(fake::SUBMISSION),
                },
                Call::RequestValencyReview {
                    scope: ReviewScope::Version(VERSION),
                },
            ]
        );
    }

    #[tokio::test]
    async fn request_with_wait_polls_until_ready() {
        let hub = FakeHub::default()
            .request_valency_review_replies([Ok(requested_reply(
                ValencyReviewOutcome::Requested,
                Some(RequestStage::Requested),
            ))])
            .reviews_replies([Ok(ready())]);
        let opts = RequestOptions {
            target: TargetFlags {
                version: Some(VERSION.0),
                ..TargetFlags::default()
            },
            wait: Wait {
                wait: Some(Duration::from_secs(30)),
                jitter: Box::new(|| Duration::ZERO),
            },
            json: true,
        };

        let exit = request(&hub, &Script::default(), Path::new("."), opts, never())
            .await
            .unwrap();
        assert_eq!(exit, Exit::Ok);
        assert_eq!(
            hub.calls(),
            vec![
                Call::RequestValencyReview {
                    scope: ReviewScope::Version(VERSION),
                },
                Call::Reviews {
                    selector: ReviewSelector::Version(VERSION),
                    view: ReviewReadView::Status,
                    request: Some(REQUEST),
                },
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn awaiting_parse_wait_polls_without_request_id_until_ready() {
        let mut waiting = requested_reply(ValencyReviewOutcome::AwaitingParse, None);
        waiting.target = ReviewTarget::Upload(fake::SUBMISSION);
        waiting.lifecycle = ReviewLifecycle::Upload;
        let hub = FakeHub::default()
            .request_valency_review_replies([Ok(waiting)])
            .reviews_replies([
                Ok(upload(preparing(PreparationStatus::AwaitingParse))),
                Ok(ready()),
            ]);
        let opts = RequestOptions {
            target: TargetFlags {
                submission: Some(fake::SUBMISSION.0),
                ..TargetFlags::default()
            },
            wait: Wait {
                wait: Some(Duration::from_secs(30)),
                jitter: Box::new(|| Duration::ZERO),
            },
            json: true,
        };

        let exit = request(&hub, &Script::default(), Path::new("."), opts, never())
            .await
            .unwrap();
        assert_eq!(exit, Exit::Ok);
        assert_eq!(
            hub.calls(),
            vec![
                Call::RequestValencyReview {
                    scope: ReviewScope::Submission(fake::SUBMISSION),
                },
                Call::Reviews {
                    selector: ReviewSelector::Submission(fake::SUBMISSION),
                    view: ReviewReadView::Status,
                    request: None,
                },
                Call::Reviews {
                    selector: ReviewSelector::Submission(fake::SUBMISSION),
                    view: ReviewReadView::Status,
                    request: None,
                },
            ]
        );
    }

    #[tokio::test]
    async fn implicit_version_scope_does_not_follow_review_target_moved() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("valency.toml"),
            format!("[hub]\nwork = \"{}\"\n", fake::EXAMPLE_WORK),
        )
        .unwrap();
        let other = WorkVersionId(Uuid::from_u128(0x9999));
        let moved = fake::api_error_body(
            409,
            json!({
                "error": {
                    "code": "review_target_moved",
                    "message": "Moved.",
                    "work_version_id": other.to_string(),
                }
            }),
        );
        let hub = FakeHub::default()
            .reviews_replies([Ok(on_its_way(RequestStage::Failed))])
            .request_valency_review_replies([Err(moved)]);
        let opts = RequestOptions {
            target: TargetFlags::default(),
            wait: Wait {
                wait: None,
                jitter: Box::new(|| Duration::ZERO),
            },
            json: true,
        };

        let err = request(&hub, &Script::default(), dir.path(), opts, never())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "review_target_moved");
        assert_eq!(
            hub.calls(),
            vec![
                Call::Reviews {
                    selector: ReviewSelector::Work(
                        WorkKey::parse(&fake::EXAMPLE_WORK.to_string()).unwrap(),
                    ),
                    view: ReviewReadView::Status,
                    request: None,
                },
                Call::RequestValencyReview {
                    scope: ReviewScope::Version(VERSION),
                },
            ]
        );
    }

    #[tokio::test]
    async fn weekly_limit_on_request_gives_reviews_next_step_and_keeps_timestamp() {
        let limit = fake::api_error_body(
            422,
            json!({
                "error": {
                    "code": "review_limit_reached",
                    "message": "This paper has had its 20 reviews for this week.",
                    "next_review_at": "2026-12-24T10:30:00Z",
                }
            }),
        );
        let hub = FakeHub::default().request_valency_review_replies([Err(limit)]);
        let opts = RequestOptions {
            target: TargetFlags {
                version: Some(VERSION.0),
                ..TargetFlags::default()
            },
            wait: Wait {
                wait: None,
                jitter: Box::new(|| Duration::ZERO),
            },
            json: true,
        };

        let err = request(&hub, &Script::default(), Path::new("."), opts, never())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "review_limit_reached");
        let rendered = err.to_string();
        assert!(
            rendered.contains("next_review_at: 2026-12-24T10:30:00Z"),
            "{rendered}"
        );
        let mut extra = serde_json::Map::new();
        if let CliError::Review(review_err) = &err {
            review_err.extra(&mut extra);
        } else {
            panic!("expected CliError::Review, got {err:?}");
        }
        assert_eq!(extra["next_review_at"], "2026-12-24T10:30:00Z");
        let next = err.next().step;
        assert!(next.contains("valency reviews request"), "{next}");
        assert!(!next.contains("--review-choice"), "{next}");

        for code in ["review_limit_reached", "review_retry_limit_reached"] {
            let no_time = fake::api_error_body(
                422,
                json!({
                    "error": {
                        "code": code,
                        "message": "Limit reached.",
                    }
                }),
            );
            let hub = FakeHub::default().request_valency_review_replies([Err(no_time)]);
            let opts = RequestOptions {
                target: TargetFlags {
                    version: Some(VERSION.0),
                    ..TargetFlags::default()
                },
                wait: Wait {
                    wait: None,
                    jitter: Box::new(|| Duration::ZERO),
                },
                json: true,
            };
            let err = request(&hub, &Script::default(), Path::new("."), opts, never())
                .await
                .unwrap_err();
            assert_eq!(err.code(), code);
            let next = err.next().step;
            assert!(!next.contains("next_review_at"), "{code}: {next}");
            assert!(
                next.contains("Check availability again later"),
                "{code}: {next}"
            );
        }
    }

    #[tokio::test]
    async fn explicit_submission_preserves_review_target_moved_without_second_post() {
        let moved = fake::api_error_body(
            409,
            json!({
                "error": {
                    "code": "review_target_moved",
                    "message": "Finalized.",
                    "work_version_id": VERSION.to_string(),
                }
            }),
        );
        let hub = FakeHub::default().request_valency_review_replies([Err(moved)]);
        let opts = RequestOptions {
            target: TargetFlags {
                submission: Some(fake::SUBMISSION.0),
                ..TargetFlags::default()
            },
            wait: Wait {
                wait: None,
                jitter: Box::new(|| Duration::ZERO),
            },
            json: true,
        };

        let err = request(&hub, &Script::default(), Path::new("."), opts, never())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "review_target_moved");
        assert_eq!(
            hub.calls(),
            vec![Call::RequestValencyReview {
                scope: ReviewScope::Submission(fake::SUBMISSION),
            }]
        );
    }

    #[test]
    fn failed_snapshot_uses_valency_review_offer_for_next_hint() {
        let mut failed = on_its_way(RequestStage::Failed);
        failed.valency_review = Some(ValencyReviewOffer {
            again: true,
            available: true,
            unavailable_reason: None,
            next_review_at: None,
        });
        let hint = hint_for(&failed, ReviewState::of(&failed), false, None, true);
        let step = hint.step.unwrap();
        assert!(
            step.contains(&format!(
                "valency reviews request --version {VERSION} --json"
            )),
            "{step}"
        );

        let at: jiff::Timestamp = "2026-12-24T10:31:00Z".parse().unwrap();
        failed.valency_review = Some(ValencyReviewOffer {
            again: true,
            available: false,
            unavailable_reason: Some(
                "Valency’s review of this paper has failed 5 times in the last 24 hours.".into(),
            ),
            next_review_at: Some(at),
        });
        let blocked = hint_for(&failed, ReviewState::of(&failed), false, None, true);
        let step = blocked.step.unwrap();
        assert!(
            step.contains("failed 5 times in the last 24 hours"),
            "{step}"
        );
        assert!(step.contains("2026-12-24T10:31:00Z"), "{step}");
        assert!(step.contains("continue without this review"), "{step}");

        failed.valency_review = Some(ValencyReviewOffer {
            again: true,
            available: false,
            unavailable_reason: None,
            next_review_at: Some(at),
        });
        let time_only = hint_for(&failed, ReviewState::of(&failed), false, None, true);
        let step = time_only.step.unwrap();
        assert!(step.contains("2026-12-24T10:31:00Z"), "{step}");
        assert!(step.contains("continue without this review"), "{step}");
    }
}
