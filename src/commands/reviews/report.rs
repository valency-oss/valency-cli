use serde_json::{Map, Value, json};

use super::filter::{FindingFilter, View};
use super::lifecycle::{Observation, ReviewState, StopReason};
use crate::hub::{
    Evidence, Finding, Opinion, Referee, RequestedReview, ResponsesDone, Review, ReviewLifecycle,
    ReviewPreparation, ReviewRequest, ReviewResponse, ReviewSnapshot, ReviewTarget,
    ValencyReviewOffer,
};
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
    target_of(snapshot.target, snapshot.lifecycle)
}

pub fn target_of(target: ReviewTarget, lifecycle: ReviewLifecycle) -> Value {
    let lifecycle = lifecycle.key();
    match target {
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

pub fn valency_review(offer: Option<&ValencyReviewOffer>) -> Value {
    offer.map_or(Value::Null, |offer| {
        json!({
            "again": offer.again,
            "available": offer.available,
            "unavailable_reason": offer.unavailable_reason,
            "next_review_at": offer.next_review_at,
        })
    })
}

pub fn requested_json(requested: &RequestedReview, message: &str, hint: &Hint) -> Value {
    let mut out = Map::new();
    out.insert("status".into(), json!(requested.outcome.key()));
    out.insert("message".into(), json!(message));
    out.insert(
        "target".into(),
        target_of(requested.target, requested.lifecycle),
    );
    out.insert(
        "request".into(),
        requested.request.as_ref().map_or(Value::Null, request),
    );
    out.insert("review_url".into(), json!(requested.review_url));
    hint.add_to(&mut out);
    Value::Object(out)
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

pub fn response(response: &ReviewResponse) -> Value {
    json!({
        "id": response.id.to_string(),
        "finding_id": response.finding_id,
        "status": response.stance.key(),
        "body": response.body,
        "author_name": response.author_name,
        "created_at": response.created_at,
        "updated_at": response.updated_at,
        "viewer_can_edit": response.viewer_can_edit,
        "revision": response.revision.as_ref().map(|r| r.as_str()),
    })
}

fn evidence(e: &Evidence) -> Value {
    json!({
        "quote": e.quote, "text_anchor": e.text_anchor, "section": e.section, "page": e.page,
        "label": e.label, "figure": e.figure, "table": e.table, "equation": e.equation,
    })
}

fn finding(finding: &Finding, state: &str) -> Value {
    json!({
        "id": finding.id.as_str(),
        "kind": finding.kind.key(),
        "title": finding.title,
        "text": finding.text,
        "severity": finding.severity.as_ref().map(|s| s.key()),
        "tags": finding.tags,
        "probability": finding.probability,
        "evidence": finding.evidence.iter().map(evidence).collect::<Vec<_>>(),
        "addresses": finding.addresses,
        "suggested_edits": finding.suggested_edits.iter()
            .map(|e| json!({ "original": e.original, "replacement": e.replacement }))
            .collect::<Vec<_>>(),
        "answerable": finding.answerable,
        "response_state": state,
        "responses": finding.responses.iter().map(response).collect::<Vec<_>>(),
    })
}

fn referee(r: &Referee) -> Value {
    json!({
        "referee_type": r.referee_type, "system": r.system, "system_version": r.system_version,
        "materials": r.materials, "retrieval_used": r.retrieval_used,
    })
}

fn opinion(o: &Opinion) -> Value {
    json!({
        "opinion_summary": o.opinion_summary, "stance": o.stance,
        "recommendation": o.recommendation, "revision_requirement": o.revision_requirement,
        "rationale": o.rationale,
    })
}

fn item(review: &Review, findings: Vec<Value>, unmatched: &[ReviewResponse]) -> Value {
    json!({
        "id": review.id.to_string(),
        "received_at": review.received_at,
        "referees": review.referees.iter().map(referee).collect::<Vec<_>>(),
        "work_summary": review.work_summary,
        "work_summary_claims": review.work_summary_claims,
        "author": review.opinion.as_ref().map(opinion),
        "findings": findings,
        "unmatched_responses": unmatched.iter().map(response).collect::<Vec<_>>(),
        "accepts_responses": review.accepts_responses,
        "viewer_can_respond": review.viewer_can_respond,
    })
}

pub fn items(view: &View<'_>) -> Value {
    view.reviews
        .iter()
        .map(|r| {
            let findings = r
                .findings
                .iter()
                .map(|f| finding(f.finding, f.state.key()))
                .collect();
            item(r.review, findings, r.unmatched)
        })
        .collect()
}

pub fn snapshot_json(
    seen: &Observation,
    shown: Option<(&View<'_>, &FindingFilter)>,
    message: &str,
    hint: &Hint,
) -> Value {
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
    out.insert(
        "valency_review".into(),
        valency_review(snapshot.and_then(|s| s.valency_review.as_ref())),
    );
    let (items, counts, filters) = match shown {
        Some((view, filter)) => (items(view), view.counts.json(), filter.json()),
        None => (Value::Null, Value::Null, Value::Null),
    };
    out.insert("items".into(), items);
    out.insert("counts".into(), counts);
    out.insert("filters".into(), filters);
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
