//! `valency reviews`: wait for a target's review, read and filter it, and answer its findings.

mod error;
mod filter;
mod lifecycle;
mod render;
mod report;
mod respond;
#[cfg(test)]
mod tests;

use std::path::Path;

use uuid::Uuid;

pub use error::ReviewError;
#[cfg(test)]
pub use error::Write;
pub use filter::{FilterFlags, KindFlag, Level, SeverityFlag, StateFlag};
pub use lifecycle::{Wait, jitter};
pub use respond::{
    BodySource, ChangeOptions, DoneOptions, RespondOptions, delete, done, edit, respond,
};

use crate::cli::CliError;
use crate::exit::Exit;
use crate::hub::{
    HubApi, HubError, ReviewRequestId, ReviewSelector, SubmissionId, WorkId, WorkKey, WorkVersionId,
};
use crate::output::{self, errln, outln};
use crate::ui::Ui;
use crate::valency_toml;
use filter::FindingFilter;
use lifecycle::{Observation, ReviewState};
use render::Page;
use report::Hint;

/// `--work`, `--version` or `--submission`; with none, valency.toml's `[hub]` table.
#[derive(Debug, Clone, Default)]
pub struct TargetFlags {
    pub work: Option<WorkKey>,
    pub version: Option<Uuid>,
    pub submission: Option<Uuid>,
}

/// Where the target came from, so a `[hub]` submission Hub no longer has can say so.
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
                selector: ReviewSelector::Work(
                    WorkKey::parse(&work.to_string()).expect("a UUID is a work key"),
                ),
                from_hub_table: None,
            }),
            (None, None) => Err(ReviewError::TargetMissing.into()),
        }
    }

    /// Only `--version` and `--submission` name one target for good.
    pub fn is_exact(&self) -> bool {
        self.version.is_some() || self.submission.is_some()
    }
}

impl Target {
    /// A `[hub]` submission Hub doesn't have is the folder's pointer gone stale.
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

/// The flags that name this target and request again, for a rerun.
fn again(seen: &Observation) -> String {
    let mut flags = match &seen.selector {
        ReviewSelector::Work(key) => format!("--work {key}"),
        ReviewSelector::Version(v) => format!("--version {v}"),
        ReviewSelector::Submission(s) => format!("--submission {s}"),
    };
    if let Some(request) = seen.request {
        flags += &format!(" --request {request}");
    }
    format!("the same command with {flags}")
}

pub struct ReadOptions {
    pub target: TargetFlags,
    pub request: Option<Uuid>,
    pub wait: Wait,
    /// `reviews show`'s filters and `--full`; None for `reviews status`.
    pub show: Option<(FilterFlags, bool)>,
    pub json: bool,
}

/// `reviews status` and `reviews show`. A read exits 0 on whatever Hub reports; a wait exits 0
/// only once the review is ready.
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
    // Only the first lookup of the folder's own submission can find that pointer gone; a
    // request, or the version it was pinned to, has its own not_found.
    let seen = seen.map_err(|failed| match options.request {
        None if failed.first => target.explain(failed.err),
        _ => failed.err,
    })?;
    if seen.stop.is_some() {
        let (message, hint) = report::stopped(&seen, again(&seen));
        let json = report::snapshot_json(&seen, None, &message, &hint);
        let text = || match &seen.snapshot {
            Some(s) => render::status(&Page::stdout(), s, &message),
            None => vec![message.clone()],
        };
        print(options.json, text, &json, &message, &hint);
        return Ok(Exit::Incomplete);
    }
    let snapshot = seen
        .snapshot
        .as_ref()
        .expect("a read that didn't stop has one");
    let state = ReviewState::of(snapshot);
    let (step, retry, who) = state.next(full);
    let hint = Hint {
        step: step.map(str::to_owned),
        retry,
        who,
    };
    let message = state.message();
    let exit = if options.wait.wait.is_some() && state != ReviewState::Ready {
        Exit::Error
    } else {
        Exit::Ok
    };
    match &options.show {
        None => {
            let json = report::snapshot_json(&seen, None, message, &hint);
            let text = || render::status(&Page::stdout(), snapshot, message);
            print(options.json, text, &json, message, &hint);
        }
        Some((flags, show_full)) => {
            let filter = FindingFilter::new(flags);
            if let Some(reviews) = snapshot.reviews() {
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
                    *show_full,
                    message,
                )
            };
            print(options.json, text, &json, message, &hint);
        }
    }
    Ok(exit)
}

/// With `--json`, one object on stdout and the gist on stderr. Without, the text on stdout,
/// rendered only then.
fn print(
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
