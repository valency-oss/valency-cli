use std::fmt;

use serde_json::{Value, json};

use super::wire;
use super::{SubmissionId, SubmissionState, WorkId};

const INSTALL: &str = "curl -fsSL https://hub.valency.io/install.sh | sh";

#[derive(Debug, Clone)]
pub enum HubError {
    /// Hub refused the request with its error envelope.
    Api(Box<ApiError>),
    /// 401: Hub didn't accept `VALENCY_TOKEN`.
    Unauthorized(Box<ApiError>),
    /// 426: Hub no longer serves this version of the CLI.
    UpgradeRequired(Box<ApiError>),
    /// No answer from Hub: DNS, TLS, a refused connection or a timeout.
    Network(String),
    /// An answer this CLI can't read, such as a proxy's HTML page.
    Unexpected { status: u16, detail: String },
    /// The answers have something Hub's CLI routes have no field for.
    AnswersInvalid(Vec<FieldError>),
}

/// Hub's `{"error": {...}}` body, its common details parsed and the whole object kept for
/// `--json`.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub errors: Vec<FieldError>,
    /// The submission's state, on 409 `wrong_status`.
    pub submission_status: Option<SubmissionState>,
    /// On 409 `duplicate_file`.
    pub duplicate: Option<DuplicateMatch>,
    pub min_version: Option<String>,
    pub body: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    /// In `valency.toml`'s terms, such as `authors[1].email`.
    pub path: String,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DuplicateMatch {
    pub relationship: MatchRelationship,
    pub submission: Option<(SubmissionId, SubmissionState)>,
    pub work: Option<(WorkId, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchRelationship {
    OwnSubmission,
    SameAsCurrentVersion,
    OwnWork,
    OtherWork,
    Unknown,
}

impl HubError {
    pub fn code(&self) -> &str {
        match self {
            HubError::Api(err) | HubError::Unauthorized(err) | HubError::UpgradeRequired(err) => {
                &err.code
            }
            HubError::Network(_) => "hub_unreachable",
            HubError::Unexpected { .. } => "hub_response_invalid",
            HubError::AnswersInvalid(_) => "answers_invalid",
        }
    }

    /// The `--json` error object: Hub's own when it sent one.
    pub fn json(&self) -> Value {
        match self {
            HubError::Api(err) | HubError::Unauthorized(err) | HubError::UpgradeRequired(err) => {
                json!({ "error": err.body })
            }
            HubError::AnswersInvalid(errors) => json!({ "error": {
                "code": self.code(),
                "message": self.to_string(),
                "errors": errors.iter().map(|e| json!({
                    "path": e.path, "code": e.code, "message": e.message,
                })).collect::<Vec<_>>(),
            }}),
            HubError::Network(_) | HubError::Unexpected { .. } => {
                json!({ "error": { "code": self.code(), "message": self.to_string() } })
            }
        }
    }

    /// Reads a non-2xx answer: the envelope, or `Unexpected` when there is none.
    pub(super) fn from_response(status: u16, body: &[u8]) -> Self {
        let parsed = serde_json::from_slice::<Value>(body).ok().and_then(|raw| {
            let envelope = serde_json::from_value::<wire::ErrorV1>(raw.clone()).ok()?;
            Some((envelope.error, raw.get("error")?.clone()))
        });
        let Some((wire, body)) = parsed else {
            return HubError::Unexpected {
                status,
                detail: snippet(body),
            };
        };
        let err = Box::new(ApiError::from_wire(status, wire, body));
        match status {
            401 => HubError::Unauthorized(err),
            426 => HubError::UpgradeRequired(err),
            _ => HubError::Api(err),
        }
    }
}

impl fmt::Display for HubError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HubError::Api(err) => {
                if err.code == "token_permission" {
                    write!(
                        f,
                        "VALENCY_TOKEN can't do that (token_permission). \
                         Turn on \"Submit papers\" for it in Hub settings."
                    )?;
                } else {
                    write!(f, "{} ({})", err.message, err.code)?;
                }
                write_field_errors(f, &err.errors)
            }
            HubError::Unauthorized(err) => write!(
                f,
                "Hub didn't accept VALENCY_TOKEN ({}). \
                 Create a token in Hub settings and export it.",
                err.code
            ),
            HubError::UpgradeRequired(err) => {
                write!(f, "This CLI is too old for Hub")?;
                if let Some(min) = &err.min_version {
                    write!(f, ", which needs {min} or later")?;
                }
                write!(f, ". Update it: {INSTALL}")
            }
            HubError::Network(detail) => write!(f, "Couldn't reach Hub: {detail}"),
            HubError::Unexpected { status, detail } => write!(
                f,
                "Hub answered HTTP {status}, and this CLI couldn't read the answer: {detail}"
            ),
            HubError::AnswersInvalid(errors) => {
                write!(f, "Some answers need fixing. Each error names the field.")?;
                write_field_errors(f, errors)
            }
        }
    }
}

fn write_field_errors(f: &mut fmt::Formatter<'_>, errors: &[FieldError]) -> fmt::Result {
    for err in errors {
        write!(f, "\n  {}: {} ({})", err.path, err.message, err.code)?;
    }
    Ok(())
}

impl ApiError {
    fn from_wire(status: u16, wire: wire::ErrorBodyV1, body: Value) -> Self {
        ApiError {
            status,
            code: wire.code,
            message: wire.message,
            errors: wire
                .errors
                .unwrap_or_default()
                .into_iter()
                .map(|e| FieldError {
                    path: e.path,
                    code: e.code,
                    message: e.message,
                })
                .collect(),
            submission_status: wire.submission_status.map(SubmissionState::from),
            duplicate: wire.match_.map(DuplicateMatch::from),
            min_version: wire.min_version,
            body,
        }
    }
}

impl From<wire::IntegrityMatchV1> for DuplicateMatch {
    fn from(wire: wire::IntegrityMatchV1) -> Self {
        use wire::IntegrityMatchV1Relationship as R;
        DuplicateMatch {
            relationship: match wire.relationship {
                R::OwnSubmission => MatchRelationship::OwnSubmission,
                R::SameAsCurrentVersion => MatchRelationship::SameAsCurrentVersion,
                R::OwnWork => MatchRelationship::OwnWork,
                R::OtherWork => MatchRelationship::OtherWork,
                R::Unknown => MatchRelationship::Unknown,
            },
            submission: wire
                .submission
                .map(|s| (SubmissionId(s.id), SubmissionState::from(s.status))),
            work: wire.work.map(|w| (WorkId(w.id), w.title)),
        }
    }
}

#[derive(Debug, Clone)]
pub enum UploadError {
    Network(String),
    /// S3 refused the upload, for example 403 once the presigned POST has expired.
    Rejected {
        status: u16,
        detail: String,
    },
}

impl fmt::Display for UploadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UploadError::Network(detail) => write!(f, "The upload didn't reach storage: {detail}"),
            UploadError::Rejected { status, detail } => {
                write!(f, "Storage refused the upload with HTTP {status}: {detail}")
            }
        }
    }
}

/// A network error with its causes, which reqwest's own message leaves out.
pub(super) fn chain(err: &reqwest::Error) -> String {
    let mut out = err.to_string();
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        out += &format!(": {cause}");
        source = cause.source();
    }
    out
}

pub(super) fn snippet(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(200) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None if text.is_empty() => "an empty body".to_owned(),
        None => text,
    }
}
