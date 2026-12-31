mod byline;
mod client;
mod convert;
pub mod error;
#[cfg(test)]
pub mod fake;
mod review_uploads;
pub mod reviews;
#[cfg(test)]
mod tests;
#[allow(clippy::all, clippy::pedantic, dead_code)]
mod wire;

use std::collections::BTreeMap;
use std::fmt;

use serde::Serialize;
use uuid::Uuid;

use crate::answers::{Answers, ReviewChoice};
use crate::archive::{Packed, Sha256};
use crate::paper::Choice;

pub use byline::AuthorNote;
pub use client::Hub;
pub use convert::Metadata;
pub use error::{HubError, UploadError, named_token};
pub use review_uploads::*;
pub use reviews::*;

pub trait HubApi {
    /// VALENCY_TOKEN as Hub's token list shows it, for telling tokens apart.
    fn token_hint(&self) -> Option<String> {
        None
    }
    async fn whoami(&self) -> Result<WhoAmI, HubError>;
    async fn reference(&self) -> Result<Reference, HubError>;
    async fn draft_authors(&self, tex: &[TexHead]) -> Result<AuthorDraft, HubError>;
    async fn check(&self, answers: &Answers, target: Option<WorkId>) -> Result<(), HubError>;
    /// `paper` is sent as `declared_format`, with `main_file` for `--tex`.
    async fn create_submission(
        &self,
        archive: &Packed,
        target: Option<WorkId>,
        paper: Option<&Choice>,
    ) -> Result<Created, HubError>;
    async fn submission(&self, id: SubmissionId) -> Result<SubmissionStatus, HubError>;
    async fn metadata(&self, id: SubmissionId) -> Result<(Metadata, Etag), HubError>;
    async fn save_metadata(
        &self,
        id: SubmissionId,
        metadata: &Metadata,
        etag: &Etag,
    ) -> Result<(), HubError>;
    async fn finalize(
        &self,
        id: SubmissionId,
        answers: &Answers,
    ) -> Result<SubmissionStatus, HubError>;
    async fn save_review_choice(
        &self,
        id: SubmissionId,
        choice: ReviewChoice,
    ) -> Result<ReviewReceipt, HubError>;
    async fn discard(&self, id: SubmissionId) -> Result<(), HubError>;
    async fn work(&self, id: WorkId) -> Result<Work, HubError>;
    /// Answers the question a `finalize_refused` named, as the review page's card does.
    async fn answer_question(
        &self,
        id: SubmissionId,
        answer: &QuestionReply,
    ) -> Result<Answered, HubError>;
    /// Sends the archive to S3, not to Hub, so it carries no token.
    async fn upload(&self, to: &PresignedPost, archive: &Packed) -> Result<(), UploadError>;
    async fn reviews(
        &self,
        selector: &ReviewSelector,
        view: ReviewReadView,
        request: Option<ReviewRequestId>,
    ) -> Result<ReviewSnapshot, HubError>;
    async fn post_review_response(
        &self,
        scope: ReviewScope,
        review: ReviewId,
        new: &NewResponse,
    ) -> Result<PostedResponse, HubError>;
    async fn edit_review_response(
        &self,
        scope: ReviewScope,
        review: ReviewId,
        response: ResponseId,
        revision: &ResponseRevision,
        patch: &ResponsePatch,
    ) -> Result<ReviewResponse, HubError>;
    async fn delete_review_response(
        &self,
        scope: ReviewScope,
        review: ReviewId,
        response: ResponseId,
        revision: &ResponseRevision,
    ) -> Result<(), HubError>;
    async fn set_review_responses_done(
        &self,
        scope: ReviewScope,
        change: &CompletionChange,
    ) -> Result<Option<ResponsesDone>, HubError>;
    async fn request_valency_review(&self, scope: ReviewScope)
    -> Result<RequestedReview, HubError>;
    /// Checks everything an upload needs of this account, before any file is sent.
    async fn open_review_upload(&self, collection: CollectionId) -> Result<ReviewUpload, HubError>;
    /// One outcome for each file, in the batch's order. Hub stores a file once per collection, so
    /// sending a batch again is safe.
    async fn add_review_files(
        &self,
        upload: ReviewUploadId,
        batch: &ReviewFileBatch,
    ) -> Result<Vec<ReviewFileOutcome>, HubError>;
    /// The collection's newest uploads that hold a review, newest first.
    async fn review_uploads(&self, collection: CollectionId)
    -> Result<Vec<ReviewUpload>, HubError>;
    async fn review_upload(&self, upload: ReviewUploadId) -> Result<ReviewUpload, HubError>;
    /// Removes the upload and its reviews, and answers how many those were.
    async fn remove_review_upload(&self, upload: ReviewUploadId) -> Result<i64, HubError>;
}

/// What the submission holds once Hub saved a review choice. Hub can hold more than was asked,
/// such as a review an earlier ask started, or less, such as no DOI without a review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewReceipt {
    pub review_requested: bool,
    pub doi_requested: bool,
    /// Set only once Hub has read the paper in full and started the review.
    pub review_request_id: Option<Uuid>,
}

/// An answer to Hub's possible-duplicate question, as the review page's card offers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionAnswer {
    /// This paper is a new version of the matched work, the researcher's own. Can't be undone.
    NewVersion,
    /// A separate paper.
    DifferentWork,
    /// The matched work: the researcher asks Valency staff for it.
    RequestWork,
}

impl QuestionAnswer {
    /// As `--answer-duplicate` takes it.
    pub fn flag(self) -> &'static str {
        match self {
            QuestionAnswer::NewVersion => "new-version",
            QuestionAnswer::DifferentWork => "different-work",
            QuestionAnswer::RequestWork => "request-work",
        }
    }

    /// The review page's words for it.
    pub fn label(self) -> &'static str {
        match self {
            QuestionAnswer::NewVersion => "It's a new version of that work",
            QuestionAnswer::DifferentWork => "It's a different work",
            QuestionAnswer::RequestWork => "It's that work: ask Valency for it",
        }
    }
}

/// What the researcher answered, to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionReply {
    pub finding: Uuid,
    pub answer: QuestionAnswer,
    pub note: Option<String>,
    pub author_position: Option<i64>,
}

/// How the submission stands after an answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Answered {
    /// The answer asked Valency staff for the work: finalize waits on them.
    pub requested: bool,
    /// After `NewVersion`: the work this submission is now a new version of.
    pub version_of: Option<WorkId>,
    pub submission: SubmissionStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubmissionId(pub Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WorkId(pub Uuid);

impl fmt::Display for SubmissionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl fmt::Display for WorkId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The metadata version `metadata` read, which `save_metadata` sends back as `If-Match`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Etag(pub String);

#[derive(Debug, Clone, PartialEq)]
pub struct WhoAmI {
    pub user: User,
    pub can_submit: bool,
    pub min_cli_version: String,
    pub hub_origin: String,
}

/// The browser origin advertised by Hub, which can differ from the CLI API host.
pub fn browser_origin(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    matches!(url.scheme(), "https" | "http").then(|| url.origin().ascii_serialization())
}

#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: Option<String>,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub orcid: Option<String>,
    pub organizations: Vec<Organization>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Organization {
    pub id: String,
    pub name: String,
    pub can_publish: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reference {
    pub licenses: Vec<License>,
    pub credit_roles: Vec<CreditRole>,
    pub domains: Vec<Domain>,
    pub topics: Vec<Topic>,
    pub machine_templates: Vec<MachineTemplate>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct License {
    pub id: String,
    pub label: String,
    pub full_name: String,
    pub url: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CreditRole {
    pub key: String,
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Domain {
    pub slug: String,
    pub label: String,
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Field {
    pub slug: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Topic {
    pub slug: String,
    pub label: String,
    #[serde(rename = "field")]
    pub field_slug: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MachineTemplate {
    pub id: Uuid,
    pub display_name: String,
    pub requires_display_name: bool,
    pub components: Vec<Component>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Component {
    pub id: Uuid,
    pub display_name: String,
    pub component_type: String,
    pub model_name: Option<String>,
    pub provider: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TexHead {
    pub path: String,
    pub head: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AuthorDraft {
    pub main_file: Option<String>,
    pub authors: Vec<DraftAuthor>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DraftAuthor {
    pub name: String,
    pub email: Option<String>,
    pub orcid: Option<String>,
    pub affiliations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Created {
    pub id: SubmissionId,
    pub upload: PresignedPost,
}

/// An S3 presigned POST: the form fields, then the archive as `file`.
#[derive(Debug, Clone, PartialEq)]
pub struct PresignedPost {
    pub url: String,
    pub fields: BTreeMap<String, String>,
    pub expires_at: jiff::Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubmissionStatus {
    pub id: SubmissionId,
    pub state: SubmissionState,
    pub review_url: String,
    pub work: Option<WorkId>,
    pub document: Option<DocumentState>,
    pub failure: Option<Failure>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmissionState {
    AwaitingUpload,
    Uploaded,
    Processing,
    ReadyToFinalize,
    Finalized,
    Failed,
    /// A state Hub added after this CLI was built.
    Unknown,
}

/// The full render. A PDF can finalize on its first parse while this is still `Processing`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentState {
    Processing,
    Ready,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: String,
    pub disposition: Disposition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    Retry,
    FixAndResubmit,
    Rejected,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Work {
    pub id: WorkId,
    pub title: String,
    pub removed: bool,
    pub raw_sha256: Option<Sha256>,
    pub open_submission: Option<SubmissionId>,
}
