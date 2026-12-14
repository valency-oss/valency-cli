use serde_json::{Map, Value, json};

use super::lifecycle::{Observation, ReviewState, StopReason};
use crate::hub::{ResponsesDone, ReviewPreparation, ReviewRequest, ReviewSnapshot, ReviewTarget};
use crate::next::Who;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub step: Option<String>,
    pub retry: bool,
    pub who: Who,
}

impl Hint {
    pub fn add_to(&self, object: &mut Map<String, Value>) {
        object.insert("next".into(), json!(self.step));
        object.insert("retry".into(), json!(self.retry));
        object.insert(
            "who".into(),
            json!(match self.who {
                Who::Agent => "agent",
                Who::Researcher => "researcher",
            }),
        );
    }
}

pub fn target(snapshot: &ReviewSnapshot) -> Value {
    let lifecycle = snapshot.lifecycle.key();
    match snapshot.target {
        ReviewTarget::Upload(submission) => json!({
            "kind": "upload", "lifecycle": lifecycle,
            "submission_id": submission.to_string(), "work_id": null,
            "work_version_id": null, "version_number": null,
        }),
        ReviewTarget::Version {
            work,
            version,
            number,
        } => json!({
            "kind": "version", "lifecycle": lifecycle, "submission_id": null,
            "work_id": work.to_string(), "work_version_id": version.to_string(),
            "version_number": number,
        }),
    }
}

pub fn pre_request(pre: &ReviewPreparation) -> Value {
    json!({ "status": pre.status.key(), "requested_at": pre.requested_at })
}

pub fn request(request: &ReviewRequest) -> Value {
    json!({
        "id": request.id.to_string(),
        "status": request.stage.key(),
        "review_id": request.review.map(|r| r.to_string()),
        "failure_kind": request.failure.map(|f| f.key()),
        "requested_at": request.requested_at,
        "sent_at": request.sent_at,
        "finished_at": request.finished_at,
    })
}

pub fn responses_done(done: Option<&ResponsesDone>) -> Value {
    done.map_or(Value::Null, |done| {
        json!({
            "done_at": done.done_at, "done_by": done.done_by, "covers_latest": done.covers_latest,
        })
    })
}

/// The one object `reviews status` prints: every key, always.
pub fn snapshot_json(seen: &Observation, message: &str, hint: &Hint) -> Value {
    let snapshot = seen.snapshot.as_ref();
    let status = match (seen.stop, seen.state()) {
        (Some(_), _) => "incomplete",
        (None, Some(state)) => state.key(),
        (None, None) => "incomplete",
    };
    let mut out = Map::new();
    out.insert("status".into(), json!(status));
    out.insert("message".into(), json!(message));
    out.insert("target".into(), snapshot.map_or(Value::Null, target));
    out.insert(
        "title".into(),
        json!(snapshot.and_then(|s| s.title.clone())),
    );
    out.insert(
        "review_url".into(),
        json!(snapshot.and_then(|s| s.review_url.clone())),
    );
    out.insert(
        "author_team".into(),
        json!(snapshot.is_some_and(|s| s.author_team)),
    );
    out.insert(
        "pre_request".into(),
        snapshot.map_or(Value::Null, |s| pre_request(&s.pre_request)),
    );
    out.insert(
        "request".into(),
        snapshot
            .and_then(|s| s.request.as_ref())
            .map_or(Value::Null, request),
    );
    out.insert(
        "review_ids".into(),
        json!(
            snapshot
                .map(|s| s
                    .review_ids()
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>())
                .unwrap_or_default()
        ),
    );
    out.insert(
        "responses_done".into(),
        responses_done(snapshot.and_then(|s| s.responses_done.as_ref())),
    );
    out.insert(
        "responses_pending".into(),
        json!(snapshot.is_some_and(|s| s.responses_pending)),
    );
    out.insert("items".into(), Value::Null);
    out.insert("counts".into(), Value::Null);
    out.insert("filters".into(), Value::Null);
    out.insert(
        "stop".into(),
        seen.stop.map_or(Value::Null, |stop| {
            json!({
                "reason": stop.reason.key(),
                "last_status": seen.state().map(ReviewState::key),
                "retry_after_seconds": stop.retry_after.map(|d| d.as_secs_f64().ceil() as u64),
            })
        }),
    );
    hint.add_to(&mut out);
    Value::Object(out)
}

pub fn stopped(seen: &Observation, again: String) -> (String, Hint) {
    let stop = seen.stop.expect("a stopped read");
    let last = seen
        .state()
        .map(|s| format!(" {}", s.message()))
        .unwrap_or_default();
    let message = match stop.reason {
        StopReason::WaitExpired => format!("Stopped waiting at the --wait limit.{last}"),
        StopReason::Interrupted => format!("Stopped on Ctrl-C.{last}"),
        StopReason::RateLimited => format!("Hub is rate limiting requests (rate_limited).{last}"),
        StopReason::HubUnavailable => {
            format!("Hub didn't answer, or is unavailable (hub_unavailable).{last}")
        }
    };
    if matches!(
        stop.reason,
        StopReason::WaitExpired | StopReason::Interrupted
    ) && let Some((step, false, who)) = seen.state().map(ReviewState::next)
    {
        return (
            message,
            Hint {
                step: step.map(str::to_owned),
                retry: false,
                who,
            },
        );
    }
    let step = match (stop.reason, stop.retry_after) {
        (StopReason::RateLimited, Some(wait)) => format!(
            "Wait {} seconds, then run {again}.",
            wait.as_secs_f64().ceil() as u64
        ),
        (StopReason::RateLimited | StopReason::HubUnavailable, None) => {
            format!("Wait a minute, then run {again}.")
        }
        (StopReason::HubUnavailable, Some(wait)) => format!(
            "Wait {} seconds, then run {again}.",
            wait.as_secs_f64().ceil() as u64
        ),
        _ => format!("Run {again} to keep waiting."),
    };
    (
        message,
        Hint {
            step: Some(step),
            retry: true,
            who: Who::Agent,
        },
    )
}
