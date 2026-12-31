use std::fmt;

use serde_json::{Map, Value, json};

use super::render::line;
use crate::exit::Exit;
use crate::hub::{
    FindingId, ResponseId, ResponseStance, ReviewId, ReviewScope, ReviewUploadId, SubmissionId,
    WorkId,
};
use crate::next::{Next, Who};

#[derive(Debug)]
pub enum ReviewError {
    TargetMissing,
    PointerGone {
        submission: SubmissionId,
        work: Option<WorkId>,
    },
    ExactTargetRequired,
    InputRequired {
        missing: String,
        why: &'static str,
    },
    InputInvalid(String),
    SelectionInvalid {
        what: String,
        visible: Vec<String>,
    },
    RequestLimitReached {
        retry_cap: bool,
        message: String,
        next_review_at: Option<jiff::Timestamp>,
    },
    Interrupted,
    Uncertain {
        cause: UncertainCause,
        status: Option<u16>,
        scope: ReviewScope,
        write: Write,
    },
    RemovalUnconfirmed {
        upload: ReviewUploadId,
        cause: UncertainCause,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Write {
    Post {
        review: ReviewId,
        finding: FindingId,
        stance: ResponseStance,
        response: ResponseId,
        id_source: ResponseIdSource,
    },
    Edit {
        review: ReviewId,
        response: ResponseId,
    },
    Delete {
        review: ReviewId,
        response: ResponseId,
    },
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseIdSource {
    Caller,
    Generated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UncertainCause {
    Interrupted,
    HubUnreachable,
    HubResponseInvalid,
    HubUnavailable,
    IdentityUnavailable,
    HubServerError,
}

impl UncertainCause {
    pub fn from_server_code(code: &str) -> UncertainCause {
        match code {
            "hub_unavailable" => UncertainCause::HubUnavailable,
            "identity_unavailable" => UncertainCause::IdentityUnavailable,
            _ => UncertainCause::HubServerError,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            UncertainCause::Interrupted => "interrupted",
            UncertainCause::HubUnreachable => "hub_unreachable",
            UncertainCause::HubResponseInvalid => "hub_response_invalid",
            UncertainCause::HubUnavailable => "hub_unavailable",
            UncertainCause::IdentityUnavailable => "identity_unavailable",
            UncertainCause::HubServerError => "hub_server_error",
        }
    }
}

impl Write {
    fn noun(&self) -> &'static str {
        match self {
            Write::Post { .. } => "reply",
            Write::Edit { .. } => "edit",
            Write::Delete { .. } => "deletion",
            Write::Done => "done mark",
        }
    }

    fn response(&self) -> Option<ResponseId> {
        match self {
            Write::Post { response, .. }
            | Write::Edit { response, .. }
            | Write::Delete { response, .. } => Some(*response),
            Write::Done => None,
        }
    }

    fn review(&self) -> Option<ReviewId> {
        match self {
            Write::Post { review, .. }
            | Write::Edit { review, .. }
            | Write::Delete { review, .. } => Some(*review),
            Write::Done => None,
        }
    }
}

pub const NO_TERMINAL: &str = "without a terminal to ask on, every input is a flag";
pub const ONE_RESPONSE: &str = "once --status, --body, --body-file or --response-id is given, \
                                the rest of the response comes from flags too";
pub const WITH_YES: &str = "with --yes nothing is asked, so every input is a flag";
pub const WITH_JSON: &str = "with --json nothing is asked, so every input is a flag";
pub const STDIN_BODY: &str = "with the reply read from stdin nothing is asked, so every input is \
                              a flag";
pub const NO_REVISION: &str = "Hub sent no revision for this response";

const TARGET: Next = agent(
    "Run it in the paper's folder, whose valency.toml has a [hub] table once valency submit has \
     run, or name the target with --version WORK_VERSION_ID, --submission SUBMISSION_ID or --work \
     WORK_KEY.",
);
const POINTER_GONE: Next = Next {
    step: "Hub no longer has the submission valency.toml's [hub] table names. To read the paper's \
           reviews, run the same command with --work and the work id from the [hub] table, or \
           check that VALENCY_HUB_URL and VALENCY_TOKEN are the ones it was submitted with.",
    retry: false,
    who: Who::Researcher,
};
const EXACT: Next = agent(
    "Run it again with --version WORK_VERSION_ID or --submission SUBMISSION_ID, from the target \
     in valency reviews show --json, so a rerun can't reach another draft.",
);
const INPUT: Next =
    agent("Run it again with the flags the message names; the command's --help shows each one.");
const INVALID: Next = agent("Fix what the message names, then run the command again.");
const SELECTION: Next = agent(
    "Use an id from valency reviews show --json (or the list in the message), then run the \
     command again.",
);
const REQUEST_LIMIT: Next = Next {
    step: "Wait until next_review_at before running valency reviews request again, or continue \
           without this review.",
    retry: false,
    who: Who::Researcher,
};
const REQUEST_LIMIT_NO_TIME: Next = Next {
    step: "Check availability again later with valency reviews status before running valency \
           reviews request again, or continue without this review.",
    retry: false,
    who: Who::Researcher,
};
const REQUEST_RETRY_LIMIT: Next = Next {
    step: "Valency's review of this target reached the 24-hour retry cap. Wait until \
           next_review_at before running valency reviews request again, or continue without \
           this review.",
    retry: false,
    who: Who::Researcher,
};
const REQUEST_RETRY_LIMIT_NO_TIME: Next = Next {
    step: "Valency's review of this target reached the 24-hour retry cap. Check availability \
           again later with valency reviews status before running valency reviews request again, \
           or continue without this review.",
    retry: false,
    who: Who::Researcher,
};
const INTERRUPTED: Next = Next {
    step: "Nothing more was sent. Run the same command again when you're ready.",
    retry: true,
    who: Who::Researcher,
};
const REPLAY: Next = Next {
    step: "Hub may or may not have this reply. Run the same command again, unchanged: the same \
           response id replays the post instead of posting it twice.",
    retry: true,
    who: Who::Agent,
};
const REPLAY_WITH_ID: Next = agent(
    "Hub may or may not have this reply, and its id was made for this run. Run respond again \
     with --response-id set to this error's response_id, the same --version or --submission, \
     --review, --finding and --status, and the same reply, so Hub replays it instead of posting \
     it twice.",
);
const READ_BACK: Next = agent(
    "Hub may or may not have this change. Read the target with valency reviews show --json and \
     the same --version or --submission to see whether it landed, and run the command again \
     only if it didn't.",
);

const REMOVE_AGAIN: Next = Next {
    step: "Wait a minute, then run the same command again. If it answers \
           review_upload_not_found, the upload was removed.",
    retry: true,
    who: Who::Agent,
};

const fn agent(step: &'static str) -> Next {
    Next {
        step,
        retry: false,
        who: Who::Agent,
    }
}

pub fn scope_flag(scope: ReviewScope) -> String {
    match scope {
        ReviewScope::Version(v) => format!("--version {v}"),
        ReviewScope::Submission(s) => format!("--submission {s}"),
    }
}

fn shell_word(text: &str) -> String {
    let text = line(text);
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c))
    {
        text
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

impl ReviewError {
    pub fn code(&self) -> &'static str {
        match self {
            ReviewError::TargetMissing => "review_target_missing",
            ReviewError::PointerGone { .. } => "hub_pointer_not_found",
            ReviewError::ExactTargetRequired => "review_exact_target_required",
            ReviewError::InputRequired { .. } => "review_input_required",
            ReviewError::InputInvalid(_) => "review_input_invalid",
            ReviewError::SelectionInvalid { .. } => "review_selection_invalid",
            ReviewError::RequestLimitReached {
                retry_cap: true, ..
            } => "review_retry_limit_reached",
            ReviewError::RequestLimitReached {
                retry_cap: false, ..
            } => "review_limit_reached",
            ReviewError::Interrupted => "interrupted",
            ReviewError::Uncertain { .. } => "review_write_uncertain",
            ReviewError::RemovalUnconfirmed { .. } => "review_upload_removal_unconfirmed",
        }
    }

    pub fn next(&self) -> Next {
        match self {
            ReviewError::TargetMissing => TARGET,
            ReviewError::PointerGone { .. } => POINTER_GONE,
            ReviewError::ExactTargetRequired => EXACT,
            ReviewError::InputRequired { .. } => INPUT,
            ReviewError::InputInvalid(_) => INVALID,
            ReviewError::SelectionInvalid { .. } => SELECTION,
            ReviewError::RequestLimitReached {
                retry_cap: false,
                next_review_at: Some(_),
                ..
            } => REQUEST_LIMIT,
            ReviewError::RequestLimitReached {
                retry_cap: false,
                next_review_at: None,
                ..
            } => REQUEST_LIMIT_NO_TIME,
            ReviewError::RequestLimitReached {
                retry_cap: true,
                next_review_at: Some(_),
                ..
            } => REQUEST_RETRY_LIMIT,
            ReviewError::RequestLimitReached {
                retry_cap: true,
                next_review_at: None,
                ..
            } => REQUEST_RETRY_LIMIT_NO_TIME,
            ReviewError::Interrupted => INTERRUPTED,
            ReviewError::RemovalUnconfirmed { .. } => REMOVE_AGAIN,
            ReviewError::Uncertain { write, .. } => match write {
                Write::Post {
                    id_source: ResponseIdSource::Generated,
                    ..
                } => REPLAY_WITH_ID,
                Write::Post { .. } => REPLAY,
                Write::Edit { .. } | Write::Delete { .. } | Write::Done => READ_BACK,
            },
        }
    }

    pub fn exit(&self) -> Exit {
        match self {
            ReviewError::PointerGone { .. } | ReviewError::RequestLimitReached { .. } => {
                Exit::Error
            }
            ReviewError::Interrupted
            | ReviewError::Uncertain { .. }
            | ReviewError::RemovalUnconfirmed { .. } => Exit::Incomplete,
            ReviewError::TargetMissing
            | ReviewError::ExactTargetRequired
            | ReviewError::InputRequired { .. }
            | ReviewError::InputInvalid(_)
            | ReviewError::SelectionInvalid { .. } => Exit::Usage,
        }
    }

    pub fn extra(&self, error: &mut Map<String, Value>) {
        match self {
            ReviewError::SelectionInvalid { visible, .. } => {
                error.insert("visible".into(), json!(visible));
            }
            ReviewError::RequestLimitReached {
                next_review_at: Some(at),
                ..
            } => {
                error.insert("next_review_at".into(), json!(at));
            }
            ReviewError::PointerGone { submission, work } => {
                error.insert("submission_id".into(), json!(submission.to_string()));
                error.insert("work_id".into(), json!(work.map(|w| w.to_string())));
            }
            ReviewError::RemovalUnconfirmed { upload, cause } => {
                error.insert("cause".into(), json!(cause.key()));
                error.insert("upload_id".into(), json!(upload.to_string()));
            }
            ReviewError::Uncertain {
                cause,
                status,
                scope,
                write,
            } => {
                error.insert("cause".into(), json!(cause.key()));
                error.insert("http_status".into(), json!(status));
                let (kind, id) = match scope {
                    ReviewScope::Version(v) => ("work_version_id", v.to_string()),
                    ReviewScope::Submission(s) => ("submission_id", s.to_string()),
                };
                error.insert(kind.into(), json!(id));
                error.insert(
                    "review_id".into(),
                    json!(write.review().map(|r| r.to_string())),
                );
                error.insert(
                    "response_id".into(),
                    json!(write.response().map(|r| r.to_string())),
                );
                if let Write::Post {
                    finding,
                    stance,
                    id_source,
                    ..
                } = write
                {
                    error.insert("finding_id".into(), json!(finding.as_str()));
                    error.insert("response_status".into(), json!(stance.key()));
                    error.insert(
                        "response_id_generated".into(),
                        json!(*id_source == ResponseIdSource::Generated),
                    );
                }
            }
            _ => {}
        }
    }
}

impl fmt::Display for ReviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReviewError::TargetMissing => write!(
                f,
                "There's no target to read: no --work, --version or --submission, and no [hub] \
                 table in valency.toml here (review_target_missing)."
            ),
            ReviewError::PointerGone { submission, .. } => write!(
                f,
                "Hub doesn't have submission {submission}, which valency.toml's [hub] table \
                 names (hub_pointer_not_found)."
            ),
            ReviewError::ExactTargetRequired => write!(
                f,
                "Unless the write is confirmed at a terminal prompt, it needs an exact target, \
                 --version or --submission (review_exact_target_required)."
            ),
            ReviewError::InputRequired { missing, why } => {
                write!(f, "This needs {missing}: {why} (review_input_required).")
            }
            ReviewError::InputInvalid(what) => {
                write!(f, "{} (review_input_invalid).", what.trim_end_matches('.'))
            }
            ReviewError::SelectionInvalid { what, visible } => {
                write!(
                    f,
                    "{} (review_selection_invalid).",
                    what.trim_end_matches('.')
                )?;
                if !visible.is_empty() {
                    let shown: Vec<String> = visible.iter().map(|v| line(v)).collect();
                    write!(f, "\n  These are: {}", shown.join(", "))?;
                }
                Ok(())
            }
            ReviewError::RequestLimitReached {
                retry_cap,
                message,
                next_review_at,
            } => {
                let code = if *retry_cap {
                    "review_retry_limit_reached"
                } else {
                    "review_limit_reached"
                };
                write!(f, "{message} ({code})")?;
                if let Some(at) = next_review_at {
                    write!(f, "\n  next_review_at: {at}")?;
                }
                Ok(())
            }
            ReviewError::Interrupted => write!(f, "Stopped before sending (interrupted)."),
            ReviewError::RemovalUnconfirmed { upload, cause } => write!(
                f,
                "Hub's answer was lost, so upload {upload} may or may not be removed \
                 (review_upload_removal_unconfirmed).\n  cause: {}",
                cause.key()
            ),
            ReviewError::Uncertain {
                cause,
                status,
                scope,
                write,
            } => {
                write!(
                    f,
                    "Hub's answer to the {} was lost, so it may or may not have landed \
                     (review_write_uncertain).\n  cause: {}",
                    write.noun(),
                    cause.key()
                )?;
                if let Some(status) = status {
                    write!(f, ", HTTP {status}")?;
                }
                if let Some(response) = write.response() {
                    write!(f, "\n  response_id: {response}")?;
                }
                match write {
                    Write::Post {
                        review,
                        finding,
                        stance,
                        response,
                        id_source: ResponseIdSource::Generated,
                    } => write!(
                        f,
                        "\n  To post it at most once: valency reviews respond {} --review \
                         {review} --finding {} --status {} --response-id {response}, with the \
                         same --body or --body-file",
                        scope_flag(*scope),
                        shell_word(finding.as_str()),
                        stance.key()
                    ),
                    Write::Post { .. } => Ok(()),
                    Write::Edit { .. } | Write::Delete { .. } | Write::Done => write!(
                        f,
                        "\n  Read it back first: valency reviews show {} --json",
                        scope_flag(*scope)
                    ),
                }
            }
        }
    }
}
