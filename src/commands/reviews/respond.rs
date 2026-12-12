//! Writing to a target's reviews: responses, their edits and deletes, and the done mark. Every
//! input is a flag. At a terminal a yes or no confirms the write; elsewhere the target is exact
//! and nothing is asked.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::error::{FLAGS_ONLY, NO_TERMINAL, ONE_RESPONSE, WITH_YES, Write};
use super::filter::FilterFlags;
use super::render;
use super::report::{self, Hint};
use super::{ReviewError, Target, TargetFlags};
use crate::cli::CliError;
use crate::exit::Exit;
use crate::hub::{
    CompletionChange, Finding, FindingId, FindingKind, HubApi, HubError, NewResponse,
    PostedResponse, ResponseBody, ResponseId, ResponsePatch, ResponseRevision, ResponseStance,
    ResponsesDone, Review, ReviewId, ReviewReadView, ReviewResponse, ReviewScope, ReviewSelector,
    ReviewSnapshot, SeenReviews, SubmissionId, WorkVersionId,
};
use crate::next::Who;
use crate::output::outln;
use crate::ui::Ui;

/// The most a batch file may hold.
const BATCH_MAX_BYTES: u64 = 12 * 1024 * 1024;
const BATCH_MAX_ITEMS: usize = 100;
/// A body file larger than this can't hold 10,000 characters.
const BODY_MAX_BYTES: u64 = 64 * 1024;

const POSTED_VISIBLE: &str =
    "This reply may be visible with the review once the version is published.";
const POSTED_PRIVATE: &str = "This reply stays with the author team.";
const THREADS_ON_WEB: &str = "Hub's web page shows responses on weaknesses, questions and \
                              requested changes only; this one is kept, but may not show there.";

/// `--body` or `--body-file`.
#[derive(Debug, Clone)]
pub enum BodySource {
    Text(String),
    File(PathBuf),
}

impl BodySource {
    pub fn new(text: Option<String>, file: Option<PathBuf>) -> Option<BodySource> {
        text.map(BodySource::Text).or(file.map(BodySource::File))
    }

    fn read(&self) -> Result<ResponseBody, CliError> {
        let text = match self {
            BodySource::Text(text) => text.clone(),
            BodySource::File(path) => {
                let raw = read_limited(path, BODY_MAX_BYTES, "--body-file")?;
                let mut text = String::from_utf8(raw).map_err(|_| {
                    ReviewError::InputInvalid(format!("{} isn't UTF-8 text", shown(path)))
                })?;
                // An editor's final line break isn't part of the reply.
                if text.ends_with('\n') {
                    text.pop();
                    if text.ends_with('\r') {
                        text.pop();
                    }
                }
                text
            }
        };
        ResponseBody::parse(&text)
            .map_err(|why| ReviewError::InputInvalid(format!("The reply: {why}")).into())
    }

    fn is_stdin(&self) -> bool {
        matches!(self, BodySource::File(path) if path.as_os_str() == "-")
    }
}

fn shown(path: &Path) -> String {
    if path.as_os_str() == "-" {
        "stdin".into()
    } else {
        path.display().to_string()
    }
}

fn read_limited(path: &Path, max: u64, flag: &str) -> Result<Vec<u8>, CliError> {
    let mut raw = Vec::new();
    let read = if path.as_os_str() == "-" {
        std::io::stdin().lock().take(max + 1).read_to_end(&mut raw)
    } else {
        std::fs::File::open(path).and_then(|f| f.take(max + 1).read_to_end(&mut raw))
    };
    read.map_err(|err| {
        ReviewError::InputInvalid(format!("Couldn't read {flag} {}: {err}", shown(path)))
    })?;
    if raw.len() as u64 > max {
        return Err(ReviewError::InputInvalid(format!(
            "{flag} {} is over {} bytes",
            shown(path),
            max
        ))
        .into());
    }
    Ok(raw)
}

/// What a write did, as `--json` prints it.
#[derive(Debug)]
pub struct Receipt {
    status: &'static str,
    scope: ReviewScope,
    review: Option<ReviewId>,
    response_id: Option<ResponseId>,
    response: Option<ReviewResponse>,
    /// Only for the done mark: the mark as it now stands.
    done: Option<Option<ResponsesDone>>,
}

fn scope_json(scope: ReviewScope) -> Value {
    match scope {
        ReviewScope::Version(v) => {
            json!({ "kind": "version", "work_version_id": v.to_string(), "submission_id": null })
        }
        ReviewScope::Submission(s) => {
            json!({ "kind": "upload", "work_version_id": null, "submission_id": s.to_string() })
        }
    }
}

fn done_hint() -> Hint {
    Hint {
        step: None,
        retry: false,
        who: Who::Agent,
    }
}

impl Receipt {
    pub fn json(&self) -> Value {
        let mut out = serde_json::Map::new();
        out.insert("status".into(), json!(self.status));
        out.insert("target".into(), scope_json(self.scope));
        out.insert(
            "review_id".into(),
            json!(self.review.map(|r| r.to_string())),
        );
        out.insert(
            "response_id".into(),
            json!(self.response_id.map(|r| r.to_string())),
        );
        out.insert(
            "response".into(),
            self.response.as_ref().map_or(Value::Null, report::response),
        );
        out.insert(
            "responses_done".into(),
            match &self.done {
                Some(done) => report::responses_done(done.as_ref()),
                None => Value::Null,
            },
        );
        done_hint().add_to(&mut out);
        Value::Object(out)
    }

    fn lines(&self) -> Vec<String> {
        let mut lines = vec![match self.status {
            "posted" => "Posted the response.".to_owned(),
            "replayed" => "Hub already had this response; nothing new was posted.".to_owned(),
            "edited" => "Edited the response.".to_owned(),
            "unchanged" => "Kept the response as it was.".to_owned(),
            "deleted" => "Deleted the response.".to_owned(),
            "marked_done" => "Marked the responses done.".to_owned(),
            "cleared_done" => "Cleared the done mark.".to_owned(),
            other => other.to_owned(),
        }];
        if let Some(response) = &self.response {
            let mut ids = format!("Response {}", response.id);
            if let Some(revision) = &response.revision {
                ids += &format!(" · revision {revision}");
            }
            lines.push(ids);
        } else if let Some(id) = self.response_id {
            lines.push(format!("Response {id}"));
        }
        if let Some(Some(done)) = &self.done {
            lines.push(format!(
                "Done, by {} at {}.",
                render::line(&done.done_by),
                done.done_at
            ));
        }
        lines
    }

    fn print(&self, ui: &impl Ui, json: bool) {
        for line in self.lines() {
            ui.say(&line);
        }
        if json {
            outln!("{}", self.json());
        }
    }
}

/// A failed write: Hub's answer may be lost, or Hub refused it.
fn write_failed(err: HubError, scope: ReviewScope, write: Write) -> CliError {
    let lost = match &err {
        HubError::Network(_) => true,
        HubError::Unexpected { status, .. } => !(400..500).contains(status),
        HubError::Api(api) => api.status >= 500,
        _ => false,
    };
    if lost {
        uncertain(scope, write, err.code(), err.status())
    } else {
        err.into()
    }
}

fn uncertain(scope: ReviewScope, write: Write, cause: &str, status: Option<u16>) -> CliError {
    ReviewError::Uncertain {
        cause: cause.to_owned(),
        status,
        scope,
        write,
    }
    .into()
}

/// Ctrl-C, for every step of a write command. Before a request goes out it stops with nothing
/// sent; once one may be on its way, Hub may have it, so the write is uncertain.
pub(super) struct CtrlC<'a>(Pin<Box<dyn Future<Output = ()> + 'a>>);

impl<'a> CtrlC<'a> {
    pub(super) fn new(signal: impl Future<Output = ()> + 'a) -> Self {
        CtrlC(Box::pin(signal))
    }

    /// A read or a prompt: Ctrl-C stops here.
    async fn before<T>(
        &mut self,
        step: impl Future<Output = Result<T, CliError>>,
    ) -> Result<T, CliError> {
        tokio::select! {
            out = step => out,
            () = &mut self.0 => Err(ReviewError::Interrupted.into()),
        }
    }

    /// A write. A Ctrl-C already pressed stops it unsent; one pressed while it is out leaves
    /// it uncertain, unless Hub's answer is already in.
    async fn send<T>(
        &mut self,
        scope: ReviewScope,
        write: Write,
        request: impl Future<Output = Result<T, HubError>>,
    ) -> Result<T, CliError> {
        tokio::select! {
            biased;
            () = &mut self.0 => return Err(ReviewError::Interrupted.into()),
            () = std::future::ready(()) => {}
        }
        tokio::select! {
            biased;
            out = request => out.map_err(|err| write_failed(err, scope, write)),
            () = &mut self.0 => Err(uncertain(scope, write, "interrupted", None)),
        }
    }
}

/// The researcher's yes. `--yes` gives it; otherwise only a terminal, without `--json`, asks.
async fn agreed(
    ui: &impl Ui,
    ctrl_c: &mut CtrlC<'_>,
    question: &str,
    yes: bool,
    json: bool,
) -> Result<bool, CliError> {
    if yes {
        ui.say(&format!("{question} yes (--yes)"));
        return Ok(true);
    }
    if json || !ui.is_terminal() {
        return Err(CliError::ConfirmationNeeded(question.to_owned()));
    }
    ctrl_c.before(ui.confirm(question)).await
}

fn exact_scope(target: &TargetFlags) -> Option<ReviewScope> {
    match (target.version, target.submission) {
        (Some(v), _) => Some(ReviewScope::Version(WorkVersionId(v))),
        (_, Some(s)) => Some(ReviewScope::Submission(SubmissionId(s))),
        _ => None,
    }
}

fn selector(scope: ReviewScope) -> ReviewSelector {
    match scope {
        ReviewScope::Version(v) => ReviewSelector::Version(v),
        ReviewScope::Submission(s) => ReviewSelector::Submission(s),
    }
}

/// One full read, with no waiting: what a write works from.
async fn load(hub: &impl HubApi, target: &Target) -> Result<ReviewSnapshot, CliError> {
    hub.reviews(&target.selector, ReviewReadView::Full, None)
        .await
        .map_err(|err| target.explain(err.into()))
}

/// Where a write goes: the flag's exact target, or the one the read found.
fn scope_for(flags: &TargetFlags, snapshot: &ReviewSnapshot) -> ReviewScope {
    exact_scope(flags).unwrap_or_else(|| snapshot.target.scope())
}

fn missing(flags: &[(&str, bool)], why: &'static str) -> Result<(), CliError> {
    let absent: Vec<&str> = flags
        .iter()
        .filter(|(_, given)| !given)
        .map(|(flag, _)| *flag)
        .collect();
    if absent.is_empty() {
        Ok(())
    } else {
        Err(ReviewError::InputRequired {
            missing: absent.join(", "),
            why,
        }
        .into())
    }
}

fn exact(flags: &TargetFlags) -> Result<ReviewScope, CliError> {
    exact_scope(flags).ok_or_else(|| ReviewError::ExactTargetRequired.into())
}

fn finding_id(raw: &str) -> Result<FindingId, CliError> {
    FindingId::parse(raw).map_err(|why| ReviewError::InputInvalid(why).into())
}

fn find_finding<'a>(
    snapshot: &'a ReviewSnapshot,
    review: ReviewId,
    finding: &FindingId,
) -> Option<(&'a Review, &'a Finding)> {
    let review = snapshot.reviews()?.iter().find(|r| r.id == review)?;
    let finding = review.findings.iter().find(|f| &f.id == finding)?;
    Some((review, finding))
}

/// Hub's web page shows threads on weaknesses, questions and requested changes only.
fn shown_on_web(kind: FindingKind) -> bool {
    !matches!(kind, FindingKind::Strength | FindingKind::Comment)
}

/// `respond`'s flags.
pub struct RespondOptions {
    pub target: TargetFlags,
    pub filters: FilterFlags,
    pub response_id: Option<Uuid>,
    pub status: Option<ResponseStance>,
    pub body: Option<BodySource>,
    pub batch: Option<PathBuf>,
    pub json: bool,
}

pub async fn respond(
    hub: &impl HubApi,
    ui: &impl Ui,
    root: &Path,
    options: RespondOptions,
    interrupt: impl Future<Output = ()>,
) -> Result<Exit, CliError> {
    let mut ctrl_c = CtrlC::new(interrupt);
    if let Some(batch) = &options.batch {
        return run_batch(hub, ui, &options.target, batch, options.json, &mut ctrl_c).await;
    }
    let target = options.target.resolve(root)?;
    let terminal = ui.is_terminal()
        && !options.json
        && !options.body.as_ref().is_some_and(BodySource::is_stdin);
    single_response(hub, ui, &target, options, terminal, &mut ctrl_c).await
}

async fn single_response(
    hub: &impl HubApi,
    ui: &impl Ui,
    target: &Target,
    options: RespondOptions,
    terminal: bool,
    ctrl_c: &mut CtrlC<'_>,
) -> Result<Exit, CliError> {
    let RespondOptions {
        target: flags,
        filters,
        response_id,
        status,
        body,
        json,
        ..
    } = options;
    if !filters.kinds.is_empty()
        || !filters.severities.is_empty()
        || filters.min_severity.is_some()
        || !filters.states.is_empty()
        || filters.needs_response
    {
        return Err(ReviewError::InputInvalid(
            "--kind, --severity, --min-severity, --response-state and --needs-response don't \
             apply to one response, which names its finding with --review and --finding"
                .into(),
        )
        .into());
    }
    let single = status.is_some() || body.is_some() || response_id.is_some();
    let why = match (terminal, single) {
        (false, _) => NO_TERMINAL,
        (true, true) => ONE_RESPONSE,
        (true, false) => FLAGS_ONLY,
    };
    missing(
        &[
            ("--review REVIEW_ID", filters.reviews.len() == 1),
            ("--finding FINDING_ID", filters.findings.len() == 1),
            ("--status STANCE", status.is_some()),
            ("--body TEXT or --body-file FILE", body.is_some()),
        ],
        why,
    )?;
    if !terminal && !flags.is_exact() {
        return Err(ReviewError::ExactTargetRequired.into());
    }
    let review = ReviewId(filters.reviews[0]);
    let finding = finding_id(&filters.findings[0])?;
    let body = body.expect("checked").read()?;
    let new = NewResponse {
        id: ResponseId(response_id.unwrap_or_else(Uuid::new_v4)),
        finding: finding.clone(),
        stance: status.expect("checked"),
        body,
    };
    // An advisory read: the finding's kind, and the exact target to send to.
    let snapshot = ctrl_c.before(load(hub, target)).await?;
    let found = find_finding(&snapshot, review, &finding);
    let Some((_, found)) = found else {
        return Err(selection_error(&snapshot, review, &finding).into());
    };
    if !shown_on_web(found.kind) {
        ui.say(THREADS_ON_WEB);
    }
    let scope = scope_for(&flags, &snapshot);
    if terminal {
        preview(ui, &new, found.kind);
        if !ctrl_c.before(ui.confirm("Post this reply?")).await? {
            return Err(ReviewError::Interrupted.into());
        }
    } else {
        ui.say(&format!("Response {}", new.id));
    }
    let write = post_write(review, &new, response_id.is_none());
    let posted = ctrl_c
        .send(scope, write, hub.post_review_response(scope, review, &new))
        .await?;
    receipt_for_post(scope, review, posted).print(ui, json);
    Ok(Exit::Ok)
}

fn post_write(review: ReviewId, new: &NewResponse, generated: bool) -> Write {
    Write::Post {
        review,
        finding: new.finding.clone(),
        stance: new.stance,
        response: new.id,
        generated,
    }
}

fn selection_error(
    snapshot: &ReviewSnapshot,
    review: ReviewId,
    finding: &FindingId,
) -> ReviewError {
    let reviews = snapshot.reviews().unwrap_or_default();
    match reviews.iter().find(|r| r.id == review) {
        None => ReviewError::SelectionInvalid {
            what: format!("This target shows no review {review}"),
            visible: reviews.iter().map(|r| r.id.to_string()).collect(),
        },
        Some(r) => ReviewError::SelectionInvalid {
            what: format!(
                "Review {review} has no finding {}",
                render::line(finding.as_str())
            ),
            visible: r.findings.iter().map(|f| f.id.to_string()).collect(),
        },
    }
}

fn receipt_for_post(scope: ReviewScope, review: ReviewId, posted: PostedResponse) -> Receipt {
    Receipt {
        status: if posted.created { "posted" } else { "replayed" },
        scope,
        review: Some(review),
        response_id: Some(posted.response.id),
        response: Some(posted.response),
        done: None,
    }
}

fn preview(ui: &impl Ui, new: &NewResponse, kind: FindingKind) {
    let mut lines = vec![format!(
        "{} | {}",
        new.stance.label(),
        render::line(new.finding.as_str())
    )];
    lines.extend(
        render::block(new.body.as_str())
            .lines()
            .map(|l| format!("  {l}")),
    );
    lines.push(
        if kind == FindingKind::Change {
            POSTED_PRIVATE
        } else {
            POSTED_VISIBLE
        }
        .into(),
    );
    lines.push(format!("Response {}", new.id));
    ui.say(&lines.join("\n"));
}

/// `edit`'s and `delete`'s flags.
pub struct ChangeOptions {
    pub target: TargetFlags,
    pub review: Option<Uuid>,
    pub response: Option<Uuid>,
    pub revision: Option<String>,
    pub status: Option<ResponseStance>,
    pub body: Option<BodySource>,
    pub json: bool,
}

fn revision(raw: Option<&str>) -> Result<Option<ResponseRevision>, CliError> {
    raw.map(|r| {
        ResponseRevision::parse(r)
            .map_err(|why| ReviewError::InputInvalid(format!("--if-revision: {why}")).into())
    })
    .transpose()
}

fn change_terminal(ui: &impl Ui, options: &ChangeOptions) -> bool {
    ui.is_terminal() && !options.json && !options.body.as_ref().is_some_and(BodySource::is_stdin)
}

/// Why a missing flag wasn't asked for.
fn flags_why(terminal: bool, yes: bool) -> &'static str {
    match (terminal, yes) {
        (_, true) => WITH_YES,
        (true, false) => FLAGS_ONLY,
        (false, false) => NO_TERMINAL,
    }
}

/// Where an edit, delete or done mark goes: the exact target, or at a terminal, the one a read
/// of the target finds.
async fn write_scope(
    hub: &impl HubApi,
    root: &Path,
    flags: &TargetFlags,
    terminal: bool,
    ctrl_c: &mut CtrlC<'_>,
) -> Result<ReviewScope, CliError> {
    if let Some(scope) = exact_scope(flags) {
        return Ok(scope);
    }
    if !terminal {
        return Err(ReviewError::ExactTargetRequired.into());
    }
    let target = flags.resolve(root)?;
    Ok(ctrl_c.before(load(hub, &target)).await?.target.scope())
}

pub async fn edit(
    hub: &impl HubApi,
    ui: &impl Ui,
    root: &Path,
    options: ChangeOptions,
    interrupt: impl Future<Output = ()>,
) -> Result<Exit, CliError> {
    let mut ctrl_c = CtrlC::new(interrupt);
    let revision = revision(options.revision.as_deref())?;
    let body = options.body.as_ref().map(BodySource::read).transpose()?;
    let terminal = change_terminal(ui, &options);
    missing(
        &[
            ("--review REVIEW_ID", options.review.is_some()),
            ("--response RESPONSE_ID", options.response.is_some()),
            ("--if-revision REVISION", revision.is_some()),
            (
                "--status or --body/--body-file",
                options.status.is_some() || body.is_some(),
            ),
        ],
        if terminal { FLAGS_ONLY } else { NO_TERMINAL },
    )?;
    let scope = write_scope(hub, root, &options.target, terminal, &mut ctrl_c).await?;
    let patch = ResponsePatch::new(options.status, body).expect("checked");
    let review = ReviewId(options.review.expect("checked"));
    let response = ResponseId(options.response.expect("checked"));
    let revision = revision.expect("checked");
    let edited = ctrl_c
        .send(
            scope,
            Write::Edit { review, response },
            hub.edit_review_response(scope, review, response, &revision, &patch),
        )
        .await?;
    Receipt {
        status: "edited",
        scope,
        review: Some(review),
        response_id: Some(response),
        response: Some(edited),
        done: None,
    }
    .print(ui, options.json);
    Ok(Exit::Ok)
}

pub async fn delete(
    hub: &impl HubApi,
    ui: &impl Ui,
    root: &Path,
    options: ChangeOptions,
    yes: bool,
    interrupt: impl Future<Output = ()>,
) -> Result<Exit, CliError> {
    let mut ctrl_c = CtrlC::new(interrupt);
    let revision = revision(options.revision.as_deref())?;
    let terminal = change_terminal(ui, &options) && !yes;
    missing(
        &[
            ("--review REVIEW_ID", options.review.is_some()),
            ("--response RESPONSE_ID", options.response.is_some()),
            ("--if-revision REVISION", revision.is_some()),
        ],
        flags_why(terminal, yes),
    )?;
    let scope = write_scope(hub, root, &options.target, terminal, &mut ctrl_c).await?;
    let review = ReviewId(options.review.expect("checked"));
    let response = ResponseId(options.response.expect("checked"));
    let revision = revision.expect("checked");
    if !agreed(ui, &mut ctrl_c, DELETE_QUESTION, yes, options.json).await? {
        return Err(ReviewError::Interrupted.into());
    }
    ctrl_c
        .send(
            scope,
            Write::Delete { review, response },
            hub.delete_review_response(scope, review, response, &revision),
        )
        .await?;
    Receipt {
        status: "deleted",
        scope,
        review: Some(review),
        response_id: Some(response),
        response: None,
        done: None,
    }
    .print(ui, options.json);
    Ok(Exit::Ok)
}

const DELETE_QUESTION: &str = "Delete this response? This cannot be undone.";

pub struct DoneOptions {
    pub target: TargetFlags,
    pub seen: Vec<Uuid>,
    pub undo: bool,
    pub json: bool,
}

pub async fn done(
    hub: &impl HubApi,
    ui: &impl Ui,
    root: &Path,
    options: DoneOptions,
    yes: bool,
    interrupt: impl Future<Output = ()>,
) -> Result<Exit, CliError> {
    let mut ctrl_c = CtrlC::new(interrupt);
    let terminal = ui.is_terminal() && !options.json && !yes;
    missing(
        &[(
            "--seen-review REVIEW_ID for each review the researcher read",
            options.undo || !options.seen.is_empty(),
        )],
        flags_why(terminal, yes),
    )?;
    let scope = write_scope(hub, root, &options.target, terminal, &mut ctrl_c).await?;
    let (change, question) = if options.undo {
        (
            CompletionChange::Clear,
            "Clear the responses-finished acknowledgment?",
        )
    } else {
        let seen =
            SeenReviews::new(options.seen.iter().map(|&id| ReviewId(id))).expect("not empty");
        ui.say(&format!(
            "Reviews read:\n{}",
            seen.ids()
                .iter()
                .map(|id| format!("  {id}"))
                .collect::<Vec<_>>()
                .join("\n")
        ));
        (CompletionChange::Acknowledge(seen), DONE_QUESTION)
    };
    if !agreed(ui, &mut ctrl_c, question, yes, options.json).await? {
        return Err(ReviewError::Interrupted.into());
    }
    let marked = ctrl_c
        .send(
            scope,
            Write::Done,
            hub.set_review_responses_done(scope, &change),
        )
        .await?;
    Receipt {
        status: match change {
            CompletionChange::Acknowledge(_) => "marked_done",
            CompletionChange::Clear => "cleared_done",
        },
        scope,
        review: None,
        response_id: None,
        response: None,
        done: Some(marked),
    }
    .print(ui, options.json);
    Ok(Exit::Ok)
}

const DONE_QUESTION: &str = "Mark these reviews as read and responses finished?";

/// `--batch`'s file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchFile {
    version: u32,
    responses: Vec<BatchEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchEntry {
    response_id: Uuid,
    review_id: Uuid,
    finding_id: String,
    status: BatchStance,
    body: String,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BatchStance {
    Addressed,
    WillAddress,
    Clarified,
    Disputed,
}

impl From<BatchStance> for ResponseStance {
    fn from(stance: BatchStance) -> Self {
        match stance {
            BatchStance::Addressed => ResponseStance::Addressed,
            BatchStance::WillAddress => ResponseStance::WillAddress,
            BatchStance::Clarified => ResponseStance::Clarified,
            BatchStance::Disputed => ResponseStance::Disputed,
        }
    }
}

/// Every entry checked, before anything is sent. Errors name the place, never the text.
pub(super) fn parse_batch(raw: &[u8]) -> Result<Vec<(ReviewId, NewResponse)>, ReviewError> {
    let invalid = |why: String| ReviewError::InputInvalid(format!("The batch file: {why}"));
    let text = std::str::from_utf8(raw).map_err(|_| invalid("it isn't UTF-8".into()))?;
    let file: BatchFile = serde_json::from_str(text).map_err(|err| {
        invalid(format!(
            "it doesn't match the format (line {}, column {}: {:?} error)",
            err.line(),
            err.column(),
            err.classify()
        ))
    })?;
    if file.version != 1 {
        return Err(invalid(format!("version {} isn't 1", file.version)));
    }
    if file.responses.is_empty() || file.responses.len() > BATCH_MAX_ITEMS {
        return Err(invalid(format!(
            "responses has {} entries; it takes 1 to {BATCH_MAX_ITEMS}",
            file.responses.len()
        )));
    }
    let mut out: Vec<(ReviewId, NewResponse)> = Vec::new();
    for (i, entry) in file.responses.into_iter().enumerate() {
        let at = |field: &str| format!("responses[{i}].{field}");
        let id = ResponseId(entry.response_id);
        if out.iter().any(|(_, n)| n.id == id) {
            return Err(invalid(format!(
                "{} repeats an earlier response_id",
                at("response_id")
            )));
        }
        let finding = FindingId::parse(&entry.finding_id)
            .map_err(|why| invalid(format!("{}: {why}", at("finding_id"))))?;
        let body = ResponseBody::parse(&entry.body)
            .map_err(|why| invalid(format!("{}: {why}", at("body"))))?;
        out.push((
            ReviewId(entry.review_id),
            NewResponse {
                id,
                finding,
                stance: entry.status.into(),
                body,
            },
        ));
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemStatus {
    Posted,
    Replayed,
    Failed,
    Uncertain,
    NotAttempted,
}

impl ItemStatus {
    fn key(self) -> &'static str {
        match self {
            ItemStatus::Posted => "posted",
            ItemStatus::Replayed => "replayed",
            ItemStatus::Failed => "failed",
            ItemStatus::Uncertain => "uncertain",
            ItemStatus::NotAttempted => "not_attempted",
        }
    }
}

const BATCH_AGAIN: &str = "Run the same command again with the same file: items Hub already has \
                           replay, and the rest are sent.";

/// The batch's result, from the item it stopped at: its error says what to do and who does it.
pub(super) fn batch_outcome(stop: Option<&(usize, CliError)>) -> (&'static str, Exit, Hint) {
    let Some((i, err)) = stop else {
        return ("complete", Exit::Ok, done_hint());
    };
    let exit = Exit::from(err);
    let next = err.next();
    let step = match err {
        CliError::Review(ReviewError::Interrupted) => {
            format!("Stopped on Ctrl-C before item {i} was sent. {BATCH_AGAIN}")
        }
        CliError::Review(ReviewError::Uncertain { .. }) => {
            format!("Hub's answer to item {i} was lost. {BATCH_AGAIN}")
        }
        CliError::Hub(HubError::RateLimited { retry_after }) => {
            let wait = retry_after.map_or_else(
                || "Wait a minute or two".to_owned(),
                |wait| format!("Hub asks for {} seconds; wait that long", wait.as_secs()),
            );
            format!("Hub is rate limiting requests at item {i}. {wait}, then: {BATCH_AGAIN}")
        }
        _ => format!(
            "Item {i} failed: {} Once that's done, run the same command again with the same \
             file: the items before it replay.",
            next.step
        ),
    };
    let status = if exit == Exit::Incomplete {
        "incomplete"
    } else {
        "failed"
    };
    let hint = Hint {
        step: Some(step),
        retry: next.retry,
        who: next.who,
    };
    (status, exit, hint)
}

async fn run_batch(
    hub: &impl HubApi,
    ui: &impl Ui,
    flags: &TargetFlags,
    path: &Path,
    json: bool,
    ctrl_c: &mut CtrlC<'_>,
) -> Result<Exit, CliError> {
    let scope = exact(flags)?;
    let raw = read_limited(path, BATCH_MAX_BYTES, "--batch")?;
    let entries = parse_batch(&raw)?;
    // Advisory: Hub checks each one again as it writes.
    let read = async {
        hub.reviews(&selector(scope), ReviewReadView::Full, None)
            .await
            .map_err(CliError::from)
    };
    let snapshot = ctrl_c.before(read).await?;
    for (i, (review, new)) in entries.iter().enumerate() {
        match find_finding(&snapshot, *review, &new.finding) {
            None => return Err(selection_error(&snapshot, *review, &new.finding).into()),
            Some((_, found)) if !shown_on_web(found.kind) => {
                ui.say(&format!("Item {i}: {THREADS_ON_WEB}"));
            }
            Some(_) => {}
        }
    }
    let mut statuses = vec![ItemStatus::NotAttempted; entries.len()];
    let mut responses: Vec<Option<ReviewResponse>> = vec![None; entries.len()];
    let mut stop: Option<(usize, CliError)> = None;
    for (i, (review, new)) in entries.iter().enumerate() {
        let write = post_write(*review, new, false);
        match ctrl_c
            .send(scope, write, hub.post_review_response(scope, *review, new))
            .await
        {
            Ok(posted) => {
                statuses[i] = if posted.created {
                    ItemStatus::Posted
                } else {
                    ItemStatus::Replayed
                };
                responses[i] = Some(posted.response);
            }
            Err(err) => {
                statuses[i] = match &err {
                    CliError::Review(ReviewError::Interrupted) => ItemStatus::NotAttempted,
                    CliError::Review(ReviewError::Uncertain { .. }) => ItemStatus::Uncertain,
                    _ => ItemStatus::Failed,
                };
                stop = Some((i, err));
                break;
            }
        }
    }
    let (status, exit, hint) = batch_outcome(stop.as_ref());
    let count = |s: ItemStatus| statuses.iter().filter(|&&x| x == s).count();
    ui.say(&format!(
        "Posted {} and replayed {} of {} responses.",
        count(ItemStatus::Posted),
        count(ItemStatus::Replayed),
        entries.len()
    ));
    if let Some((i, err)) = &stop
        && statuses[*i] != ItemStatus::NotAttempted
    {
        ui.say(&format!(
            "Item {i} ({}) is {}: {err}",
            entries[*i].1.id,
            statuses[*i].key()
        ));
    }
    if let Some(step) = &hint.step {
        ui.say(step);
    }
    if json {
        let items: Vec<Value> = entries
            .iter()
            .enumerate()
            .map(|(i, (review, new))| {
                let error = match &stop {
                    Some((at, err)) if *at == i && statuses[i] != ItemStatus::NotAttempted => {
                        err.json()["error"].clone()
                    }
                    _ => Value::Null,
                };
                json!({
                    "index": i,
                    "review_id": review.to_string(),
                    "finding_id": new.finding.as_str(),
                    "response_id": new.id.to_string(),
                    "status": statuses[i].key(),
                    "response": responses[i].as_ref().map_or(Value::Null, report::response),
                    "error": error,
                })
            })
            .collect();
        let retry_after = match &stop {
            Some((_, CliError::Hub(HubError::RateLimited { retry_after }))) => {
                retry_after.map(|wait| wait.as_secs())
            }
            _ => None,
        };
        let mut out = serde_json::Map::new();
        out.insert("status".into(), json!(status));
        out.insert("target".into(), scope_json(scope));
        out.insert("results".into(), json!(items));
        out.insert("retry_after_seconds".into(), json!(retry_after));
        hint.add_to(&mut out);
        outln!("{}", Value::Object(out));
    }
    Ok(exit)
}
