//! Writing to a target's reviews: responses, their edits and deletes, and the done mark. At a
//! terminal, prompts fill in what the flags leave out; elsewhere every input is a flag, the
//! target is exact, and nothing is asked.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::error::{NO_REVISION, NO_TERMINAL, ONE_RESPONSE, WITH_YES, Write};
use super::filter::{FilterFlags, FindingFilter, KIND_ORDER, ResponseState, by_severity};
use super::render::{self, Page};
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
use crate::ui::{PromptError, Ui};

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
    let single =
        options.status.is_some() || options.body.is_some() || options.response_id.is_some();
    if single || !terminal {
        return single_response(hub, ui, &target, options, terminal, &mut ctrl_c).await;
    }
    walk(hub, ui, &target, &options, &mut ctrl_c).await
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
            "--kind, --severity, --min-severity, --response-state and --needs-response pick \
             findings for the walk; one response names its finding with --review and --finding"
                .into(),
        )
        .into());
    }
    let why = if terminal { ONE_RESPONSE } else { NO_TERMINAL };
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

/// The finding as the walk shows it before asking.
fn show_finding(ui: &impl Ui, finding: &Finding, state: ResponseState) {
    let view = super::filter::FindingView { finding, state };
    ui.say(&render::one_finding(&PLAIN, &view).join("\n"));
}

/// Prompts and their context go to stderr, unstyled; only `reviews show` styles stdout.
const PLAIN: Page = Page {
    colors: false,
    width: 80,
};

/// What the walk visits: findings the viewer may answer, that the filters keep.
fn to_visit<'a>(
    snapshot: &'a ReviewSnapshot,
    filters: &FilterFlags,
) -> Vec<(&'a Review, &'a Finding, ResponseState)> {
    let any_filter = !FindingFilter::new(filters).is_empty();
    let mut flags = filters.clone();
    if !any_filter {
        flags.needs_response = true;
    }
    let filter = FindingFilter::new(&flags);
    let view = filter.apply(snapshot);
    let mut out = Vec::new();
    for review in &view.reviews {
        if !(review.review.viewer_can_respond && review.review.accepts_responses) {
            continue;
        }
        let mut findings = Vec::new();
        for (kind, _) in KIND_ORDER {
            findings.extend(by_severity(&review.findings, kind));
        }
        let named = |f: &Finding| filters.findings.iter().any(|id| id == f.id.as_str());
        findings.retain(|f| f.finding.answerable || named(f.finding));
        // Needing a response first, each group in display order.
        findings.sort_by_key(|f| f.state != ResponseState::NeedsResponse);
        out.extend(
            findings
                .into_iter()
                .map(|f| (review.review, f.finding, f.state)),
        );
    }
    out
}

enum Choice {
    Stance(ResponseStance),
    Edit,
    Delete,
    Skip,
    Stop,
}

async fn walk(
    hub: &impl HubApi,
    ui: &impl Ui,
    target: &Target,
    options: &RespondOptions,
    ctrl_c: &mut CtrlC<'_>,
) -> Result<Exit, CliError> {
    let snapshot = ctrl_c.before(load(hub, target)).await?;
    FindingFilter::new(&options.filters).check(snapshot.reviews().unwrap_or_default())?;
    // Every write, and the read before the done mark, goes to this one target.
    let scope = scope_for(&options.target, &snapshot);
    let state = super::lifecycle::ReviewState::of(&snapshot);
    ui.say(&render::header(&PLAIN, &snapshot, state.message()).join("\n"));
    let visits = to_visit(&snapshot, &options.filters);
    ui.esc_cancels();
    let mut posted = 0;
    let mut stopped = false;
    if visits.is_empty() {
        ui.say("No finding here needs a response from you.");
    }
    for (i, (review, finding, state)) in visits.iter().enumerate() {
        // A finding's id is only unique within its review.
        ui.say(&format!(
            "── {} of {} · review {} ──",
            i + 1,
            visits.len(),
            review.id
        ));
        show_finding(ui, finding, *state);
        match answer(hub, ui, scope, review, finding, ctrl_c).await? {
            Answered::Posted => posted += 1,
            Answered::Skipped => {}
            Answered::Stop => {
                stopped = true;
                break;
            }
        }
    }
    if posted > 0 {
        ui.say(&format!(
            "Posted {posted} response{}.",
            if posted == 1 { "" } else { "s" }
        ));
    }
    if !stopped {
        offer_done(hub, ui, scope, ctrl_c).await?;
    }
    Ok(Exit::Ok)
}

enum Answered {
    Posted,
    Skipped,
    Stop,
}

/// One finding: pick a stance (or skip, stop, edit or delete), write, preview, post.
async fn answer(
    hub: &impl HubApi,
    ui: &impl Ui,
    scope: ReviewScope,
    review: &Review,
    finding: &Finding,
    ctrl_c: &mut CtrlC<'_>,
) -> Result<Answered, CliError> {
    let own: Vec<&ReviewResponse> = finding
        .responses
        .iter()
        .filter(|r| r.viewer_can_edit)
        .collect();
    loop {
        let mut choices: Vec<(String, Choice)> = ResponseStance::ALL
            .iter()
            .map(|&s| (s.label().to_owned(), Choice::Stance(s)))
            .collect();
        if !own.is_empty() {
            choices.push(("Edit your response".into(), Choice::Edit));
            choices.push(("Delete your response".into(), Choice::Delete));
        }
        choices.push(("Skip".into(), Choice::Skip));
        choices.push(("Stop".into(), Choice::Stop));
        let cursor = if finding.kind == FindingKind::Question {
            2
        } else {
            choices.len() - 2
        };
        let labels: Vec<String> = choices.iter().map(|(l, _)| l.clone()).collect();
        let picked = match ui.select(
            &format!(
                "How are you responding to {}?",
                render::line(finding.id.as_str())
            ),
            "Replies post at once. Skip leaves it for later; Stop ends here.",
            &labels,
            cursor,
        ) {
            Ok(i) => i,
            Err(PromptError::Cancelled) => return Ok(Answered::Stop),
            Err(err) => return Err(CliError::Prompt(err)),
        };
        let stance = match &choices[picked].1 {
            Choice::Skip => return Ok(Answered::Skipped),
            Choice::Stop => return Ok(Answered::Stop),
            Choice::Edit => {
                let Some(response) = pick_own(ui, &own)? else {
                    continue;
                };
                let change = Change {
                    scope,
                    review: review.id,
                    response,
                };
                if edit_one(hub, ui, change, None, None, None, false, ctrl_c)
                    .await?
                    .is_none()
                {
                    continue;
                }
                return Ok(Answered::Skipped);
            }
            Choice::Delete => {
                let Some(response) = pick_own(ui, &own)? else {
                    continue;
                };
                let change = Change {
                    scope,
                    review: review.id,
                    response,
                };
                if delete_one(hub, ui, change, None, false, ctrl_c)
                    .await?
                    .is_none()
                {
                    continue;
                }
                return Ok(Answered::Skipped);
            }
            Choice::Stance(stance) => *stance,
        };
        let Some(body) = write_body(ui, ctrl_c).await? else {
            continue;
        };
        let new = NewResponse {
            id: ResponseId(Uuid::new_v4()),
            finding: finding.id.clone(),
            stance,
            body,
        };
        if !shown_on_web(finding.kind) {
            ui.say(THREADS_ON_WEB);
        }
        preview(ui, &new, finding.kind);
        if !ctrl_c.before(ui.confirm("Post this reply?")).await? {
            continue;
        }
        let write = post_write(review.id, &new, true);
        let posted = ctrl_c
            .send(
                scope,
                write,
                hub.post_review_response(scope, review.id, &new),
            )
            .await?;
        for line in receipt_for_post(scope, review.id, posted).lines() {
            ui.say(&line);
        }
        return Ok(Answered::Posted);
    }
}

/// The composer, until it gives a body Hub takes or is cancelled.
async fn write_body(
    ui: &impl Ui,
    ctrl_c: &mut CtrlC<'_>,
) -> Result<Option<ResponseBody>, CliError> {
    loop {
        let composed = ctrl_c
            .before(async {
                Ok(ui
                    .compose(
                        "Write the reply in Markdown.",
                        "Enter .send on its own line to preview it, or .cancel to go back. For long unwrapped paragraphs, use --body-file.",
                    )
                    .await)
            })
            .await?;
        let text = match composed {
            Ok(Some(text)) => text,
            Ok(None) | Err(PromptError::Cancelled) => return Ok(None),
            Err(err) => return Err(CliError::Prompt(err)),
        };
        match ResponseBody::parse(&text) {
            Ok(body) => return Ok(Some(body)),
            Err(why) => ui.say(&format!("Hub won't take that: {why}. Write it again.")),
        }
    }
}

/// One of the viewer's responses, as a picker shows it.
fn response_label(r: &ReviewResponse) -> String {
    let first = render::line(r.body.lines().next().unwrap_or(""));
    format!(
        "{} · {} · {} · {}",
        render::line(&r.finding_id),
        r.stance.label(),
        r.id,
        console::truncate_str(&first, 40, "…")
    )
}

fn pick_own<'a>(
    ui: &impl Ui,
    own: &[&'a ReviewResponse],
) -> Result<Option<&'a ReviewResponse>, CliError> {
    if own.len() == 1 {
        return Ok(Some(own[0]));
    }
    let labels: Vec<String> = own.iter().map(|r| response_label(r)).collect();
    match ui.select("Which response?", "", &labels, 0) {
        Ok(i) => Ok(Some(own[i])),
        Err(PromptError::Cancelled) => Ok(None),
        Err(err) => Err(CliError::Prompt(err)),
    }
}

fn cancelled(err: PromptError) -> CliError {
    match err {
        PromptError::Cancelled => ReviewError::Interrupted.into(),
        err => CliError::Prompt(err),
    }
}

/// At the end of a walk: when the pinned target still waits for the done mark, the viewer may
/// make it, and every finding that asks for a response has one, read them all again, list
/// them, and ask.
async fn offer_done(
    hub: &impl HubApi,
    ui: &impl Ui,
    scope: ReviewScope,
    ctrl_c: &mut CtrlC<'_>,
) -> Result<(), CliError> {
    let read = async {
        hub.reviews(&selector(scope), ReviewReadView::Full, None)
            .await
            .map_err(CliError::from)
    };
    let snapshot = ctrl_c.before(read).await?;
    if snapshot.target.scope() != scope {
        ui.say(
            "The upload became a version while you answered, so its reviews weren't marked \
             done. Run valency reviews done for the version when you're ready.",
        );
        return Ok(());
    }
    let reviews = snapshot.reviews().unwrap_or_default();
    let may_mark = reviews
        .iter()
        .any(|r| r.viewer_can_respond && r.accepts_responses);
    let unanswered = reviews
        .iter()
        .filter(|r| r.accepts_responses)
        .flat_map(|r| r.findings.iter())
        .any(|f| f.answerable && f.responses.is_empty());
    if !snapshot.author_team || !snapshot.responses_pending || !may_mark || unanswered {
        return Ok(());
    }
    let mut lines = vec!["Every finding that asks for a response has one. The reviews:".to_owned()];
    lines.extend(reviews.iter().map(|r| format!("  {}", r.id)));
    ui.say(&lines.join("\n"));
    if !ctrl_c.before(ui.confirm(DONE_QUESTION)).await? {
        return Ok(());
    }
    let seen = SeenReviews::new(reviews.iter().map(|r| r.id)).expect("not empty");
    let change = CompletionChange::Acknowledge(seen);
    let done = ctrl_c
        .send(
            scope,
            Write::Done,
            hub.set_review_responses_done(scope, &change),
        )
        .await?;
    let receipt = Receipt {
        status: "marked_done",
        scope,
        review: None,
        response_id: None,
        response: None,
        done: Some(done),
    };
    for line in receipt.lines() {
        ui.say(&line);
    }
    Ok(())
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

/// The response the flags name, or one picked from the viewer's own.
fn choose_response<'a>(
    ui: &impl Ui,
    snapshot: &'a ReviewSnapshot,
    review: Option<Uuid>,
    response: Option<Uuid>,
) -> Result<(ReviewId, &'a ReviewResponse), CliError> {
    let own: Vec<(ReviewId, &ReviewResponse)> = snapshot
        .reviews()
        .unwrap_or_default()
        .iter()
        .filter(|r| review.is_none_or(|id| r.id.0 == id))
        .flat_map(|r| {
            r.findings
                .iter()
                .flat_map(|f| f.responses.iter())
                .chain(r.unmatched_responses.iter())
                .filter(|resp| resp.viewer_can_edit)
                .map(move |resp| (r.id, resp))
        })
        .filter(|(_, resp)| response.is_none_or(|id| resp.id.0 == id))
        .collect();
    match own.as_slice() {
        [] => Err(ReviewError::SelectionInvalid {
            what: match response {
                Some(id) => format!("You have no editable response {id} here"),
                None => "You have no response here you can edit or delete".into(),
            },
            visible: vec![],
        }
        .into()),
        [one] => Ok(*one),
        many => {
            let labels: Vec<String> = many.iter().map(|(_, r)| response_label(r)).collect();
            let i = ui
                .select("Which response?", "", &labels, 0)
                .map_err(cancelled)?;
            Ok(many[i])
        }
    }
}

fn change_terminal(ui: &impl Ui, options: &ChangeOptions) -> bool {
    ui.is_terminal() && !options.json && !options.body.as_ref().is_some_and(BodySource::is_stdin)
}

/// The response an edit or delete works on, and where.
struct Change<'a> {
    scope: ReviewScope,
    review: ReviewId,
    response: &'a ReviewResponse,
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
    if !change_terminal(ui, &options) {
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
            NO_TERMINAL,
        )?;
        let scope = exact(&options.target)?;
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
        return Ok(Exit::Ok);
    }
    let target = options.target.resolve(root)?;
    let snapshot = ctrl_c.before(load(hub, &target)).await?;
    let scope = scope_for(&options.target, &snapshot);
    ui.esc_cancels();
    let (review, response) = choose_response(ui, &snapshot, options.review, options.response)?;
    let change = Change {
        scope,
        review,
        response,
    };
    let receipt = edit_one(
        hub,
        ui,
        change,
        revision,
        options.status,
        body,
        true,
        &mut ctrl_c,
    )
    .await?;
    if let Some(receipt) = receipt {
        receipt.print(ui, false);
    }
    Ok(Exit::Ok)
}

/// A response as the edit and delete prompts show it.
fn show_response(ui: &impl Ui, response: &ReviewResponse) {
    let mut lines = vec![format!(
        "{} | {} | Response {}",
        response.stance.label(),
        render::line(&response.finding_id),
        response.id
    )];
    lines.extend(
        render::block(&response.body)
            .lines()
            .map(|l| format!("  {l}")),
    );
    ui.say(&lines.join("\n"));
}

/// Shows the response, asks what to keep, previews and sends. None when the edit was dropped.
#[allow(clippy::too_many_arguments)]
async fn edit_one(
    hub: &impl HubApi,
    ui: &impl Ui,
    change: Change<'_>,
    revision: Option<ResponseRevision>,
    status: Option<ResponseStance>,
    body: Option<ResponseBody>,
    standalone: bool,
    ctrl_c: &mut CtrlC<'_>,
) -> Result<Option<Receipt>, CliError> {
    let Change {
        scope,
        review,
        response,
    } = change;
    show_response(ui, response);
    let status = match status {
        Some(status) => Some(status),
        None => {
            let mut labels = vec![format!("Keep: {}", response.stance.label())];
            labels.extend(ResponseStance::ALL.iter().map(|s| s.label().to_owned()));
            let i = match ui.select("Which stance?", "", &labels, 0) {
                Ok(i) => i,
                Err(PromptError::Cancelled) if !standalone => return Ok(None),
                Err(err) => return Err(cancelled(err)),
            };
            (i > 0).then(|| ResponseStance::ALL[i - 1])
        }
    };
    let body = match body {
        Some(body) => Some(body),
        None => {
            let labels = vec!["Keep the reply".to_owned(), "Write a new reply".to_owned()];
            let picked = match ui.select("The reply?", "", &labels, 0) {
                Ok(i) => i,
                Err(PromptError::Cancelled) if !standalone => return Ok(None),
                Err(err) => return Err(cancelled(err)),
            };
            if picked == 1 {
                write_body(ui, ctrl_c).await?
            } else {
                None
            }
        }
    };
    let status = status.filter(|s| response.stance.key() != s.key());
    let Some(patch) = ResponsePatch::new(status, body) else {
        let receipt = Receipt {
            status: "unchanged",
            scope,
            review: Some(review),
            response_id: Some(response.id),
            response: Some(response.clone()),
            done: None,
        };
        return Ok(standalone.then_some(receipt));
    };
    let stance = patch
        .stance()
        .map_or(response.stance.label(), ResponseStance::label);
    let mut lines = vec![format!("{stance} | {}", render::line(&response.finding_id))];
    let text = patch
        .body()
        .map_or(response.body.as_str(), ResponseBody::as_str);
    lines.extend(render::block(text).lines().map(|l| format!("  {l}")));
    ui.say(&lines.join("\n"));
    if !ctrl_c.before(ui.confirm("Save this edit?")).await? {
        if standalone {
            return Err(ReviewError::Interrupted.into());
        }
        return Ok(None);
    }
    let Some(revision) = revision.or_else(|| response.revision.clone()) else {
        return Err(ReviewError::InputRequired {
            missing: "--if-revision REVISION".into(),
            why: NO_REVISION,
        }
        .into());
    };
    let write = Write::Edit {
        review,
        response: response.id,
    };
    let edited = ctrl_c
        .send(
            scope,
            write,
            hub.edit_review_response(scope, review, response.id, &revision, &patch),
        )
        .await?;
    let receipt = Receipt {
        status: "edited",
        scope,
        review: Some(review),
        response_id: Some(response.id),
        response: Some(edited),
        done: None,
    };
    if !standalone {
        for line in receipt.lines() {
            ui.say(&line);
        }
    }
    Ok(Some(receipt))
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
    if !change_terminal(ui, &options) || yes {
        missing(
            &[
                ("--review REVIEW_ID", options.review.is_some()),
                ("--response RESPONSE_ID", options.response.is_some()),
                ("--if-revision REVISION", revision.is_some()),
            ],
            if yes { WITH_YES } else { NO_TERMINAL },
        )?;
        let scope = exact(&options.target)?;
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
        deleted(scope, review, response).print(ui, options.json);
        return Ok(Exit::Ok);
    }
    let target = options.target.resolve(root)?;
    let snapshot = ctrl_c.before(load(hub, &target)).await?;
    let scope = scope_for(&options.target, &snapshot);
    ui.esc_cancels();
    let (review, response) = choose_response(ui, &snapshot, options.review, options.response)?;
    let change = Change {
        scope,
        review,
        response,
    };
    let Some(receipt) = delete_one(hub, ui, change, revision, true, &mut ctrl_c).await? else {
        return Err(ReviewError::Interrupted.into());
    };
    receipt.print(ui, false);
    Ok(Exit::Ok)
}

const DELETE_QUESTION: &str = "Delete this response? This cannot be undone.";

fn deleted(scope: ReviewScope, review: ReviewId, response: ResponseId) -> Receipt {
    Receipt {
        status: "deleted",
        scope,
        review: Some(review),
        response_id: Some(response),
        response: None,
        done: None,
    }
}

async fn delete_one(
    hub: &impl HubApi,
    ui: &impl Ui,
    change: Change<'_>,
    revision: Option<ResponseRevision>,
    standalone: bool,
    ctrl_c: &mut CtrlC<'_>,
) -> Result<Option<Receipt>, CliError> {
    let Change {
        scope,
        review,
        response,
    } = change;
    show_response(ui, response);
    if !ctrl_c.before(ui.confirm(DELETE_QUESTION)).await? {
        if standalone {
            return Err(ReviewError::Interrupted.into());
        }
        return Ok(None);
    }
    let Some(revision) = revision.or_else(|| response.revision.clone()) else {
        return Err(ReviewError::InputRequired {
            missing: "--if-revision REVISION".into(),
            why: NO_REVISION,
        }
        .into());
    };
    let write = Write::Delete {
        review,
        response: response.id,
    };
    ctrl_c
        .send(
            scope,
            write,
            hub.delete_review_response(scope, review, response.id, &revision),
        )
        .await?;
    let receipt = deleted(scope, review, response.id);
    if !standalone {
        for line in receipt.lines() {
            ui.say(&line);
        }
    }
    Ok(Some(receipt))
}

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
    let terminal = ui.is_terminal() && !options.json;
    if !terminal || yes {
        missing(
            &[(
                "--seen-review REVIEW_ID for each review the researcher read",
                options.undo || !options.seen.is_empty(),
            )],
            if yes { WITH_YES } else { NO_TERMINAL },
        )?;
        exact(&options.target)?;
    }
    let (scope, change, question) = if options.undo || !options.seen.is_empty() {
        let scope = match exact_scope(&options.target) {
            Some(scope) => scope,
            None => {
                let target = options.target.resolve(root)?;
                ctrl_c.before(load(hub, &target)).await?.target.scope()
            }
        };
        if options.undo {
            (
                scope,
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
            (scope, CompletionChange::Acknowledge(seen), DONE_QUESTION)
        }
    } else {
        // At a terminal: read every review, unfiltered, and name each one before asking.
        let target = options.target.resolve(root)?;
        let snapshot = ctrl_c.before(load(hub, &target)).await?;
        let scope = scope_for(&options.target, &snapshot);
        let reviews = snapshot.reviews().unwrap_or_default();
        let Some(seen) = SeenReviews::new(reviews.iter().map(|r| r.id)) else {
            return Err(crate::hub::error::refusal(
                409,
                "review_responses_no_review",
                "There is no review to mark done yet.",
            )
            .into());
        };
        let unanswered = reviews
            .iter()
            .filter(|r| r.accepts_responses)
            .flat_map(|r| r.findings.iter())
            .filter(|f| f.answerable && f.responses.is_empty())
            .count();
        let mut lines = vec![format!("{} review(s):", reviews.len())];
        for review in reviews {
            lines.push(format!("  {} · received {}", review.id, review.received_at));
        }
        if unanswered > 0 {
            lines.push(format!(
                "{unanswered} finding(s) that ask for a response have none yet."
            ));
        }
        ui.say(&lines.join("\n"));
        (scope, CompletionChange::Acknowledge(seen), DONE_QUESTION)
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
