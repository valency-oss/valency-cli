use std::time::Duration;

use tokio::time::Instant;

use crate::cli::CliError;
use crate::hub::{
    FailureKind, HubApi, HubError, PreparationStatus, RequestStage, ReviewReadView,
    ReviewRequestId, ReviewSelector, ReviewSnapshot, ReviewTarget,
};
use crate::next::Who;
use crate::ui::Ui;

const FAST_POLL: Duration = Duration::from_secs(5);
const FAST_FOR: Duration = Duration::from_secs(5 * 60);
const SLOW_POLL: Duration = Duration::from_secs(30);
const TRANSIENT_BUDGET: Duration = Duration::from_secs(60);
const BACKOFF: [u64; 5] = [1, 2, 4, 8, 10];
const SLOW_REVIEW: jiff::SignedDuration = jiff::SignedDuration::from_hours(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewState {
    NotRequested,
    AwaitingUpload,
    AwaitingParse,
    AwaitingRequest,
    Requested,
    Sent,
    Running,
    Delivering,
    Ready,
    Failed(FailedWhy),
    Cancelled,
    Unavailable,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailedWhy {
    Budget,
    Upload,
    Other,
}

const KEEP_CHECKING: &str = "Run this command later, or add --wait 20m to keep checking.";
const REVIEW_OPTIONS: &str = "Check Hub for review options. You can continue without this review.";

impl ReviewState {
    pub fn of(snapshot: &ReviewSnapshot) -> ReviewState {
        let ids = snapshot.review_ids();
        match snapshot.pre_request.status {
            PreparationStatus::NotVisible if ids.is_empty() => ReviewState::Unavailable,
            PreparationStatus::NotVisible => ReviewState::Ready,
            PreparationStatus::RequestUnavailable => ReviewState::Unavailable,
            PreparationStatus::UploadFailed => ReviewState::Failed(FailedWhy::Upload),
            PreparationStatus::AwaitingUpload => ReviewState::AwaitingUpload,
            PreparationStatus::AwaitingParse => ReviewState::AwaitingParse,
            PreparationStatus::AwaitingRequest => ReviewState::AwaitingRequest,
            PreparationStatus::Unknown => ReviewState::Unknown,
            PreparationStatus::None => match &snapshot.request {
                None if ids.is_empty() => ReviewState::NotRequested,
                None => ReviewState::Ready,
                Some(request) => match request.stage {
                    RequestStage::Requested => ReviewState::Requested,
                    RequestStage::Sent => ReviewState::Sent,
                    RequestStage::Running => ReviewState::Running,
                    RequestStage::Delivering => ReviewState::Delivering,
                    RequestStage::Done => match request.review {
                        Some(review) if ids.contains(&review) => ReviewState::Ready,
                        _ => ReviewState::Delivering,
                    },
                    RequestStage::Failed => ReviewState::Failed(match request.failure {
                        Some(FailureKind::Budget) => FailedWhy::Budget,
                        _ => FailedWhy::Other,
                    }),
                    RequestStage::Cancelled => ReviewState::Cancelled,
                    RequestStage::Unknown => ReviewState::Unknown,
                },
            },
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            ReviewState::NotRequested => "not_requested",
            ReviewState::AwaitingUpload => "awaiting_upload",
            ReviewState::AwaitingParse => "awaiting_parse",
            ReviewState::AwaitingRequest => "awaiting_request",
            ReviewState::Requested => "requested",
            ReviewState::Sent => "sent",
            ReviewState::Running => "running",
            ReviewState::Delivering => "delivering",
            ReviewState::Ready => "ready",
            ReviewState::Failed(_) => "failed",
            ReviewState::Cancelled => "cancelled",
            ReviewState::Unavailable => "unavailable",
            ReviewState::Unknown => "unknown",
        }
    }

    pub fn pending(self) -> bool {
        matches!(
            self,
            ReviewState::AwaitingUpload
                | ReviewState::AwaitingParse
                | ReviewState::AwaitingRequest
                | ReviewState::Requested
                | ReviewState::Sent
                | ReviewState::Running
                | ReviewState::Delivering
        )
    }

    pub fn message(self) -> &'static str {
        match self {
            ReviewState::NotRequested => "No review has been requested for this target.",
            ReviewState::AwaitingUpload => "Hub is waiting for the upload.",
            ReviewState::AwaitingParse => "Hub is reading the paper before requesting its review.",
            ReviewState::AwaitingRequest => "Hub is preparing to request the review.",
            ReviewState::Requested => "Hub is packaging the paper for review.",
            ReviewState::Sent => "The review is queued.",
            ReviewState::Running => "The reviewer is reading the paper.",
            ReviewState::Delivering => "Hub is delivering the finished review.",
            ReviewState::Ready => "The review is ready.",
            ReviewState::Failed(FailedWhy::Budget) => {
                "The review stopped after reaching its review budget."
            }
            ReviewState::Failed(FailedWhy::Upload) => {
                "The upload failed before the review could start."
            }
            ReviewState::Failed(FailedWhy::Other) => "The review did not finish.",
            ReviewState::Cancelled => "The review was cancelled.",
            ReviewState::Unavailable => "Review request status is unavailable for this target.",
            ReviewState::Unknown => "This CLI does not recognize the review stage Hub reported.",
        }
    }

    pub fn next(self, show: bool) -> (Option<&'static str>, bool, Who) {
        match self {
            ReviewState::NotRequested => (
                Some("Ask for a review during submission, or check the review options on Hub."),
                false,
                Who::Researcher,
            ),
            ReviewState::AwaitingUpload => (
                Some(
                    "Resume the submission with valency submit to finish uploading, then check \
                     this review again.",
                ),
                false,
                Who::Agent,
            ),
            ReviewState::AwaitingParse
            | ReviewState::AwaitingRequest
            | ReviewState::Requested
            | ReviewState::Sent
            | ReviewState::Running
            | ReviewState::Delivering => (Some(KEEP_CHECKING), true, Who::Agent),
            ReviewState::Ready if show => (None, false, Who::Agent),
            ReviewState::Ready => (
                Some("Run valency reviews show for this target to read the findings."),
                false,
                Who::Agent,
            ),
            ReviewState::Failed(FailedWhy::Upload) => (
                Some("Check the submission with valency status and resolve its failure."),
                false,
                Who::Agent,
            ),
            ReviewState::Failed(_) | ReviewState::Cancelled => {
                (Some(REVIEW_OPTIONS), false, Who::Researcher)
            }
            ReviewState::Unavailable => (
                Some("Check the selected version and the account's access on Hub."),
                false,
                Who::Researcher,
            ),
            ReviewState::Unknown => (
                Some("Check Hub or upgrade valency, then try again."),
                false,
                Who::Agent,
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    WaitExpired,
    Interrupted,
    RateLimited,
    HubUnavailable,
}

impl StopReason {
    pub fn key(self) -> &'static str {
        match self {
            StopReason::WaitExpired => "wait_expired",
            StopReason::Interrupted => "interrupted",
            StopReason::RateLimited => "rate_limited",
            StopReason::HubUnavailable => "hub_unavailable",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stop {
    pub reason: StopReason,
    pub retry_after: Option<Duration>,
}

#[derive(Debug, Clone)]
pub struct Observation {
    pub snapshot: Option<ReviewSnapshot>,
    pub stop: Option<Stop>,
    pub selector: ReviewSelector,
    pub request: Option<ReviewRequestId>,
}

impl Observation {
    pub fn state(&self) -> Option<ReviewState> {
        self.snapshot.as_ref().map(ReviewState::of)
    }
}

fn transient(err: &HubError) -> Option<(StopReason, Option<Duration>)> {
    match err {
        HubError::RateLimited { retry_after } => Some((StopReason::RateLimited, *retry_after)),
        HubError::Network(_) => Some((StopReason::HubUnavailable, None)),
        HubError::Api(api) if matches!(api.status, 502..=504) => {
            Some((StopReason::HubUnavailable, api.retry_after))
        }
        HubError::Unexpected {
            status: 502..=504,
            retry_after,
            ..
        } => Some((StopReason::HubUnavailable, *retry_after)),
        _ => None,
    }
}

pub struct Wait {
    pub wait: Option<Duration>,
    pub jitter: Box<dyn Fn() -> Duration>,
}

pub fn jitter() -> Duration {
    let bits = uuid::Uuid::new_v4().as_u128();
    Duration::from_millis((bits % 1001) as u64)
}

fn waiting_line(state: ReviewState, snapshot: &ReviewSnapshot) -> String {
    let asked = snapshot
        .request
        .as_ref()
        .map(|r| r.requested_at)
        .or(snapshot.pre_request.requested_at);
    let slow = asked.is_some_and(|at| jiff::Timestamp::now().duration_since(at) > SLOW_REVIEW);
    if slow {
        format!("{} This is taking longer than usual.", state.message())
    } else {
        state.message().to_owned()
    }
}

struct Episode {
    first: Instant,
    tries: usize,
    reason: StopReason,
    retry_after: Option<Duration>,
    network: Option<String>,
}

impl Episode {
    fn end(&self) -> Instant {
        self.first + TRANSIENT_BUDGET
    }
}

/// A wait that never read a snapshot and last failed to reach Hub names the cause, such as a
/// mistyped `VALENCY_HUB_URL`, instead of a bare stop.
fn unreachable(seen: &Observation, episode: Option<&Episode>) -> Option<ReadError> {
    let detail = episode?.network.as_ref()?;
    seen.snapshot
        .is_none()
        .then(|| ReadError::Initial(HubError::Network(detail.clone()).into()))
}

#[derive(Debug)]
pub enum ReadError {
    Initial(CliError),
    Subsequent(CliError),
}

impl ReadError {
    fn after(seen: &Observation, err: CliError) -> ReadError {
        match seen.snapshot {
            None => ReadError::Initial(err),
            Some(_) => ReadError::Subsequent(err),
        }
    }
}

pub async fn observe(
    hub: &impl HubApi,
    ui: &impl Ui,
    selector: ReviewSelector,
    request: Option<ReviewRequestId>,
    full: bool,
    wait: &Wait,
    interrupt: impl Future<Output = ()>,
) -> Result<Observation, ReadError> {
    tokio::pin!(interrupt);
    let start = Instant::now();
    let deadline = match wait.wait {
        Some(w) if !w.is_zero() => Some(start.checked_add(w).ok_or_else(|| {
            ReadError::Initial(CliError::Review(super::ReviewError::InputInvalid(
                "--wait is longer than this system can count".into(),
            )))
        })?),
        _ => None,
    };
    let mut seen = Observation {
        snapshot: None,
        stop: None,
        selector,
        request,
    };
    let mut episode: Option<Episode> = None;
    let mut fetched_full = false;
    loop {
        let once = wait.wait.is_none() || wait.wait == Some(Duration::ZERO);
        let view = if full && (once || fetched_full) {
            ReviewReadView::Full
        } else {
            ReviewReadView::Status
        };
        let read = hub.reviews(&seen.selector, view, seen.request);
        let answer = tokio::select! {
            biased;
            answer = read => Some(answer),
            () = &mut interrupt => None,
            () = until(deadline) => {
                if let Some(err) = unreachable(&seen, episode.as_ref()) {
                    return Err(err);
                }
                return Ok(stopped(seen, StopReason::WaitExpired, None));
            }
            () = until(episode.as_ref().map(Episode::end)) => {
                let refused = episode.as_ref().expect("only with an episode");
                if let Some(err) = unreachable(&seen, Some(refused)) {
                    return Err(err);
                }
                let (reason, retry_after) = (refused.reason, refused.retry_after);
                return Ok(stopped(seen, reason, retry_after));
            }
        };
        let Some(answer) = answer else {
            return Ok(stopped(seen, StopReason::Interrupted, None));
        };
        let snapshot = match answer {
            Ok(snapshot) => snapshot,
            Err(err) => {
                if deadline.is_none() && matches!(err, HubError::Network(_)) {
                    return Err(ReadError::after(&seen, err.into()));
                }
                let Some((reason, retry_after)) = transient(&err) else {
                    return Err(ReadError::after(&seen, err.into()));
                };
                if wait.wait.is_none() || deadline.is_none() {
                    return Ok(stopped(seen, reason, retry_after));
                }
                let refused = episode.get_or_insert(Episode {
                    first: Instant::now(),
                    tries: 0,
                    reason,
                    retry_after,
                    network: None,
                });
                let backoff = Duration::from_secs(BACKOFF[refused.tries.min(BACKOFF.len() - 1)]);
                refused.tries += 1;
                refused.reason = reason;
                refused.retry_after = retry_after;
                refused.network = match err {
                    HubError::Network(detail) => Some(detail),
                    _ => None,
                };
                let pause = retry_after.unwrap_or_default().max(backoff);
                let at = Instant::now()
                    .checked_add(pause)
                    .filter(|at| *at <= refused.end() && deadline.is_none_or(|d| *at < d));
                let Some(at) = at else {
                    if let Some(err) = unreachable(&seen, Some(refused)) {
                        return Err(err);
                    }
                    return Ok(stopped(seen, reason, retry_after));
                };
                tokio::select! {
                    () = tokio::time::sleep_until(at) => continue,
                    () = &mut interrupt => return Ok(stopped(seen, StopReason::Interrupted, None)),
                }
            }
        };
        episode = None;
        if let ReviewTarget::Version { version, .. } = snapshot.target {
            seen.selector = ReviewSelector::Version(version);
        }
        if seen.request.is_none() {
            seen.request = snapshot.request.as_ref().map(|r| r.id);
        }
        let state = ReviewState::of(&snapshot);
        let has_items = snapshot.reviews().is_some();
        seen.snapshot = Some(snapshot);
        if !state.pending() {
            if full && !has_items {
                fetched_full = true;
                continue;
            }
            ui.done_waiting();
            return Ok(seen);
        }
        fetched_full = false;
        let Some(deadline) = deadline else {
            ui.done_waiting();
            if wait.wait.is_some() {
                return Ok(stopped(seen, StopReason::WaitExpired, None));
            }
            return Ok(seen);
        };
        let line = waiting_line(state, seen.snapshot.as_ref().expect("just set"));
        ui.waiting(&line);
        let every = if start.elapsed() < FAST_FOR {
            FAST_POLL
        } else {
            SLOW_POLL
        };
        let at = Instant::now() + every + (wait.jitter)();
        if at >= deadline {
            tokio::select! {
                () = tokio::time::sleep_until(deadline) => {}
                () = &mut interrupt => {}
            }
            let reason = if Instant::now() >= deadline {
                StopReason::WaitExpired
            } else {
                StopReason::Interrupted
            };
            return Ok(stopped(seen, reason, None));
        }
        tokio::select! {
            () = tokio::time::sleep_until(at) => {}
            () = &mut interrupt => return Ok(stopped(seen, StopReason::Interrupted, None)),
        }
    }
}

fn stopped(
    mut seen: Observation,
    reason: StopReason,
    retry_after: Option<Duration>,
) -> Observation {
    seen.stop = Some(Stop {
        reason,
        retry_after,
    });
    seen
}

async fn until(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}
