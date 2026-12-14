use std::path::Path;

use uuid::Uuid;

use super::error::{NO_REVISION, ResponseIdSource};
use super::filter::{FilterFlags, FindingFilter, KIND_ORDER, ResponseState, by_severity};
use super::render::{self, Page};
use super::respond::{
    ChangeOptions, CtrlC, DELETE_QUESTION, DONE_QUESTION, Receipt, RespondOptions, THREADS_ON_WEB,
    delete_response, edit_response, load, post, read_scope, receipt_for_post, scope_for, set_done,
    shown_on_web,
};
use super::{ReviewError, Target};
use crate::cli::CliError;
use crate::exit::Exit;
use crate::hub::{
    CompletionChange, Finding, FindingKind, HubApi, NewResponse, ResponseBody, ResponseId,
    ResponsePatch, ResponseRevision, ResponseStance, Review, ReviewId, ReviewResponse, ReviewScope,
    ReviewSnapshot, SeenReviews,
};
use crate::ui::{PromptError, Ui};

const POSTED_VISIBLE: &str =
    "This reply may be visible with the review once the version is published.";
const POSTED_PRIVATE: &str = "This reply stays with the author team.";

const PLAIN: Page = Page {
    colors: false,
    width: 80,
};

pub(super) fn preview(ui: &impl Ui, new: &NewResponse, kind: FindingKind) {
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

fn show_finding(ui: &impl Ui, finding: &Finding, state: ResponseState) {
    let view = super::filter::FindingView { finding, state };
    ui.say(&render::one_finding(&PLAIN, &view).join("\n"));
}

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
        let kind_asked = |f: &Finding| filters.kinds.iter().any(|k| k.kind() == f.kind);
        findings.retain(|f| f.finding.answerable || named(f.finding) || kind_asked(f.finding));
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

pub(super) async fn run(
    hub: &impl HubApi,
    ui: &impl Ui,
    target: &Target,
    options: &RespondOptions,
    ctrl_c: &mut CtrlC<'_>,
) -> Result<Exit, CliError> {
    let snapshot = ctrl_c.before(load(hub, target)).await?;
    FindingFilter::new(&options.filters).check(snapshot.reviews().unwrap_or_default())?;
    let scope = scope_for(&options.target, &snapshot);
    let state = super::lifecycle::ReviewState::of(&snapshot);
    ui.say(&render::header(&PLAIN, &snapshot, state.message()).join("\n"));
    let visits = to_visit(&snapshot, &options.filters);
    ui.esc_cancels();
    let mut posted = 0;
    let mut stopped = false;
    if visits.is_empty() {
        ui.say(if FindingFilter::new(&options.filters).is_empty() {
            "No finding here needs a response from you."
        } else {
            "No finding matched those filters."
        });
    }
    for (i, (review, finding, state)) in visits.iter().enumerate() {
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
        offer_done(hub, ui, scope, &snapshot.review_ids(), ctrl_c).await?;
    }
    Ok(Exit::Ok)
}

enum Answered {
    Posted,
    Skipped,
    Stop,
}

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
        .filter(|r| r.viewer_can_edit && r.revision.is_some())
        .collect();
    if own.len()
        < finding
            .responses
            .iter()
            .filter(|r| r.viewer_can_edit)
            .count()
    {
        ui.say("Hub sent no revision for your response here, so the walk can't edit or delete it.");
    }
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
        let posted = post(
            hub,
            ctrl_c,
            scope,
            review.id,
            &new,
            ResponseIdSource::Generated,
        )
        .await?;
        receipt_for_post(scope, review.id, posted).print(ui, false);
        return Ok(Answered::Posted);
    }
}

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

/// Offers the done mark only for the reviews the walk showed: one that arrived since is never
/// acknowledged unread.
async fn offer_done(
    hub: &impl HubApi,
    ui: &impl Ui,
    scope: ReviewScope,
    shown: &[ReviewId],
    ctrl_c: &mut CtrlC<'_>,
) -> Result<(), CliError> {
    let snapshot = match ctrl_c.before(read_scope(hub, scope)).await {
        Ok(snapshot) => snapshot,
        Err(err @ CliError::Review(ReviewError::Interrupted)) => return Err(err),
        Err(err) => {
            ui.say(&format!(
                "The done mark couldn't be offered: {err} Run valency reviews done when you're \
                 ready."
            ));
            return Ok(());
        }
    };
    if snapshot.target.scope() != scope {
        ui.say(
            "The upload became a version while you answered, so its reviews weren't marked \
             done. Run valency reviews done for the version when you're ready.",
        );
        return Ok(());
    }
    if snapshot.review_ids().iter().any(|id| !shown.contains(id)) {
        ui.say(
            "A newer review arrived while you were answering. Run valency reviews show to read \
             it before marking responses done.",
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
    set_done(hub, ctrl_c, scope, &change)
        .await?
        .print(ui, false);
    Ok(())
}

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

struct Change<'a> {
    scope: ReviewScope,
    review: ReviewId,
    response: &'a ReviewResponse,
}

fn change_one<'s>(
    ui: &impl Ui,
    options: &ChangeOptions,
    snapshot: &'s ReviewSnapshot,
) -> Result<Change<'s>, CliError> {
    let scope = scope_for(&options.target, snapshot);
    ui.esc_cancels();
    let (review, response) = choose_response(ui, snapshot, options.review, options.response)?;
    Ok(Change {
        scope,
        review,
        response,
    })
}

pub(super) async fn edit(
    hub: &impl HubApi,
    ui: &impl Ui,
    root: &Path,
    options: &ChangeOptions,
    revision: Option<ResponseRevision>,
    body: Option<ResponseBody>,
    ctrl_c: &mut CtrlC<'_>,
) -> Result<Exit, CliError> {
    let target = options.target.resolve(root)?;
    let snapshot = ctrl_c.before(load(hub, &target)).await?;
    let change = change_one(ui, options, &snapshot)?;
    let receipt = edit_one(
        hub,
        ui,
        change,
        revision,
        options.status,
        body,
        true,
        ctrl_c,
    )
    .await?;
    if let Some(receipt) = receipt {
        receipt.print(ui, false);
    }
    Ok(Exit::Ok)
}

pub(super) async fn delete(
    hub: &impl HubApi,
    ui: &impl Ui,
    root: &Path,
    options: &ChangeOptions,
    revision: Option<ResponseRevision>,
    ctrl_c: &mut CtrlC<'_>,
) -> Result<Exit, CliError> {
    let target = options.target.resolve(root)?;
    let snapshot = ctrl_c.before(load(hub, &target)).await?;
    let change = change_one(ui, options, &snapshot)?;
    let Some(receipt) = delete_one(hub, ui, change, revision, true, ctrl_c).await? else {
        return Err(ReviewError::Interrupted.into());
    };
    receipt.print(ui, false);
    Ok(Exit::Ok)
}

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

fn known_revision(
    given: Option<ResponseRevision>,
    response: &ReviewResponse,
) -> Result<ResponseRevision, CliError> {
    given.or_else(|| response.revision.clone()).ok_or_else(|| {
        ReviewError::InputRequired {
            missing: "--if-revision REVISION".into(),
            why: NO_REVISION,
        }
        .into()
    })
}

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
    let revision = known_revision(revision, response)?;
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
        let receipt = Receipt::unchanged(scope, review, response);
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
    let receipt = edit_response(hub, ctrl_c, scope, review, response.id, &revision, &patch).await?;
    if !standalone {
        receipt.print(ui, false);
    }
    Ok(Some(receipt))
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
    let revision = known_revision(revision, response)?;
    show_response(ui, response);
    if !ctrl_c.before(ui.confirm(DELETE_QUESTION)).await? {
        if standalone {
            return Err(ReviewError::Interrupted.into());
        }
        return Ok(None);
    }
    let receipt = delete_response(hub, ctrl_c, scope, review, response.id, &revision).await?;
    if !standalone {
        receipt.print(ui, false);
    }
    Ok(Some(receipt))
}
