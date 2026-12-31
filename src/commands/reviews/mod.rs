mod error;
mod filter;
mod lifecycle;
mod manage_uploads;
mod render;
mod report;
mod request;
mod respond;
#[cfg(test)]
mod tests;
mod uploads;
mod walk;

use std::path::Path;

use uuid::Uuid;

pub use error::ReviewError;
#[cfg(test)]
pub use error::{UncertainCause, Write};
pub use filter::{FilterFlags, KindFlag, Level, SeverityFlag, StateFlag};
pub(super) use lifecycle::ReviewState;
pub use lifecycle::{Wait, jitter};
pub use manage_uploads::{list_uploads, remove_upload};
pub use request::{RequestOptions, request};
pub use respond::{
    BodySource, ChangeOptions, DoneOptions, RespondOptions, delete, done, edit, respond,
};
pub use uploads::{UploadOptions, upload};

use crate::cli::CliError;
use crate::exit::Exit;
use crate::hub::{
    HubApi, HubError, ReviewRequestId, ReviewSelector, SubmissionId, WorkId, WorkKey, WorkVersionId,
};
use crate::output::{self, errln, outln};
use crate::ui::Ui;
use crate::valency_toml;
use filter::FindingFilter;
use lifecycle::{FailedWhy, Observation, ReadError};
use render::Page;
use report::Hint;

#[derive(Debug, Clone, Default)]
pub struct TargetFlags {
    pub work: Option<WorkKey>,
    pub version: Option<Uuid>,
    pub submission: Option<Uuid>,
}

#[derive(Debug, Clone)]
struct Target {
    selector: ReviewSelector,
    from_hub_table: Option<(SubmissionId, Option<WorkId>)>,
}

impl TargetFlags {
    fn resolve(&self, root: &Path) -> Result<Target, CliError> {
        let flag = match (&self.work, self.version, self.submission) {
            (Some(work), _, _) => Some(ReviewSelector::Work(work.clone())),
            (_, Some(version), _) => Some(ReviewSelector::Version(WorkVersionId(version))),
            (_, _, Some(submission)) => Some(ReviewSelector::Submission(SubmissionId(submission))),
            _ => None,
        };
        if let Some(selector) = flag {
            return Ok(Target {
                selector,
                from_hub_table: None,
            });
        }
        let hub = match valency_toml::read_hub(&root.join("valency.toml")) {
            Ok(hub) => hub,
            Err(err) => match CliError::from(err) {
                CliError::ValencyTomlMissing => None,
                err => return Err(err),
            },
        };
        let hub = hub.unwrap_or_default();
        match (hub.submission, hub.work) {
            (Some(submission), work) => Ok(Target {
                selector: ReviewSelector::Submission(SubmissionId(submission)),
                from_hub_table: Some((SubmissionId(submission), work.map(WorkId))),
            }),
            (None, Some(work)) => Ok(Target {
                selector: ReviewSelector::Work(work.into()),
                from_hub_table: None,
            }),
            (None, None) => Err(ReviewError::TargetMissing.into()),
        }
    }

    pub fn is_exact(&self) -> bool {
        self.version.is_some() || self.submission.is_some()
    }
}

impl Target {
    fn explain(&self, err: CliError) -> CliError {
        match (&err, self.from_hub_table) {
            (CliError::Hub(HubError::Api(api)), Some((submission, work)))
                if api.status == 404 && api.code == "not_found" =>
            {
                ReviewError::PointerGone { submission, work }.into()
            }
            _ => err,
        }
    }
}

fn again(seen: &Observation) -> String {
    let mut flags = match &seen.selector {
        ReviewSelector::Work(key) => format!("--work {key}"),
        ReviewSelector::Version(v) => format!("--version {v}"),
        ReviewSelector::Submission(s) => format!("--submission {s}"),
    };
    if let Some(request) = seen.request {
        flags += &format!(" --request {request}");
    }
    format!("the same command with {flags} in place of its target flags")
}

pub struct ReadOptions {
    pub target: TargetFlags,
    pub request: Option<Uuid>,
    pub wait: Wait,
    pub show: Option<(FilterFlags, bool)>,
    pub json: bool,
}

pub async fn read(
    hub: &impl HubApi,
    ui: &impl Ui,
    root: &Path,
    options: ReadOptions,
    interrupt: impl Future<Output = ()>,
) -> Result<Exit, CliError> {
    let target = options.target.resolve(root)?;
    let full = options.show.is_some();
    let seen = lifecycle::observe(
        hub,
        ui,
        target.selector.clone(),
        options.request.map(ReviewRequestId),
        full,
        &options.wait,
        interrupt,
    )
    .await;
    ui.done_waiting();
    let seen = seen.map_err(|failed| match (failed, options.request) {
        (ReadError::Initial(err), None) => target.explain(err),
        (ReadError::Initial(err) | ReadError::Subsequent(err), _) => err,
    })?;
    if options.show.is_none() {
        return Ok(status_result(
            &seen,
            options.json,
            options.wait.wait.is_some(),
        ));
    }
    if seen.stop.is_some() {
        return Ok(render_stopped(&seen, options.json));
    }
    let snapshot = seen
        .snapshot
        .as_ref()
        .expect("a read that didn't stop has one");
    let state = ReviewState::of(snapshot);
    let hint = hint_for(snapshot, state, true, seen.request, options.json);
    let message = state.message();
    let exit = if options.wait.wait.is_some() && state != ReviewState::Ready {
        Exit::Error
    } else {
        Exit::Ok
    };
    let (flags, show_full) = options.show.expect("checked above");
    let filter = FindingFilter::new(&flags);
    if let Some(reviews) = snapshot.reviews().filter(|r| !r.is_empty()) {
        filter.check(reviews)?;
    }
    let view = filter.apply(snapshot);
    let json = report::snapshot_json(&seen, Some((&view, &filter)), message, &hint);
    let text = || {
        render::show(
            &Page::stdout(),
            snapshot,
            &view,
            &filter,
            show_full,
            message,
        )
    };
    print(options.json, text, &json, message, &hint);
    Ok(exit)
}

pub(super) fn status_result(seen: &Observation, json: bool, waited: bool) -> Exit {
    if seen.stop.is_some() {
        return render_stopped(seen, json);
    }
    let snapshot = seen
        .snapshot
        .as_ref()
        .expect("a read that didn't stop has one");
    let state = ReviewState::of(snapshot);
    let hint = hint_for(snapshot, state, false, seen.request, json);
    let message = state.message();
    let exit = if waited && state != ReviewState::Ready {
        Exit::Error
    } else {
        Exit::Ok
    };
    let json_value = report::snapshot_json(seen, None, message, &hint);
    let text = || render::status(&Page::stdout(), snapshot, message);
    print(json, text, &json_value, message, &hint);
    exit
}

fn render_stopped(seen: &Observation, json: bool) -> Exit {
    let (message, hint) = report::stopped(seen, again(seen));
    let json_value = report::snapshot_json(seen, None, &message, &hint);
    let text = || match &seen.snapshot {
        Some(s) => render::status(&Page::stdout(), s, &message),
        None => vec![message.clone()],
    };
    print(json, text, &json_value, &message, &hint);
    Exit::Incomplete
}

fn hint_for(
    snapshot: &crate::hub::ReviewSnapshot,
    state: ReviewState,
    full: bool,
    request: Option<ReviewRequestId>,
    json: bool,
) -> Hint {
    let (default_step, retry, who) = state.next();
    if state == ReviewState::Ready && !full {
        let scope = error::scope_flag(snapshot.target.scope());
        let mut command = format!("Run valency reviews show {scope}");
        if let Some(request) = request {
            command += &format!(" --request {request}");
        }
        if json {
            command.push_str(" --json");
        }
        return Hint {
            step: Some(command),
            retry,
            who,
        };
    }
    if matches!(
        state,
        ReviewState::NotRequested
            | ReviewState::Cancelled
            | ReviewState::Failed(FailedWhy::Budget | FailedWhy::Other)
    ) && let Some(offer) = &snapshot.valency_review
    {
        let step = if offer.available {
            let scope = error::scope_flag(snapshot.target.scope());
            let json_flag = if json { " --json" } else { "" };
            if offer.again {
                format!(
                    "Run valency reviews request {scope}{json_flag} to try again, or continue \
                     without this review."
                )
            } else {
                format!(
                    "Run valency reviews request {scope}{json_flag} to request a Valency review, \
                     or continue without one."
                )
            }
        } else {
            match (&offer.unavailable_reason, offer.next_review_at) {
                (Some(reason), Some(at)) => format!(
                    "{} (next_review_at: {at}) You can continue without this review.",
                    reason.trim()
                ),
                (Some(reason), None) => {
                    format!("{} You can continue without this review.", reason.trim())
                }
                (None, Some(at)) => {
                    format!(
                        "You can request a review again from {at}. You can continue without this \
                         review."
                    )
                }
                (None, None) => default_step.unwrap_or("").to_owned(),
            }
        };
        return Hint {
            step: (!step.is_empty()).then_some(step),
            retry: false,
            who,
        };
    }
    Hint {
        step: default_step.map(str::to_owned),
        retry,
        who,
    }
}

pub(super) fn print(
    json: bool,
    text: impl FnOnce() -> Vec<String>,
    value: &serde_json::Value,
    message: &str,
    hint: &Hint,
) {
    if json {
        errln!("{message}");
        if let Some(step) = &hint.step {
            errln!("{step}");
        }
        outln!("{value}");
        return;
    }
    let mut out = text().join("\n");
    out.push('\n');
    if let Some(step) = &hint.step {
        out += &format!("\n{step}\n");
    }
    output::stdout(format_args!("{out}"));
}
