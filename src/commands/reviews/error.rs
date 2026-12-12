use std::fmt;

use serde_json::{Map, Value, json};

use crate::exit::Exit;
use crate::hub::{HubError, ResponseId, ReviewScope, SubmissionId, WorkId};
use crate::next::{Next, Who};

/// The reviews commands' own failures. Hub's refusals stay `CliError::Hub`.
#[derive(Debug)]
pub enum ReviewError {
    /// No `--work`, `--version` or `--submission`, and no `[hub]` table to read.
    TargetMissing,
    /// `[hub]`'s submission is gone from Hub; `work` is `[hub]`'s work, when it has one.
    PointerGone {
        submission: SubmissionId,
        work: Option<WorkId>,
    },
    /// A write without a terminal needs `--version` or `--submission`.
    ExactTargetRequired,
    /// A write without a terminal is missing these flags.
    InputRequired(String),
    /// A flag's value, a body or a batch file that can't be sent.
    InputInvalid(String),
    /// A review, finding or response id this target doesn't show.
    SelectionInvalid { what: String, visible: Vec<String> },
    /// Ctrl-C, Esc or a "no" before a write: nothing more was sent.
    Interrupted,
    /// A write whose answer was lost: Hub may or may not have it.
    Uncertain {
        err: HubError,
        scope: ReviewScope,
        response: Option<ResponseId>,
    },
}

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
const INTERRUPTED: Next = Next {
    step: "Nothing more was sent. Run the same command again when you're ready.",
    retry: true,
    who: Who::Researcher,
};
const UNCERTAIN: Next = Next {
    step: "Hub may or may not have this change. Run the same command again, unchanged: the same \
           response id replays a post, and a read shows whether an edit, delete or done mark \
           landed.",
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

impl ReviewError {
    pub fn code(&self) -> &'static str {
        match self {
            ReviewError::TargetMissing => "review_target_missing",
            ReviewError::PointerGone { .. } => "hub_pointer_not_found",
            ReviewError::ExactTargetRequired => "review_exact_target_required",
            ReviewError::InputRequired(_) => "review_input_required",
            ReviewError::InputInvalid(_) => "review_input_invalid",
            ReviewError::SelectionInvalid { .. } => "review_selection_invalid",
            ReviewError::Interrupted => "interrupted",
            ReviewError::Uncertain { .. } => "review_write_uncertain",
        }
    }

    pub fn next(&self) -> Next {
        match self {
            ReviewError::TargetMissing => TARGET,
            ReviewError::PointerGone { .. } => POINTER_GONE,
            ReviewError::ExactTargetRequired => EXACT,
            ReviewError::InputRequired(_) => INPUT,
            ReviewError::InputInvalid(_) => INVALID,
            ReviewError::SelectionInvalid { .. } => SELECTION,
            ReviewError::Interrupted => INTERRUPTED,
            ReviewError::Uncertain { .. } => UNCERTAIN,
        }
    }

    pub fn exit(&self) -> Exit {
        match self {
            ReviewError::PointerGone { .. } => Exit::Error,
            ReviewError::Interrupted | ReviewError::Uncertain { .. } => Exit::Incomplete,
            ReviewError::TargetMissing
            | ReviewError::ExactTargetRequired
            | ReviewError::InputRequired(_)
            | ReviewError::InputInvalid(_)
            | ReviewError::SelectionInvalid { .. } => Exit::Usage,
        }
    }

    /// The error's own fields beside code, message, next, retry and who.
    pub fn extra(&self, error: &mut Map<String, Value>) {
        match self {
            ReviewError::SelectionInvalid { visible, .. } => {
                error.insert("visible".into(), json!(visible));
            }
            ReviewError::PointerGone { submission, work } => {
                error.insert("submission_id".into(), json!(submission.to_string()));
                error.insert("work_id".into(), json!(work.map(|w| w.to_string())));
            }
            ReviewError::Uncertain {
                err,
                scope,
                response,
            } => {
                error.insert("cause".into(), json!(err.code()));
                let (kind, id) = match scope {
                    ReviewScope::Version(v) => ("work_version_id", v.to_string()),
                    ReviewScope::Submission(s) => ("submission_id", s.to_string()),
                };
                error.insert(kind.into(), json!(id));
                error.insert("response_id".into(), json!(response.map(|r| r.to_string())));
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
                "Without a terminal to confirm on, a write needs an exact target, --version or \
                 --submission (review_exact_target_required)."
            ),
            ReviewError::InputRequired(missing) => write!(
                f,
                "Without a terminal to ask on, this needs {missing} (review_input_required)."
            ),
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
                    write!(f, "\n  These are: {}", visible.join(", "))?;
                }
                Ok(())
            }
            ReviewError::Interrupted => write!(f, "Stopped before sending (interrupted)."),
            ReviewError::Uncertain { err, response, .. } => {
                write!(
                    f,
                    "The write's answer from Hub was lost, so it may or may not have landed \
                     (review_write_uncertain): {err}"
                )?;
                if let Some(response) = response {
                    write!(f, "\n  response_id: {response}")?;
                }
                Ok(())
            }
        }
    }
}
