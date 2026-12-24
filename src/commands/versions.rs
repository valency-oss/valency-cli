use std::path::Path;

use jiff::Timestamp;
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use super::reviews::ReviewState;
use crate::cli::CliError;
use crate::hub::{Hub, WorkKey, WorkVersion};
use crate::output::outln;
use crate::valency_toml;

pub async fn run(root: &Path, work: Option<WorkKey>, json: bool) -> Result<(), CliError> {
    let work = match work {
        Some(work) => work,
        None => {
            let linked =
                match valency_toml::read_hub(&root.join("valency.toml")).map_err(CliError::from) {
                    Ok(hub) => hub.and_then(|hub| hub.work),
                    Err(CliError::ValencyTomlMissing) => None,
                    Err(err) => return Err(err),
                };
            linked.ok_or(CliError::VersionsTargetMissing)?.into()
        }
    };
    let result = Hub::from_env()?.work_versions(&work).await?;
    let versions: Vec<_> = result.versions.iter().map(VersionRow::from).collect();
    if json {
        outln!(
            "{}",
            json!({ "work_id": result.work.0, "versions": versions })
        );
    } else {
        table(&versions);
    }
    Ok(())
}

#[derive(Serialize)]
struct VersionRow<'a> {
    work_version_id: Uuid,
    version_number: Option<i64>,
    lifecycle: &'static str,
    created_at: Timestamp,
    published_at: Option<Timestamp>,
    version_notes: Option<&'a str>,
    review_status: &'static str,
    responses_pending: Option<bool>,
    review_ids: Vec<Uuid>,
}

impl<'a> From<&'a WorkVersion> for VersionRow<'a> {
    fn from(version: &'a WorkVersion) -> Self {
        let review = &version.review;
        let review_ids: Vec<_> = review.review_ids().into_iter().map(|id| id.0).collect();
        VersionRow {
            work_version_id: version.id.0,
            version_number: version.number,
            lifecycle: review.lifecycle.key(),
            created_at: version.created_at,
            published_at: version.published_at,
            version_notes: version.version_notes.as_deref(),
            review_status: ReviewState::of(review).key(),
            responses_pending: (review.author_team && !review_ids.is_empty())
                .then_some(review.responses_pending),
            review_ids,
        }
    }
}

fn table(versions: &[VersionRow<'_>]) {
    if versions.is_empty() {
        outln!("No visible versions.");
        return;
    }
    let numbers: Vec<_> = versions
        .iter()
        .map(|version| {
            version
                .version_number
                .map_or_else(|| "-".to_owned(), |n| format!("v{n}"))
        })
        .collect();
    let width = numbers.iter().map(String::len).max().unwrap_or(0).max(7);
    outln!(
        "{:<width$}  {:<9}  Created (UTC)     {:<16}  {:<12}  Work version ID",
        "Version",
        "Lifecycle",
        "Review",
        "Responses",
    );
    for (version, number) in versions.iter().zip(numbers) {
        let created = version.created_at.strftime("%Y-%m-%d %H:%M");
        let status = version.review_status.replace('_', " ");
        let responses = match version.responses_pending {
            Some(true) => "pending",
            Some(false) => "none pending",
            None => "-",
        };
        outln!(
            "{number:<width$}  {:<9}  {created}  {status:<16}  {responses:<12}  {}",
            version.lifecycle,
            version.work_version_id,
        );
    }
}
