mod error;
mod filter;
mod lifecycle;
mod render;
mod report;
mod respond;
#[cfg(test)]
mod tests;
mod walk;

use std::path::Path;

use uuid::Uuid;

pub use error::ReviewError;
#[cfg(test)]
pub use error::{UncertainCause, Write};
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
use lifecycle::{Observation, ReadError, ReviewState};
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
                selector: ReviewSelector::Work(
                    WorkKey::parse(&work.to_string()).expect("a UUID is a work key"),
                ),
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
    let (step, retry, who) = state.next();
    let step = if state == ReviewState::Ready && !full {
        let scope = error::scope_flag(snapshot.target.scope());
        let mut command = format!("Run valency reviews show {scope}");
        if let Some(request) = seen.request {
            command += &format!(" --request {request}");
        }
        if options.json {
            command.push_str(" --json");
        }
        Some(command)
    } else {
        step.map(str::to_owned)
    };
    let hint = Hint { step, retry, who };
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
                    *show_full,
                    message,
                )
            };
            print(options.json, text, &json, message, &hint);
        }
    }
    Ok(exit)
}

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
