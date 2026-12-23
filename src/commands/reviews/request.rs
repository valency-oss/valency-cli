use std::future::Future;
use std::path::Path;

use super::{TargetFlags, error, lifecycle, print, render, report, status_result};
use crate::cli::CliError;
use crate::exit::Exit;
use crate::hub::{
    HubApi, HubError, RequestStage, RequestedReview, ReviewReadView, ReviewScope, ReviewSelector,
    ValencyReviewOutcome,
};
use crate::next::Who;
use crate::ui::Ui;
use lifecycle::{ReadError, Wait};
use render::Page;
use report::Hint;

pub struct RequestOptions {
    pub target: TargetFlags,
    pub wait: Wait,
    pub json: bool,
}

pub async fn request(
    hub: &impl HubApi,
    ui: &impl Ui,
    root: &Path,
    options: RequestOptions,
    interrupt: impl Future<Output = ()>,
) -> Result<Exit, CliError> {
    let target = options.target.resolve(root)?;
    let exact = options.target.is_exact();
    let scope = if exact {
        match target.selector {
            ReviewSelector::Version(v) => ReviewScope::Version(v),
            ReviewSelector::Submission(s) => ReviewScope::Submission(s),
            ReviewSelector::Work(_) => unreachable!("exact target is version or submission"),
        }
    } else {
        let snapshot = hub
            .reviews(&target.selector, ReviewReadView::Status, None)
            .await
            .map_err(|err| target.explain(err.into()))?;
        snapshot.target.scope()
    };

    let requested = match hub.request_valency_review(scope).await {
        Ok(res) => res,
        Err(HubError::Api(api))
            if !exact
                && matches!(scope, ReviewScope::Submission(_))
                && api.status == 409
                && api.code == "review_target_moved"
                && api.work_version_id.is_some() =>
        {
            let moved = ReviewScope::Version(api.work_version_id.expect("checked above"));
            hub.request_valency_review(moved)
                .await
                .map_err(map_request_error)?
        }
        Err(err) => return Err(map_request_error(err)),
    };

    if options.wait.wait.is_some() {
        let selector = match requested.target.scope() {
            ReviewScope::Version(v) => ReviewSelector::Version(v),
            ReviewScope::Submission(s) => ReviewSelector::Submission(s),
        };
        let request_id = requested.request.as_ref().map(|r| r.id);
        let seen = lifecycle::observe(
            hub,
            ui,
            selector,
            request_id,
            false,
            &options.wait,
            interrupt,
        )
        .await;
        ui.done_waiting();
        let seen = seen.map_err(|failed| match failed {
            ReadError::Initial(err) | ReadError::Subsequent(err) => err,
        })?;
        return Ok(status_result(&seen, options.json, true));
    }

    let (message, hint) = describe_requested(&requested, options.json);
    let json = report::requested_json(&requested, message, &hint);
    let text = || render::requested(&Page::stdout(), &requested, message);
    print(options.json, text, &json, message, &hint);
    Ok(Exit::Ok)
}

fn map_request_error(err: HubError) -> CliError {
    match err {
        HubError::Api(api)
            if matches!(
                api.code.as_str(),
                "review_limit_reached" | "review_retry_limit_reached"
            ) =>
        {
            error::ReviewError::RequestLimitReached {
                retry_cap: api.code == "review_retry_limit_reached",
                message: api.message,
                next_review_at: api.next_review_at,
            }
            .into()
        }
        other => other.into(),
    }
}

fn describe_requested(requested: &RequestedReview, json: bool) -> (&'static str, Hint) {
    let scope = error::scope_flag(requested.target.scope());
    let json_flag = if json { " --json" } else { "" };
    if requested.outcome == ValencyReviewOutcome::Existing
        && requested
            .request
            .as_ref()
            .is_some_and(|r| r.stage == RequestStage::Done)
    {
        return (
            "A Valency review is already ready for this target.",
            Hint {
                step: Some(format!("Run valency reviews show {scope}{json_flag}")),
                retry: false,
                who: Who::Agent,
            },
        );
    }
    let message = match requested.outcome {
        ValencyReviewOutcome::Requested => "Valency review requested.",
        ValencyReviewOutcome::Existing => "A Valency review is already on its way for this target.",
        ValencyReviewOutcome::AwaitingParse => {
            "Valency review requested; waiting for Hub to finish parsing the paper."
        }
        ValencyReviewOutcome::Unknown => "Hub answered with an unrecognized review request status.",
    };
    let request_flag = requested
        .request
        .as_ref()
        .map(|r| format!(" --request {}", r.id))
        .unwrap_or_default();
    (
        message,
        Hint {
            step: Some(format!(
                "Run valency reviews status {scope}{request_flag} --wait 20m{json_flag}"
            )),
            retry: true,
            who: Who::Agent,
        },
    )
}
