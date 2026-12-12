//! A target's reviews as Hub reports them. A review belongs to one work version or one open
//! upload; a review request has its own identity and stage; a finding belongs to one review and
//! its responses are separate statements, oldest first.

use std::fmt;

use uuid::Uuid;

use super::{SubmissionId, WorkId};

macro_rules! uuid_id {
    ($($name:ident),*) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub Uuid);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    )*};
}

uuid_id!(ReviewId, ResponseId, ReviewRequestId, WorkVersionId);

/// A finding's id within its review, as the reviewer wrote it, such as `weakness-1`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FindingId(String);

impl FindingId {
    pub fn parse(raw: &str) -> Result<FindingId, String> {
        if raw.trim().is_empty() {
            return Err("a finding id can't be empty".into());
        }
        if raw.contains('\0') {
            return Err("a finding id can't hold a NUL character".into());
        }
        Ok(FindingId(raw.to_owned()))
    }

    /// As Hub sent it, unchecked.
    pub(super) fn raw(id: String) -> FindingId {
        FindingId(id)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for FindingId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A response's revision, which an edit or delete sends back as `If-Match`: 43 base64url
/// characters, as Hub makes them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResponseRevision(String);

impl ResponseRevision {
    /// The bare revision, or one already quoted as an `ETag`. Hub takes nothing else, so `*`, a
    /// weak tag or a list is refused here rather than sent.
    pub fn parse(raw: &str) -> Result<ResponseRevision, String> {
        let raw = raw.trim();
        let bare = raw
            .strip_prefix('"')
            .and_then(|r| r.strip_suffix('"'))
            .unwrap_or(raw);
        let base64url = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
        if bare.len() != 43 || !bare.bytes().all(base64url) {
            return Err(format!(
                "{raw:?} isn't a response revision: give the 43-character revision --json shows"
            ));
        }
        Ok(ResponseRevision(bare.to_owned()))
    }

    /// A revision Hub sent in JSON or an `ETag` header: any non-empty strong opaque tag (visible
    /// ASCII without `"`, `,` or `\`, not `*` or a weak tag), so newer Hub formats still pass
    /// through without silently turning into `None`.
    pub fn from_wire(raw: &str) -> Option<ResponseRevision> {
        let raw = raw.trim();
        if raw.starts_with("W/") || raw.starts_with("w/") {
            return None;
        }
        let bare = raw
            .strip_prefix('"')
            .and_then(|r| r.strip_suffix('"'))
            .unwrap_or(raw);
        let safe = |b: u8| (0x21..=0x7e).contains(&b) && !matches!(b, b'"' | b',' | b'\\');
        if bare.is_empty() || bare == "*" || !bare.bytes().all(safe) {
            return None;
        }
        Some(ResponseRevision(bare.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// As `If-Match` takes it: one strong tag.
    pub fn if_match(&self) -> String {
        format!("\"{}\"", self.0)
    }
}

impl fmt::Display for ResponseRevision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The most characters Hub takes in a response.
pub const MAX_BODY_CHARS: usize = 10_000;

/// A response's text: Markdown and TeX, 1 to 10,000 characters, not only whitespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseBody(String);

impl ResponseBody {
    pub fn parse(text: &str) -> Result<ResponseBody, String> {
        if text.trim().is_empty() {
            return Err("the reply is empty".into());
        }
        if text.contains('\0') {
            return Err("the reply holds a NUL character, which Hub doesn't take".into());
        }
        let chars = text.chars().count();
        if chars > MAX_BODY_CHARS {
            return Err(format!(
                "the reply is {chars} characters, over Hub's limit of {MAX_BODY_CHARS}"
            ));
        }
        Ok(ResponseBody(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Which reviews to read: a work by its key (its UUID or a Hub identifier such as `W_abc_v2`),
/// one exact version, or an upload, which a read follows into the version it became.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewSelector {
    Work(WorkKey),
    Version(WorkVersionId),
    Submission(SubmissionId),
}

/// A work's UUID or Hub identifier, checked so it is safe as one path segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkKey(String);

impl WorkKey {
    pub fn parse(raw: &str) -> Result<WorkKey, String> {
        let raw = raw.trim();
        if raw.is_empty()
            || raw.len() > 100
            || !raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(format!(
                "{raw:?} isn't a work id: give its UUID or its Hub identifier, such as W_7h3pd2qa"
            ));
        }
        Ok(WorkKey(raw.to_owned()))
    }
}

impl fmt::Display for WorkKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where a write goes: one exact version, or an open upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewScope {
    Version(WorkVersionId),
    Submission(SubmissionId),
}

impl ReviewScope {
    pub(super) fn path(self) -> String {
        match self {
            ReviewScope::Version(v) => format!("work-versions/{v}"),
            ReviewScope::Submission(s) => format!("submissions/{s}"),
        }
    }
}

/// `full` reads every review's findings and responses; `status` reads only their ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewReadView {
    Full,
    Status,
}

impl ReviewReadView {
    pub fn key(self) -> &'static str {
        match self {
            ReviewReadView::Full => "full",
            ReviewReadView::Status => "status",
        }
    }
}

/// What the reviews belong to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewTarget {
    Upload(SubmissionId),
    Version {
        work: WorkId,
        version: WorkVersionId,
        /// None for a draft.
        number: Option<i64>,
    },
}

impl ReviewTarget {
    pub fn scope(self) -> ReviewScope {
        match self {
            ReviewTarget::Upload(s) => ReviewScope::Submission(s),
            ReviewTarget::Version { version, .. } => ReviewScope::Version(version),
        }
    }
}

/// Only an upload and a draft take responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewLifecycle {
    Upload,
    Draft,
    Published,
    Retracted,
    Replaced,
    Unknown,
}

impl ReviewLifecycle {
    pub fn key(self) -> &'static str {
        match self {
            ReviewLifecycle::Upload => "upload",
            ReviewLifecycle::Draft => "draft",
            ReviewLifecycle::Published => "published",
            ReviewLifecycle::Retracted => "retracted",
            ReviewLifecycle::Replaced => "replaced",
            ReviewLifecycle::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewSnapshot {
    pub target: ReviewTarget,
    pub lifecycle: ReviewLifecycle,
    pub title: Option<String>,
    pub review_url: Option<String>,
    pub author_team: bool,
    pub pre_request: ReviewPreparation,
    pub request: Option<ReviewRequest>,
    pub contents: ReviewContents,
    pub responses_done: Option<ResponsesDone>,
    pub responses_pending: bool,
}

/// A status read carries every visible review's id; a full read carries the reviews.
#[derive(Debug, Clone, PartialEq)]
pub enum ReviewContents {
    Headers(Vec<ReviewId>),
    Full(Vec<Review>),
}

impl ReviewSnapshot {
    pub fn review_ids(&self) -> Vec<ReviewId> {
        match &self.contents {
            ReviewContents::Headers(ids) => ids.clone(),
            ReviewContents::Full(reviews) => reviews.iter().map(|r| r.id).collect(),
        }
    }

    pub fn reviews(&self) -> Option<&[Review]> {
        match &self.contents {
            ReviewContents::Headers(_) => None,
            ReviewContents::Full(reviews) => Some(reviews),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewPreparation {
    pub status: PreparationStatus,
    pub requested_at: Option<jiff::Timestamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreparationStatus {
    None,
    AwaitingUpload,
    AwaitingParse,
    AwaitingRequest,
    UploadFailed,
    RequestUnavailable,
    NotVisible,
    Unknown,
}

impl PreparationStatus {
    pub fn key(self) -> &'static str {
        match self {
            PreparationStatus::None => "none",
            PreparationStatus::AwaitingUpload => "awaiting_upload",
            PreparationStatus::AwaitingParse => "awaiting_parse",
            PreparationStatus::AwaitingRequest => "awaiting_request",
            PreparationStatus::UploadFailed => "upload_failed",
            PreparationStatus::RequestUnavailable => "request_unavailable",
            PreparationStatus::NotVisible => "not_visible",
            PreparationStatus::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewRequest {
    pub id: ReviewRequestId,
    pub stage: RequestStage,
    /// The review it delivered, once Hub shows it.
    pub review: Option<ReviewId>,
    pub failure: Option<FailureKind>,
    pub requested_at: jiff::Timestamp,
    pub sent_at: Option<jiff::Timestamp>,
    pub finished_at: Option<jiff::Timestamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestStage {
    Requested,
    Sent,
    Running,
    Delivering,
    Done,
    Failed,
    Cancelled,
    Unknown,
}

impl RequestStage {
    pub fn key(self) -> &'static str {
        match self {
            RequestStage::Requested => "requested",
            RequestStage::Sent => "sent",
            RequestStage::Running => "running",
            RequestStage::Delivering => "delivering",
            RequestStage::Done => "done",
            RequestStage::Failed => "failed",
            RequestStage::Cancelled => "cancelled",
            RequestStage::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    Budget,
    Other,
    Unknown,
}

impl FailureKind {
    pub fn key(self) -> &'static str {
        match self {
            FailureKind::Budget => "budget",
            FailureKind::Other => "other",
            FailureKind::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Review {
    pub id: ReviewId,
    pub received_at: jiff::Timestamp,
    pub referees: Vec<Referee>,
    pub work_summary: Option<String>,
    pub work_summary_claims: Vec<String>,
    pub opinion: Option<Opinion>,
    /// Strengths, weaknesses, questions, requested changes, then comments, each in source order.
    pub findings: Vec<Finding>,
    /// Responses whose finding this review no longer names.
    pub unmatched_responses: Vec<ReviewResponse>,
    pub accepts_responses: bool,
    pub viewer_can_respond: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Referee {
    pub referee_type: String,
    pub system: Option<String>,
    pub system_version: Option<String>,
    pub materials: Vec<String>,
    pub retrieval_used: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Opinion {
    pub opinion_summary: Option<String>,
    pub stance: Option<String>,
    pub recommendation: Option<String>,
    pub revision_requirement: Option<String>,
    pub rationale: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub id: FindingId,
    pub kind: FindingKind,
    pub title: Option<String>,
    pub text: String,
    pub severity: Option<Severity>,
    pub tags: Vec<String>,
    pub probability: Option<f64>,
    pub evidence: Vec<Evidence>,
    /// For a requested change, the findings it addresses.
    pub addresses: Vec<String>,
    pub suggested_edits: Vec<SuggestedEdit>,
    /// Authors are asked to respond to this kind: a weakness, question or requested change.
    pub answerable: bool,
    pub responses: Vec<ReviewResponse>,
}

impl Finding {
    /// The newest response by creation, ties broken by id; an edit doesn't move a response.
    pub fn latest_response(&self) -> Option<&ReviewResponse> {
        self.responses
            .iter()
            .max_by(|a, b| (a.created_at, a.id).cmp(&(b.created_at, b.id)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FindingKind {
    Strength,
    Weakness,
    Question,
    Change,
    Comment,
    Unknown,
}

impl FindingKind {
    pub fn key(self) -> &'static str {
        match self {
            FindingKind::Strength => "strength",
            FindingKind::Weakness => "weakness",
            FindingKind::Question => "question",
            FindingKind::Change => "change",
            FindingKind::Comment => "comment",
            FindingKind::Unknown => "unknown",
        }
    }
}

/// A reviewer's severity. Hub passes a value it doesn't know through, and so does this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Severity {
    Critical,
    Major,
    Minor,
    Trivial,
    Info,
    Other(String),
}

impl Severity {
    pub fn parse(raw: &str) -> Severity {
        match raw {
            "critical" => Severity::Critical,
            "major" => Severity::Major,
            "minor" => Severity::Minor,
            "trivial" => Severity::Trivial,
            "info" => Severity::Info,
            other => Severity::Other(other.to_owned()),
        }
    }

    pub fn key(&self) -> &str {
        match self {
            Severity::Critical => "critical",
            Severity::Major => "major",
            Severity::Minor => "minor",
            Severity::Trivial => "trivial",
            Severity::Info => "info",
            Severity::Other(raw) => raw,
        }
    }

    /// 4 for critical down to 0 for info; None for a value this CLI doesn't know.
    pub fn rank(&self) -> Option<u8> {
        match self {
            Severity::Critical => Some(4),
            Severity::Major => Some(3),
            Severity::Minor => Some(2),
            Severity::Trivial => Some(1),
            Severity::Info => Some(0),
            Severity::Other(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Evidence {
    pub quote: Option<String>,
    pub text_anchor: Option<String>,
    pub section: Option<String>,
    pub page: Option<i64>,
    pub label: Option<String>,
    pub figure: Option<String>,
    pub table: Option<String>,
    pub equation: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SuggestedEdit {
    pub original: Option<String>,
    pub replacement: String,
}

/// The stance a response takes, as an author sends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, clap::ValueEnum)]
#[value(rename_all = "snake_case")]
pub enum ResponseStance {
    Addressed,
    WillAddress,
    Clarified,
    Disputed,
}

impl ResponseStance {
    pub const ALL: [ResponseStance; 4] = [
        ResponseStance::Addressed,
        ResponseStance::WillAddress,
        ResponseStance::Clarified,
        ResponseStance::Disputed,
    ];

    pub fn key(self) -> &'static str {
        match self {
            ResponseStance::Addressed => "addressed",
            ResponseStance::WillAddress => "will_address",
            ResponseStance::Clarified => "clarified",
            ResponseStance::Disputed => "disputed",
        }
    }

    /// As Hub's web page names it.
    pub fn label(self) -> &'static str {
        match self {
            ResponseStance::Addressed => "Addressed",
            ResponseStance::WillAddress => "Will address",
            ResponseStance::Clarified => "Clarified",
            ResponseStance::Disputed => "Disputed",
        }
    }
}

/// A stance as Hub reports it, which may be one newer than this CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyStance {
    Known(ResponseStance),
    Unknown,
}

impl ReplyStance {
    pub fn key(self) -> &'static str {
        match self {
            ReplyStance::Known(s) => s.key(),
            ReplyStance::Unknown => "unknown",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ReplyStance::Known(s) => s.label(),
            ReplyStance::Unknown => "Responded",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewResponse {
    pub id: ResponseId,
    /// As the response names it, which for an unmatched response no finding has any more.
    pub finding_id: String,
    pub stance: ReplyStance,
    pub body: String,
    pub author_name: Option<String>,
    pub created_at: jiff::Timestamp,
    pub updated_at: Option<jiff::Timestamp>,
    pub viewer_can_edit: bool,
    /// Set only when the viewer may edit it.
    pub revision: Option<ResponseRevision>,
}

/// The author's statement that they read the reviews and finished responding.
#[derive(Debug, Clone, PartialEq)]
pub struct ResponsesDone {
    pub done_at: jiff::Timestamp,
    pub done_by: String,
    /// False once a review arrived after the mark.
    pub covers_latest: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewResponse {
    /// Chosen by the client, so sending it again replays it.
    pub id: ResponseId,
    pub finding: FindingId,
    pub stance: ResponseStance,
    pub body: ResponseBody,
}

/// An edit: a new stance, a new body, or both.
#[derive(Debug, Clone, PartialEq)]
pub struct ResponsePatch {
    stance: Option<ResponseStance>,
    body: Option<ResponseBody>,
}

impl ResponsePatch {
    /// None when it would change nothing.
    pub fn new(stance: Option<ResponseStance>, body: Option<ResponseBody>) -> Option<Self> {
        (stance.is_some() || body.is_some()).then_some(ResponsePatch { stance, body })
    }

    pub fn stance(&self) -> Option<ResponseStance> {
        self.stance
    }

    pub fn body(&self) -> Option<&ResponseBody> {
        self.body.as_ref()
    }
}

/// Mark the responses done for these reviews, every one the author read, or clear the mark.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompletionChange {
    Acknowledge(SeenReviews),
    Clear,
}

/// At least one review, each once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenReviews(Vec<ReviewId>);

impl SeenReviews {
    pub fn new(ids: impl IntoIterator<Item = ReviewId>) -> Option<SeenReviews> {
        let mut seen = Vec::new();
        for id in ids {
            if !seen.contains(&id) {
                seen.push(id);
            }
        }
        (!seen.is_empty()).then_some(SeenReviews(seen))
    }

    pub fn ids(&self) -> &[ReviewId] {
        &self.0
    }
}

/// A POST's answer: 201 for a new response, 200 for one Hub already had under this id.
#[derive(Debug, Clone, PartialEq)]
pub struct PostedResponse {
    pub response: ReviewResponse,
    pub created: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_revision_is_43_base64url_characters_bare_or_quoted_once() {
        const REV: &str = "-8v1nYbKXJ9m3FQx2c0wT7dLr5uHeZ4aPjS6gNoBi1k";
        assert_eq!(ResponseRevision::parse(REV).unwrap().as_str(), REV);
        assert_eq!(
            ResponseRevision::parse(&format!(" \"{REV}\" "))
                .unwrap()
                .as_str(),
            REV
        );
        assert_eq!(
            ResponseRevision::parse(REV).unwrap().if_match(),
            format!("\"{REV}\"")
        );
        let list = format!("\"{REV}\",\"{REV}\"");
        let weak = format!("W/\"{REV}\"");
        let doubled = format!("\"\"{REV}\"\"");
        for bad in [
            "",
            "\"\"",
            "*",
            "stale",
            "--json",
            "abc",
            &REV[1..],
            &format!("{REV}x"),
            &REV.replace('8', "+"),
            &list,
            &weak,
            &doubled,
        ] {
            assert!(ResponseRevision::parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            ResponseRevision::from_wire("\"v2-opaque-tag\"")
                .unwrap()
                .as_str(),
            "v2-opaque-tag"
        );
        for bad_wire in ["", "\"\"", "*", "W/\"tag\"", "\"a\",\"b\"", "has space"] {
            assert!(
                ResponseRevision::from_wire(bad_wire).is_none(),
                "{bad_wire:?}"
            );
        }
    }

    #[test]
    fn a_nul_character_is_refused_in_a_finding_id_and_a_body_without_echoing_it() {
        assert!(FindingId::parse("weakness\0-1").is_err());
        let err = ResponseBody::parse("private words\0more").unwrap_err();
        assert!(!err.contains("private"), "{err}");
    }

    #[test]
    fn a_body_is_one_to_ten_thousand_characters_of_text() {
        assert!(ResponseBody::parse("  \n\t").is_err());
        assert!(ResponseBody::parse("ok").is_ok());
        assert!(ResponseBody::parse(&"é".repeat(MAX_BODY_CHARS)).is_ok());
        let long = ResponseBody::parse(&"a".repeat(MAX_BODY_CHARS + 1)).unwrap_err();
        assert!(long.contains("10001 characters"), "{long}");
    }

    #[test]
    fn a_work_key_is_one_safe_path_segment() {
        for good in [
            "W_7h3pd2qa",
            "W_7h3pd2qa_v2",
            "0b6f3c2d-1e4f-4a5b-9c8d-7e6f5a4b3c2d",
        ] {
            assert!(WorkKey::parse(good).is_ok(), "{good}");
        }
        for bad in ["", "W/../x", "W_a?b", "W a", "W_%2F"] {
            assert!(WorkKey::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn seen_reviews_are_at_least_one_each_once() {
        let a = ReviewId(Uuid::from_u128(1));
        assert_eq!(SeenReviews::new([]), None);
        assert_eq!(SeenReviews::new([a, a]).unwrap().ids(), [a]);
        assert_eq!(ResponsePatch::new(None, None), None);
    }

    #[test]
    fn the_latest_response_is_by_creation_not_edit() {
        let response = |n: u128, created: &str, updated: Option<&str>| ReviewResponse {
            id: ResponseId(Uuid::from_u128(n)),
            finding_id: "w".into(),
            stance: ReplyStance::Known(ResponseStance::Addressed),
            body: "b".into(),
            author_name: None,
            created_at: created.parse().unwrap(),
            updated_at: updated.map(|u| u.parse().unwrap()),
            viewer_can_edit: false,
            revision: None,
        };
        let finding = Finding {
            id: FindingId::parse("w").unwrap(),
            kind: FindingKind::Weakness,
            title: None,
            text: "t".into(),
            severity: None,
            tags: vec![],
            probability: None,
            evidence: vec![],
            addresses: vec![],
            suggested_edits: vec![],
            answerable: true,
            responses: vec![
                response(2, "2026-12-12T10:00:00Z", None),
                response(1, "2026-12-12T09:00:00Z", Some("2026-12-12T11:00:00Z")),
                response(3, "2026-12-12T10:00:00Z", None),
            ],
        };
        assert_eq!(finding.latest_response().unwrap().id.0, Uuid::from_u128(3));
    }
}
