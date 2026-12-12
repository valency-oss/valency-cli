//! Writing to a target's reviews: responses, their edits and deletes, and the done mark. At a
//! terminal, prompts fill in what the flags leave out; elsewhere every input is a flag, the
//! target is exact, and nothing is asked.

use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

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
use crate::output::{errln, outln};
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
fn write_failed(err: HubError, scope: ReviewScope, response: Option<ResponseId>) -> CliError {
    let lost = match &err {
        HubError::Network(_) | HubError::Unexpected { .. } => true,
        HubError::Api(api) => api.status >= 500,
        _ => false,
    };
    if lost {
        ReviewError::Uncertain {
            err,
            scope,
            response,
        }
        .into()
    } else {
        err.into()
    }
}

fn exact_scope(target: &TargetFlags) -> Option<ReviewScope> {
    match (target.version, target.submission) {
        (Some(v), _) => Some(ReviewScope::Version(WorkVersionId(v))),
        (_, Some(s)) => Some(ReviewScope::Submission(SubmissionId(s))),
        _ => None,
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

fn missing(flags: &[(&str, bool)]) -> Result<(), CliError> {
    let absent: Vec<&str> = flags
        .iter()
        .filter(|(_, given)| !given)
        .map(|(flag, _)| *flag)
        .collect();
    if absent.is_empty() {
        Ok(())
    } else {
        Err(ReviewError::InputRequired(absent.join(", ")).into())
    }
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
    if let Some(batch) = &options.batch {
        return run_batch(hub, ui, &options.target, batch, options.json, interrupt).await;
    }
    let target = options.target.resolve(root)?;
    let terminal = ui.is_terminal()
        && !options.json
        && !options.body.as_ref().is_some_and(BodySource::is_stdin);
    let single =
        options.status.is_some() || options.body.is_some() || options.response_id.is_some();
    if single || !terminal {
        return single_response(hub, ui, &target, options, terminal, interrupt).await;
    }
    walk(hub, ui, &target, &options, interrupt).await
}

async fn single_response(
    hub: &impl HubApi,
    ui: &impl Ui,
    target: &Target,
    options: RespondOptions,
    terminal: bool,
    interrupt: impl Future<Output = ()>,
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
    missing(&[
        ("--review REVIEW_ID", filters.reviews.len() == 1),
        ("--finding FINDING_ID", filters.findings.len() == 1),
        ("--status STANCE", status.is_some()),
        ("--body TEXT or --body-file FILE", body.is_some()),
    ])?;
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
    let snapshot = load(hub, target).await?;
    let found = find_finding(&snapshot, review, &finding);
    let Some((_, found)) = found else {
        return Err(selection_error(&snapshot, review, &finding).into());
    };
    if matches!(found.kind, FindingKind::Strength | FindingKind::Comment) {
        errln!("{THREADS_ON_WEB}");
    }
    let scope = scope_for(&flags, &snapshot);
    if terminal {
        preview(ui, &new, found.kind);
        if !ui.confirm("Post this reply?").await? {
            return Err(ReviewError::Interrupted.into());
        }
    } else {
        ui.say(&format!("Response {}", new.id));
    }
    let posted = send_post(hub, scope, review, &new, interrupt).await?;
    receipt_for_post(scope, review, posted).print(ui, json);
    Ok(Exit::Ok)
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
            what: format!("Review {review} has no finding {finding}"),
            visible: r.findings.iter().map(|f| f.id.to_string()).collect(),
        },
    }
}

async fn send_post(
    hub: &impl HubApi,
    scope: ReviewScope,
    review: ReviewId,
    new: &NewResponse,
    interrupt: impl Future<Output = ()>,
) -> Result<PostedResponse, CliError> {
    tokio::select! {
        posted = hub.post_review_response(scope, review, new) => {
            posted.map_err(|err| write_failed(err, scope, Some(new.id)))
        }
        () = interrupt => Err(ReviewError::Uncertain {
            err: HubError::Network("stopped on Ctrl-C while sending".into()),
            scope,
            response: Some(new.id),
        }.into()),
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
    let mut lines = vec![format!("{} | {}", new.stance.label(), new.finding)];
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
    interrupt: impl Future<Output = ()>,
) -> Result<Exit, CliError> {
    let snapshot = load(hub, target).await?;
    FindingFilter::new(&options.filters).check(snapshot.reviews().unwrap_or_default())?;
    let scope = scope_for(&options.target, &snapshot);
    let state = super::lifecycle::ReviewState::of(&snapshot);
    ui.say(&render::header(&PLAIN, &snapshot, state.message()).join("\n"));
    let visits = to_visit(&snapshot, &options.filters);
    ui.esc_cancels();
    tokio::pin!(interrupt);
    let mut posted = 0;
    let mut stopped = false;
    if visits.is_empty() {
        ui.say("No finding here needs a response from you.");
    }
    for (i, (review, finding, state)) in visits.iter().enumerate() {
        ui.say(&format!("── {} of {} ──", i + 1, visits.len()));
        show_finding(ui, finding, *state);
        let outcome = tokio::select! {
            outcome = answer(hub, ui, scope, review, finding) => outcome,
            () = &mut interrupt => return Err(ReviewError::Interrupted.into()),
        };
        match outcome? {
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
        offer_done(hub, ui, target, scope, &mut interrupt).await?;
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
            &format!("How are you responding to {}?", finding.id),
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
                let response = pick_own(ui, &own)?;
                edit_one(hub, ui, scope, review.id, response, None, None, None, false).await?;
                return Ok(Answered::Skipped);
            }
            Choice::Delete => {
                let response = pick_own(ui, &own)?;
                delete_one(hub, ui, scope, review.id, response, None, false).await?;
                return Ok(Answered::Skipped);
            }
            Choice::Stance(stance) => *stance,
        };
        let Some(body) = write_body(ui).await? else {
            continue;
        };
        let new = NewResponse {
            id: ResponseId(Uuid::new_v4()),
            finding: finding.id.clone(),
            stance,
            body,
        };
        preview(ui, &new, finding.kind);
        if !ui.confirm("Post this reply?").await? {
            continue;
        }
        let posted = hub
            .post_review_response(scope, review.id, &new)
            .await
            .map_err(|err| write_failed(err, scope, Some(new.id)))?;
        for line in receipt_for_post(scope, review.id, posted).lines() {
            ui.say(&line);
        }
        return Ok(Answered::Posted);
    }
}

/// The composer, until it gives a body Hub takes or is cancelled.
async fn write_body(ui: &impl Ui) -> Result<Option<ResponseBody>, CliError> {
    loop {
        let text = match ui
            .compose(
                "Write the reply in Markdown.",
                "Enter .send on its own line to preview it, or .cancel to go back.",
            )
            .await
        {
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

fn pick_own<'a>(ui: &impl Ui, own: &[&'a ReviewResponse]) -> Result<&'a ReviewResponse, CliError> {
    if own.len() == 1 {
        return Ok(own[0]);
    }
    let labels: Vec<String> = own
        .iter()
        .map(|r| {
            let first = render::line(r.body.lines().next().unwrap_or(""));
            format!(
                "{} · {} · {}",
                r.stance.label(),
                r.id,
                console::truncate_str(&first, 40, "…")
            )
        })
        .collect();
    ui.select("Which response?", "", &labels, 0)
        .map(|i| own[i])
        .map_err(|err| match err {
            PromptError::Cancelled => ReviewError::Interrupted.into(),
            err => CliError::Prompt(err),
        })
}

/// At the end of a walk: when every finding the viewer may answer has a response and the mark
/// doesn't cover every review, read them all again, list them, and ask.
async fn offer_done(
    hub: &impl HubApi,
    ui: &impl Ui,
    target: &Target,
    scope: ReviewScope,
    interrupt: &mut std::pin::Pin<&mut impl Future<Output = ()>>,
) -> Result<(), CliError> {
    let snapshot = load(hub, target).await?;
    let reviews = snapshot.reviews().unwrap_or_default();
    let open = reviews
        .iter()
        .filter(|r| r.viewer_can_respond && r.accepts_responses)
        .flat_map(|r| r.findings.iter())
        .any(|f| f.answerable && f.responses.is_empty());
    let covered = snapshot
        .responses_done
        .as_ref()
        .is_some_and(|d| d.covers_latest);
    if !snapshot.author_team || reviews.is_empty() || open || covered {
        return Ok(());
    }
    let mut lines = vec!["Every finding that asks for a response has one. The reviews:".to_owned()];
    lines.extend(reviews.iter().map(|r| format!("  {}", r.id)));
    ui.say(&lines.join("\n"));
    let asked = tokio::select! {
        yes = ui.confirm("Mark these reviews as read and responses finished?") => yes?,
        () = interrupt => return Err(ReviewError::Interrupted.into()),
    };
    if asked {
        let seen = SeenReviews::new(reviews.iter().map(|r| r.id)).expect("not empty");
        let done = hub
            .set_review_responses_done(scope, &CompletionChange::Acknowledge(seen))
            .await
            .map_err(|err| write_failed(err, scope, None))?;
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
            let labels: Vec<String> = many
                .iter()
                .map(|(_, r)| {
                    let first = render::line(r.body.lines().next().unwrap_or(""));
                    format!(
                        "{} · {} · {}",
                        r.finding_id,
                        r.stance.label(),
                        console::truncate_str(&first, 40, "…")
                    )
                })
                .collect();
            let i = ui
                .select("Which response?", "", &labels, 0)
                .map_err(|err| match err {
                    PromptError::Cancelled => CliError::from(ReviewError::Interrupted),
                    err => CliError::Prompt(err),
                })?;
            Ok(many[i])
        }
    }
}

fn change_terminal(ui: &impl Ui, options: &ChangeOptions) -> bool {
    ui.is_terminal() && !options.json && !options.body.as_ref().is_some_and(BodySource::is_stdin)
}

pub async fn edit(
    hub: &impl HubApi,
    ui: &impl Ui,
    root: &Path,
    options: ChangeOptions,
) -> Result<Exit, CliError> {
    let revision = revision(options.revision.as_deref())?;
    let body = options.body.as_ref().map(BodySource::read).transpose()?;
    if !change_terminal(ui, &options) {
        missing(&[
            ("--version or --submission", options.target.is_exact()),
            ("--review REVIEW_ID", options.review.is_some()),
            ("--response RESPONSE_ID", options.response.is_some()),
            ("--if-revision REVISION", revision.is_some()),
            (
                "--status or --body/--body-file",
                options.status.is_some() || body.is_some(),
            ),
        ])?;
        let scope = exact_scope(&options.target).expect("checked");
        let patch = ResponsePatch::new(options.status, body).expect("checked");
        let review = ReviewId(options.review.expect("checked"));
        let response = ResponseId(options.response.expect("checked"));
        let edited = hub
            .edit_review_response(
                scope,
                review,
                response,
                revision.as_ref().expect("checked"),
                &patch,
            )
            .await
            .map_err(|err| write_failed(err, scope, Some(response)))?;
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
    let snapshot = load(hub, &target).await?;
    let scope = scope_for(&options.target, &snapshot);
    let (review, response) = choose_response(ui, &snapshot, options.review, options.response)?;
    ui.esc_cancels();
    let receipt = edit_one(
        hub,
        ui,
        scope,
        review,
        response,
        revision,
        options.status,
        body,
        true,
    )
    .await?;
    if let Some(receipt) = receipt {
        receipt.print(ui, false);
    }
    Ok(Exit::Ok)
}

/// Shows the response, asks what to keep, previews and sends. None when the edit was dropped.
#[allow(clippy::too_many_arguments)]
async fn edit_one(
    hub: &impl HubApi,
    ui: &impl Ui,
    scope: ReviewScope,
    review: ReviewId,
    response: &ReviewResponse,
    revision: Option<ResponseRevision>,
    status: Option<ResponseStance>,
    body: Option<ResponseBody>,
    standalone: bool,
) -> Result<Option<Receipt>, CliError> {
    let mut current = vec![format!(
        "{} | {} | Response {}",
        response.stance.label(),
        response.finding_id,
        response.id
    )];
    current.extend(
        render::block(&response.body)
            .lines()
            .map(|l| format!("  {l}")),
    );
    ui.say(&current.join("\n"));
    let cancelled = |err: PromptError| match err {
        PromptError::Cancelled => CliError::from(ReviewError::Interrupted),
        err => CliError::Prompt(err),
    };
    let status = match status {
        Some(status) => Some(status),
        None => {
            let mut labels = vec![format!("Keep: {}", response.stance.label())];
            labels.extend(ResponseStance::ALL.iter().map(|s| s.label().to_owned()));
            let i = ui
                .select("Which stance?", "", &labels, 0)
                .map_err(cancelled)?;
            (i > 0).then(|| ResponseStance::ALL[i - 1])
        }
    };
    let body = match body {
        Some(body) => Some(body),
        None => {
            let labels = vec!["Keep the reply".to_owned(), "Write a new reply".to_owned()];
            if ui.select("The reply?", "", &labels, 0).map_err(cancelled)? == 1 {
                write_body(ui).await?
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
    let mut lines = vec![format!("{stance} | {}", response.finding_id)];
    let text = patch
        .body()
        .map_or(response.body.as_str(), ResponseBody::as_str);
    lines.extend(render::block(text).lines().map(|l| format!("  {l}")));
    ui.say(&lines.join("\n"));
    if !ui.confirm("Save this edit?").await? {
        if standalone {
            return Err(ReviewError::Interrupted.into());
        }
        return Ok(None);
    }
    let Some(revision) = revision.or_else(|| response.revision.clone()) else {
        return Err(ReviewError::InputRequired("--if-revision REVISION".into()).into());
    };
    let edited = hub
        .edit_review_response(scope, review, response.id, &revision, &patch)
        .await
        .map_err(|err| write_failed(err, scope, Some(response.id)))?;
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
) -> Result<Exit, CliError> {
    let revision = revision(options.revision.as_deref())?;
    if !change_terminal(ui, &options) || yes {
        missing(&[
            ("--version or --submission", options.target.is_exact()),
            ("--review REVIEW_ID", options.review.is_some()),
            ("--response RESPONSE_ID", options.response.is_some()),
            ("--if-revision REVISION", revision.is_some()),
        ])?;
        let scope = exact_scope(&options.target).expect("checked");
        let review = ReviewId(options.review.expect("checked"));
        let response = ResponseId(options.response.expect("checked"));
        if !ui.confirm(DELETE_QUESTION).await? {
            return Err(ReviewError::Interrupted.into());
        }
        hub.delete_review_response(scope, review, response, revision.as_ref().expect("checked"))
            .await
            .map_err(|err| write_failed(err, scope, Some(response)))?;
        deleted(scope, review, response).print(ui, options.json);
        return Ok(Exit::Ok);
    }
    let target = options.target.resolve(root)?;
    let snapshot = load(hub, &target).await?;
    let scope = scope_for(&options.target, &snapshot);
    let (review, response) = choose_response(ui, &snapshot, options.review, options.response)?;
    let receipt = delete_one(hub, ui, scope, review, response, revision, true).await?;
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
    scope: ReviewScope,
    review: ReviewId,
    response: &ReviewResponse,
    revision: Option<ResponseRevision>,
    standalone: bool,
) -> Result<Receipt, CliError> {
    let mut lines = vec![format!(
        "{} | {} | Response {}",
        response.stance.label(),
        response.finding_id,
        response.id
    )];
    lines.extend(
        render::block(&response.body)
            .lines()
            .map(|l| format!("  {l}")),
    );
    ui.say(&lines.join("\n"));
    if !ui.confirm(DELETE_QUESTION).await? {
        return Err(ReviewError::Interrupted.into());
    }
    let Some(revision) = revision.or_else(|| response.revision.clone()) else {
        return Err(ReviewError::InputRequired("--if-revision REVISION".into()).into());
    };
    hub.delete_review_response(scope, review, response.id, &revision)
        .await
        .map_err(|err| write_failed(err, scope, Some(response.id)))?;
    let receipt = deleted(scope, review, response.id);
    if !standalone {
        for line in receipt.lines() {
            ui.say(&line);
        }
    }
    Ok(receipt)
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
) -> Result<Exit, CliError> {
    let terminal = ui.is_terminal() && !options.json;
    if !terminal || yes {
        missing(&[
            ("--version or --submission", options.target.is_exact()),
            (
                "--seen-review REVIEW_ID for each review the researcher read",
                options.undo || !options.seen.is_empty(),
            ),
        ])?;
    }
    let (scope, change, question) = if options.undo {
        let scope = match exact_scope(&options.target) {
            Some(scope) => scope,
            None => {
                let target = options.target.resolve(root)?;
                load(hub, &target).await?.target.scope()
            }
        };
        (
            scope,
            CompletionChange::Clear,
            "Clear the responses-finished acknowledgment?",
        )
    } else if !options.seen.is_empty() {
        let scope = exact_scope(&options.target);
        let scope = match scope {
            Some(scope) => scope,
            None => {
                let target = options.target.resolve(root)?;
                load(hub, &target).await?.target.scope()
            }
        };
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
    } else {
        // At a terminal: read every review, unfiltered, and name each one before asking.
        let target = options.target.resolve(root)?;
        let snapshot = load(hub, &target).await?;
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
    if !ui.confirm(question).await? {
        return Err(ReviewError::Interrupted.into());
    }
    let marked = hub
        .set_review_responses_done(scope, &change)
        .await
        .map_err(|err| write_failed(err, scope, None))?;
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

async fn run_batch(
    hub: &impl HubApi,
    ui: &impl Ui,
    flags: &TargetFlags,
    path: &Path,
    json: bool,
    interrupt: impl Future<Output = ()>,
) -> Result<Exit, CliError> {
    let Some(scope) = exact_scope(flags) else {
        return Err(ReviewError::ExactTargetRequired.into());
    };
    let raw = read_limited(path, BATCH_MAX_BYTES, "--batch")?;
    let entries = parse_batch(&raw)?;
    // Advisory: Hub checks each one again as it writes.
    let selector = match scope {
        ReviewScope::Version(v) => ReviewSelector::Version(v),
        ReviewScope::Submission(s) => ReviewSelector::Submission(s),
    };
    let snapshot = hub
        .reviews(&selector, ReviewReadView::Full, None)
        .await
        .map_err(CliError::from)?;
    for (review, new) in &entries {
        if find_finding(&snapshot, *review, &new.finding).is_none() {
            return Err(selection_error(&snapshot, *review, &new.finding).into());
        }
    }
    tokio::pin!(interrupt);
    let mut results: Vec<(ItemStatus, Option<ReviewResponse>, Option<Value>)> =
        vec![(ItemStatus::NotAttempted, None, None); entries.len()];
    for (i, (review, new)) in entries.iter().enumerate() {
        let sent = tokio::select! {
            sent = hub.post_review_response(scope, *review, new) => Some(sent),
            () = &mut interrupt => None,
        };
        results[i] = match sent {
            None => {
                let err = ReviewError::Uncertain {
                    err: HubError::Network("stopped on Ctrl-C while sending".into()),
                    scope,
                    response: Some(new.id),
                };
                (
                    ItemStatus::Uncertain,
                    None,
                    Some(CliError::from(err).json()["error"].clone()),
                )
            }
            Some(Ok(posted)) => {
                let status = if posted.created {
                    ItemStatus::Posted
                } else {
                    ItemStatus::Replayed
                };
                (status, Some(posted.response), None)
            }
            Some(Err(err)) => {
                let err = write_failed(err, scope, Some(new.id));
                let status = if matches!(err, CliError::Review(ReviewError::Uncertain { .. })) {
                    ItemStatus::Uncertain
                } else {
                    ItemStatus::Failed
                };
                (status, None, Some(err.json()["error"].clone()))
            }
        };
        if !matches!(results[i].0, ItemStatus::Posted | ItemStatus::Replayed) {
            break;
        }
    }
    let failed = results.iter().position(|r| r.0 == ItemStatus::Failed);
    let sent = results
        .iter()
        .filter(|r| matches!(r.0, ItemStatus::Posted | ItemStatus::Replayed))
        .count();
    let (status, exit, hint) = match (failed, sent == entries.len()) {
        (_, true) => ("complete", Exit::Ok, done_hint()),
        (Some(i), _) => (
            "failed",
            Exit::Error,
            Hint {
                step: Some(format!(
                    "Item {i} failed as its error says; fix it, then run the same command again \
                     with the same file: the items before it replay."
                )),
                retry: false,
                who: Who::Agent,
            },
        ),
        _ => (
            "incomplete",
            Exit::Incomplete,
            Hint {
                step: Some(
                    "Run the same command again with the same file: items Hub already has \
                     replay, and the rest are sent."
                        .into(),
                ),
                retry: true,
                who: Who::Agent,
            },
        ),
    };
    let posted = results.iter().filter(|r| r.0 == ItemStatus::Posted).count();
    let replayed = results
        .iter()
        .filter(|r| r.0 == ItemStatus::Replayed)
        .count();
    ui.say(&format!(
        "Posted {posted} and replayed {replayed} of {} responses.",
        entries.len()
    ));
    if let Some((i, (_, new))) = entries
        .iter()
        .enumerate()
        .find(|(i, _)| matches!(results[*i].0, ItemStatus::Failed | ItemStatus::Uncertain))
    {
        let code = results[i]
            .2
            .as_ref()
            .and_then(|e| e["code"].as_str())
            .unwrap_or("");
        ui.say(&format!(
            "Item {i} ({}) is {} ({code}).",
            new.id,
            results[i].0.key()
        ));
    }
    if let Some(step) = &hint.step {
        ui.say(step);
    }
    if json {
        let items: Vec<Value> = entries
            .iter()
            .zip(&results)
            .enumerate()
            .map(|(i, ((review, new), (status, response, error)))| {
                json!({
                    "index": i,
                    "review_id": review.to_string(),
                    "finding_id": new.finding.as_str(),
                    "response_id": new.id.to_string(),
                    "status": status.key(),
                    "response": response.as_ref().map_or(Value::Null, report::response),
                    "error": error,
                })
            })
            .collect();
        let mut out = serde_json::Map::new();
        out.insert("status".into(), json!(status));
        out.insert("target".into(), scope_json(scope));
        out.insert("results".into(), json!(items));
        hint.add_to(&mut out);
        outln!("{}", Value::Object(out));
    }
    Ok(exit)
}
