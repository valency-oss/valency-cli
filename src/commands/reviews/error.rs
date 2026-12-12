use std::fmt;

use serde_json::{Map, Value, json};

use super::render::line;
use crate::exit::Exit;
use crate::hub::{SubmissionId, WorkId};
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
    /// A flag's value that can't be used.
    InputInvalid(String),
    /// A review or finding id this target doesn't show.
    SelectionInvalid { what: String, visible: Vec<String> },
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
const INVALID: Next = agent("Fix what the message names, then run the command again.");
const SELECTION: Next = agent(
    "Use an id from valency reviews show --json (or the list in the message), then run the \
     command again.",
);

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
            ReviewError::InputInvalid(_) => "review_input_invalid",
            ReviewError::SelectionInvalid { .. } => "review_selection_invalid",
        }
    }

    pub fn next(&self) -> Next {
        match self {
            ReviewError::TargetMissing => TARGET,
            ReviewError::PointerGone { .. } => POINTER_GONE,
            ReviewError::InputInvalid(_) => INVALID,
            ReviewError::SelectionInvalid { .. } => SELECTION,
        }
    }

    pub fn exit(&self) -> Exit {
        match self {
            ReviewError::PointerGone { .. } => Exit::Error,
            ReviewError::TargetMissing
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
        }
    }
}
