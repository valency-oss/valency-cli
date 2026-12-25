use std::cell::{Cell, RefCell};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;
use uuid::Uuid;

use crate::answers::{Answers, HubPointer, ReviewChoice, StalePdf};
use crate::archive::{Packed, Sha256};
use crate::cli::CliError;
use crate::commands::init::AnswersError;
use crate::exit::Exit;
use crate::hub::error::{ApiError, MatchRelationship, NoticeStatus, Question};
use crate::hub::{
    AuthorNote, Disposition, DocumentState, Failure, HubApi, HubError, QuestionAnswer,
    QuestionReply, ReviewReceipt, SubmissionId, SubmissionState, SubmissionStatus, Work, WorkId,
};
use crate::next::{self, Next};
use crate::output::outln;
use crate::paper::{self, By, Choice, Chosen};
use crate::ui::{PromptError, Ui};
use crate::valency_toml;

pub mod dry_run;
pub mod paper_choice;
pub mod status;

use dry_run::decimal_size;

pub const NO_REVIEW_CHOICE: &str = "No review or DOI choice is saved in valency.toml, so this run \
                                    leaves the upload's choices on Hub as they are. To choose for \
                                    one run, pass --review-choice; for every upload from this \
                                    folder, run valency init or add review_choice to valency.toml.";
const PARSING: &str = "Hub is parsing your paper (usually 30 to 90 seconds)…";
const CHECKING_UPLOAD: &str = "Checking whether Hub got the upload an earlier run started…";
const FIRST_POLL: Duration = Duration::from_secs(2);
const LAST_POLL: Duration = Duration::from_secs(5);
const UPLOAD_GRACE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
pub enum Remote {
    Nothing,
    Submission(SubmissionStatus),
    Work(Work),
    Gone(Gone),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gone {
    Submission(SubmissionId),
    Work(WorkId),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Create { target: Option<WorkId> },
    Discard(SubmissionId),
    Wait(SubmissionId),
    Finish(SubmissionId),
    ConfirmThenFinish(SubmissionId),
    ConfirmNewVersion { target: WorkId, title: String },
    ConfirmNewPaper { title: String },
    Done(Outcome),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Finalized {
        submission: SubmissionId,
        work: Option<WorkId>,
        review_url: String,
        document: Option<DocumentState>,
        by: FinalizedBy,
        review: ReviewSent,
    },
    Unchanged {
        work: WorkId,
        title: String,
        /// This run linked the folder to the paper: Hub said it already had these files as one
        /// of the researcher's papers, and they are its current version.
        linked: bool,
    },
    Failed {
        failure: Option<Failure>,
        review_url: String,
        during_review: bool,
    },
    Gone(Gone),
    UnknownState {
        review_url: String,
    },
    Stopped {
        review_url: Option<String>,
        why: Stop,
    },
    Declined {
        review_url: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinalizedBy {
    ThisRun,
    Earlier,
    Wizard,
    /// The answers were saved, then the wizard finalized before this run did.
    WizardAfterSave,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReviewSent {
    #[default]
    NotSent,
    Saved {
        receipt: ReviewReceipt,
        source: ChoiceSource,
    },
    FinalizedElsewhere,
    /// Hub's weekly limit refused the review, and the researcher chose to finalize without it.
    LimitReached {
        next_review_at: Option<jiff::Timestamp>,
    },
}

/// Where this run's review choice came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceSource {
    Flag,
    ValencyToml,
    Prompt,
}

impl ChoiceSource {
    pub fn key(self) -> &'static str {
        match self {
            ChoiceSource::Flag => "flag",
            ChoiceSource::ValencyToml => "valency_toml",
            ChoiceSource::Prompt => "prompt",
        }
    }
}

/// The review choice a run sends: `--review-choice` over `valency.toml`'s.
pub(crate) fn review_choice_of(
    flag: Option<ReviewChoice>,
    answers: &Answers,
) -> Option<(ReviewChoice, ChoiceSource)> {
    flag.map(|c| (c, ChoiceSource::Flag)).or_else(|| {
        answers
            .review_choice
            .map(|c| (c, ChoiceSource::ValencyToml))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Interrupted,
    WaitExpired,
    RateLimited,
    ReviewChoiceUnconfirmed,
}

pub fn next_step(remote: &Remote, archive_sha: &Sha256, ours: bool) -> Step {
    use SubmissionState::*;
    match remote {
        Remote::Nothing => Step::Create { target: None },
        Remote::Submission(s) => match s.state {
            AwaitingUpload if ours => Step::Wait(s.id),
            AwaitingUpload => Step::Discard(s.id),
            Uploaded | Processing => Step::Wait(s.id),
            ReadyToFinalize if ours => Step::Finish(s.id),
            ReadyToFinalize => Step::ConfirmThenFinish(s.id),
            Finalized => Step::Done(Outcome::Finalized {
                submission: s.id,
                work: s.work,
                review_url: s.review_url.clone(),
                document: s.document,
                by: FinalizedBy::Earlier,
                review: ReviewSent::NotSent,
            }),
            Failed => Step::Done(Outcome::Failed {
                failure: s.failure.clone(),
                review_url: s.review_url.clone(),
                during_review: false,
            }),
            Unknown => Step::Done(Outcome::UnknownState {
                review_url: s.review_url.clone(),
            }),
        },
        Remote::Work(w) if w.removed => Step::ConfirmNewPaper {
            title: w.title.clone(),
        },
        Remote::Work(w) if w.raw_sha256.as_ref() == Some(archive_sha) => {
            Step::Done(Outcome::Unchanged {
                work: w.id,
                title: w.title.clone(),
                linked: false,
            })
        }
        Remote::Work(w) => Step::ConfirmNewVersion {
            target: w.id,
            title: w.title.clone(),
        },
        Remote::Gone(gone) => Step::Done(Outcome::Gone(*gone)),
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Pointer {
    submission: Option<SubmissionId>,
    work: Option<WorkId>,
}

impl Pointer {
    fn from_toml(hub: Option<&HubPointer>) -> Pointer {
        hub.map_or_else(Pointer::default, |hub| Pointer {
            submission: hub.submission.map(SubmissionId),
            work: hub.work.map(WorkId),
        })
    }

    fn to_toml(self) -> HubPointer {
        HubPointer {
            submission: self.submission.map(|s| s.0),
            work: self.work.map(|w| w.0),
        }
    }

    /// `--work`: a folder with no `[hub]` table, such as a fresh CI checkout, goes on as if
    /// `[hub]` named that paper. It writes nothing; the run writes `[hub]` once it acts.
    fn with_work(self, work: Option<WorkId>) -> Result<Pointer, CliError> {
        match work {
            None => Ok(self),
            Some(id) if self.work == Some(id) => Ok(self),
            Some(id) if self == Pointer::default() => Ok(Pointer {
                submission: None,
                work: Some(id),
            }),
            Some(id) => Err(CliError::WorkMismatch {
                flag: id.0,
                hub: self.to_toml(),
            }),
        }
    }
}

/// `--answer-duplicate` and its companions: the researcher's answer to Hub's possible-duplicate
/// question, given before Hub asks it. It names the work it is about, so it answers only the
/// question it was given for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateAnswer {
    pub answer: QuestionAnswer,
    pub work: WorkId,
    pub note: Option<String>,
    pub author_position: Option<i64>,
}

const NOTE_MAX_CHARS: usize = 2000;

impl DuplicateAnswer {
    /// The rules that hold whatever Hub asks, checked before anything is sent.
    fn check(&self) -> Result<(), CliError> {
        let invalid = |why: &str| {
            Err(CliError::DuplicateAnswer {
                why: why.to_owned(),
                asked: None,
            })
        };
        let note = self.note.as_deref().map(str::trim).unwrap_or_default();
        if !note.is_empty() && self.answer == QuestionAnswer::NewVersion {
            return invalid("--duplicate-note goes with different-work or request-work.");
        }
        if note.chars().count() > NOTE_MAX_CHARS {
            return invalid(&format!(
                "--duplicate-note is over {NOTE_MAX_CHARS} characters."
            ));
        }
        match self.author_position {
            Some(_) if self.answer != QuestionAnswer::RequestWork => {
                invalid("--duplicate-author goes with request-work only.")
            }
            Some(position) if position < 1 => {
                invalid("--duplicate-author is a byline position: 1 is the first author.")
            }
            _ => Ok(()),
        }
    }
}

/// What the researcher asked of this run, beyond the folder: each is an optional flag.
#[derive(Debug, Default)]
pub struct SubmitOptions {
    /// `--work`: send this folder as a new version of that paper.
    pub work: Option<WorkId>,
    /// `--answer-duplicate` and its companions: the answer to Hub's duplicate question.
    pub duplicate: Option<DuplicateAnswer>,
    /// `--pdf` or `--tex`: which file is the paper, over valency.toml's choice.
    pub paper: Option<Choice>,
    pub version_note: Option<String>,
    /// `--review-choice`: the review choice for this run, over valency.toml's.
    pub review_choice: Option<ReviewChoice>,
    pub stale_pdf: Option<StalePdf>,
    pub config_stale_pdf: Option<StalePdf>,
    /// The researcher may be asked: no `--yes`, no `--json`, and stdout is a terminal. The
    /// `Ui` says whether stdin and stderr are.
    pub ask: bool,
}

pub(crate) const VERSION_NOTE_FLAG: &str = "--version-note";

pub(crate) fn with_version_note(
    mut answers: Answers,
    note: Option<&str>,
) -> Result<Answers, CliError> {
    let Some(note) = note.map(str::trim) else {
        return Ok(answers);
    };
    let chars = note.chars().count();
    let problem = if note.is_empty() {
        "--version-note is empty. Leave it off to send valency.toml's version_notes.".to_owned()
    } else if chars > NOTE_MAX_CHARS {
        format!("--version-note is {chars} characters; Hub keeps at most {NOTE_MAX_CHARS}.")
    } else {
        answers.version_notes = Some(note.to_owned());
        return Ok(answers);
    };
    Err(CliError::Answers(AnswersError::new(
        VERSION_NOTE_FLAG.to_owned(),
        problem,
        false,
    )))
}

fn pack(root: &Path, decided: Option<Chosen>) -> Result<(Packed, Option<Chosen>, bool), CliError> {
    let (packed, chosen) = paper::pack_chosen(root, decided)?;
    let tex_is_hubs_pick = match chosen.as_ref().map(|c| &c.choice) {
        Some(Choice::Tex(tex)) => {
            let listing = crate::archive::list(root, crate::archive::Limits::HUB)?;
            paper::Survey::of(root, &listing)?.reading() == paper::Reading::Latex(tex.clone())
        }
        _ => false,
    };
    Ok((packed, chosen, tex_is_hubs_pick))
}

pub async fn submit(
    hub: &impl HubApi,
    root: &Path,
    ui: &impl Ui,
    interrupt: impl Future<Output = ()>,
    wait_deadline: Option<Instant>,
    options: SubmitOptions,
) -> Result<Outcome, CliError> {
    let SubmitOptions {
        work,
        duplicate,
        paper,
        version_note,
        review_choice,
        stale_pdf,
        config_stale_pdf,
        ask,
    } = options;
    if let Some(duplicate) = &duplicate {
        duplicate.check()?;
    }
    let toml = root.join("valency.toml");
    let answers = with_version_note(valency_toml::read(&toml)?, version_note.as_deref())?;
    let pointer = Pointer::from_toml(answers.hub.as_ref()).with_work(work)?;
    tokio::pin!(interrupt);
    let stale = paper::stale_setting(stale_pdf, answers.stale_pdf, config_stale_pdf);
    let mut assessment = paper_choice::assess(root, paper, &answers)?;
    // An upload Hub already has is finished with the files it holds, so the choice can't apply.
    if !matches!(assessment, paper_choice::Assessment::Settled(_)) && pointer.submission.is_some() {
        ui.activity("Checking submission status...");
        let remote = tokio::select! {
            remote = read(hub, pointer, work) => remote,
            () = &mut interrupt => {
                return Ok(Outcome::Stopped { review_url: None, why: Stop::Interrupted });
            }
        };
        ui.done_waiting();
        let remote = match remote {
            Err(CliError::Hub(HubError::RateLimited { .. })) => {
                return Ok(Outcome::Stopped {
                    review_url: None,
                    why: Stop::RateLimited,
                });
            }
            remote => remote?,
        };
        if matches!(remote, Remote::Submission(s) if s.state != SubmissionState::AwaitingUpload) {
            assessment = paper_choice::Assessment::Settled(assessment.unchecked());
        }
    }
    let decided =
        match paper_choice::decide(root, &toml, ui, ask && ui.is_terminal(), assessment, stale) {
            Err(CliError::Prompt(PromptError::Cancelled)) => {
                return Ok(Outcome::Stopped {
                    review_url: None,
                    why: Stop::Interrupted,
                });
            }
            decided => decided?,
        };
    let folder = root.to_owned();
    ui.activity("Packing your paper...");
    let (packed, chosen, tex_is_hubs_pick) = tokio::select! {
        packed = tokio::task::spawn_blocking(move || pack(&folder, decided)) => {
            packed.unwrap_or_else(|panic| std::panic::resume_unwind(panic.into_panic()))?
        }
        () = &mut interrupt => {
            return Ok(Outcome::Stopped { review_url: None, why: Stop::Interrupted });
        }
    };
    let run = Run {
        hub,
        ui,
        toml,
        answers: &answers,
        packed: &packed,
        paper: chosen,
        tex_is_hubs_pick,
        pointer: RefCell::new(pointer),
        review_url: RefCell::new(None),
        wait_deadline,
        explicit_work: work,
        duplicate,
        choice: Cell::new(review_choice_of(review_choice, &answers)),
        ask,
    };
    ui.activity("Checking submission status...");
    let result = tokio::select! {
        outcome = run.drive() => outcome,
        () = &mut interrupt => Ok(run.stopped(Stop::Interrupted)),
    };
    ui.done_waiting();
    match result {
        Err(CliError::Hub(HubError::RateLimited { .. })) => Ok(run.stopped(Stop::RateLimited)),
        result => result,
    }
}

struct Run<'a, H, U> {
    hub: &'a H,
    ui: &'a U,
    toml: PathBuf,
    answers: &'a Answers,
    packed: &'a Packed,
    /// The file chosen as the paper, checked, as the archive names it.
    paper: Option<Chosen>,
    /// The chosen main file is the one Hub would read with none named, judged as it was packed.
    tex_is_hubs_pick: bool,
    pointer: RefCell<Pointer>,
    review_url: RefCell<Option<String>>,
    wait_deadline: Option<Instant>,
    /// `--work`: the researcher named this paper, so Hub's answers about it stand as they are.
    explicit_work: Option<WorkId>,
    duplicate: Option<DuplicateAnswer>,
    choice: Cell<Option<(ReviewChoice, ChoiceSource)>>,
    /// See `SubmitOptions::ask`.
    ask: bool,
}

#[derive(Default)]
struct Turns {
    ours: bool,
    conflict_retried: bool,
    duplicates: u8,
    finish_conflicted: bool,
    saved: bool,
    finalized_here: bool,
    /// Finalize's own answer, read in place of the next GET.
    finalized: Option<SubmissionStatus>,
    polls: u32,
    uploaded_at: Option<Instant>,
    stale_seen_at: Option<Instant>,
    confirmed_version: Option<WorkId>,
    continuing_shown: bool,
    /// Hub's question was answered in this run: a second refusal goes to the researcher.
    answered: bool,
    /// Hub's `own_work` refusal, kept while the folder it linked is read again: unless the files
    /// are that paper's current version, it is the answer, and a new version would only repeat it.
    own_work: Option<Box<ApiError>>,
    review: ReviewSent,
    no_choice_said: bool,
}

enum AfterChoice {
    Finalize,
    Read,
    Stop(Outcome),
}

impl<H: HubApi, U: Ui> Run<'_, H, U> {
    async fn drive(&self) -> Result<Outcome, CliError> {
        let mut turns = Turns::default();
        loop {
            let remote = match turns.finalized.take() {
                Some(status) => Remote::Submission(status),
                None => match self.wait_deadline(&turns) {
                    Some(at) => match tokio::time::timeout_at(at, self.read()).await {
                        Ok(remote) => remote?,
                        Err(_) => return Ok(self.stopped(Stop::WaitExpired)),
                    },
                    None => self.read().await?,
                },
            };
            let step = next_step(&remote, &self.packed.sha256, turns.ours);
            if !matches!(step, Step::Wait(_) | Step::Discard(_)) {
                self.ui.done_waiting();
            }
            if !matches!(step, Step::Discard(_)) {
                turns.stale_seen_at = None;
            }
            if matches!(&remote, Remote::Submission(s) if s.state != SubmissionState::AwaitingUpload)
            {
                turns.uploaded_at = None;
            }
            if let Remote::Submission(s) = &remote
                && !turns.ours
                && !turns.continuing_shown
                && matches!(
                    s.state,
                    SubmissionState::Uploaded
                        | SubmissionState::Processing
                        | SubmissionState::ReadyToFinalize
                )
            {
                turns.continuing_shown = true;
                self.ui.say(&format!(
                    "Continuing submission {} — {}",
                    short(s.id.0),
                    s.review_url
                ));
                self.say_choice_not_applied(s.id);
            }
            match step {
                Step::Done(outcome) => return self.settle(outcome, &turns),
                Step::Create { target } => {
                    if let Some(stop) = self.create(target, &mut turns).await? {
                        return Ok(stop);
                    }
                }
                Step::Discard(id) => {
                    let give_up_at =
                        *turns.stale_seen_at.get_or_insert_with(Instant::now) + UPLOAD_GRACE;
                    if Instant::now() >= give_up_at {
                        self.discard(id, &mut turns).await?;
                    } else {
                        self.ui.waiting(CHECKING_UPLOAD);
                        tokio::time::sleep_until(self.next_poll(&mut turns).min(give_up_at)).await;
                    }
                }
                Step::Wait(_) => {
                    if let Some(stopped) = self.pause(&mut turns, PARSING).await {
                        return Ok(stopped);
                    }
                }
                Step::Finish(id) => {
                    if let Some(stop) = self.finish(id, &mut turns).await? {
                        return Ok(stop);
                    }
                }
                Step::ConfirmThenFinish(id) => {
                    let question = format!(
                        "Submission {} is waiting in review on Hub. Finish it with the answers \
                         in valency.toml? Edits made in the Hub wizard will be replaced.",
                        short(id.0)
                    );
                    if !self.ui.confirm(&question).await? {
                        return Ok(self.declined());
                    }
                    turns.ours = true;
                    if let Some(stop) = self.finish(id, &mut turns).await? {
                        return Ok(stop);
                    }
                }
                Step::ConfirmNewVersion { .. } if turns.own_work.is_some() => {
                    let refused = turns.own_work.take().expect("checked");
                    return Err(CliError::Hub(HubError::Api(refused)));
                }
                Step::ConfirmNewVersion { target, .. }
                    if turns.confirmed_version == Some(target) =>
                {
                    if let Some(stop) = self.create(Some(target), &mut turns).await? {
                        return Ok(stop);
                    }
                }
                Step::ConfirmNewVersion { target, title } => {
                    let question = format!(
                        "This folder changed since \"{title}\" was last submitted. \
                         Submit it as a new version of \"{title}\"?"
                    );
                    if !self.ui.confirm(&question).await? {
                        return Ok(self.declined());
                    }
                    turns.confirmed_version = Some(target);
                    if let Some(stop) = self.create(Some(target), &mut turns).await? {
                        return Ok(stop);
                    }
                }
                Step::ConfirmNewPaper { title } if self.explicit_work.is_some() => {
                    let work = self.pointer.borrow().work.expect("a removed work was read");
                    return Err(CliError::WorkRemoved {
                        work: work.0,
                        title,
                    });
                }
                Step::ConfirmNewPaper { title } => {
                    let question = format!(
                        "\"{title}\" was removed from Hub. Submit this folder again as a new paper?"
                    );
                    if !self.ui.confirm(&question).await? {
                        return Ok(self.declined());
                    }
                    self.set_pointer(Pointer::default())?;
                    if let Some(stop) = self.create(None, &mut turns).await? {
                        return Ok(stop);
                    }
                }
            }
        }
    }

    async fn read(&self) -> Result<Remote, CliError> {
        let pointer = *self.pointer.borrow();
        let remote = read(self.hub, pointer, self.explicit_work).await?;
        if let Remote::Submission(status) = &remote {
            *self.review_url.borrow_mut() = Some(status.review_url.clone());
        }
        Ok(remote)
    }

    async fn create(
        &self,
        target: Option<WorkId>,
        turns: &mut Turns,
    ) -> Result<Option<Outcome>, CliError> {
        self.ui.activity("Checking your answers...");
        self.hub.check(self.answers, target).await?;
        if !self.ask_review_choice()? {
            return Ok(Some(self.stopped(Stop::Interrupted)));
        }
        self.ui.activity("Creating your submission...");
        let mut declared = self.paper.as_ref().map(|c| &c.choice);
        let created = loop {
            match self
                .hub
                .create_submission(self.packed, target, declared)
                .await
            {
                Ok(created) => break created,
                Err(HubError::Api(err)) if err.code == "duplicate_file" => {
                    turns.duplicates += 1;
                    return self.adopt_duplicate(err, target, turns).map(|()| None);
                }
                Err(HubError::Api(err)) if predates_paper_choice(&err) => match declared {
                    // An archive of one PDF at its top level reads as that PDF on any Hub.
                    Some(Choice::Pdf(_)) => declared = None,
                    Some(Choice::Tex(_)) if self.tex_is_hubs_pick => declared = None,
                    Some(Choice::Tex(tex)) => {
                        return Err(CliError::MainFileUnsupported { tex: tex.clone() });
                    }
                    None => return Err(HubError::Api(err).into()),
                },
                Err(err) => return Err(err.into()),
            }
        };
        self.set_pointer(Pointer {
            submission: Some(created.id),
            work: target,
        })?;
        let status = self.hub.submission(created.id).await?;
        *self.review_url.borrow_mut() = Some(status.review_url.clone());
        self.ui.say(&format!(
            "Created submission {} — {}",
            short(created.id.0),
            status.review_url
        ));
        self.ui.say(&format!(
            "Uploading {}",
            decimal_size(self.packed.bytes.len() as u64)
        ));
        self.ui.activity("Uploading your paper...");
        self.hub
            .upload(&created.upload, self.packed)
            .await
            .map_err(|err| CliError::Upload {
                err,
                review_url: status.review_url,
            })?;
        turns.ours = true;
        turns.uploaded_at = Some(Instant::now());
        Ok(None)
    }

    /// With no choice from `--review-choice` or valency.toml, asks the researcher once, before
    /// this run sends an upload or finishes one, and saves the answer in valency.toml for the
    /// runs after. False when they stopped at the prompt.
    fn ask_review_choice(&self) -> Result<bool, CliError> {
        if self.choice.get().is_some() || !self.ask || !self.ui.is_terminal() {
            return Ok(true);
        }
        self.ui.esc_cancels();
        let choice = match crate::prompts::review_choice(self.ui, None) {
            Ok(choice) => choice,
            Err(PromptError::Cancelled) => return Ok(false),
            Err(err) => return Err(CliError::Prompt(err)),
        };
        valency_toml::set_review_choice(&self.toml, choice).map_err(|source| {
            CliError::TomlWrite {
                path: self.toml.clone(),
                source,
            }
        })?;
        self.choice.set(Some((choice, ChoiceSource::Prompt)));
        Ok(true)
    }

    /// A targeted create adopts only a submission still waiting for its upload, which the
    /// next turns discard: the match doesn't say which work a later one is a version of.
    fn adopt_duplicate(
        &self,
        err: Box<ApiError>,
        target: Option<WorkId>,
        turns: &mut Turns,
    ) -> Result<(), CliError> {
        let seen = turns.duplicates;
        let refused = |err| Err(CliError::Hub(HubError::Api(err)));
        let Some(found) = err.duplicate.clone() else {
            return refused(err);
        };
        let current = *self.pointer.borrow();
        match (found.relationship, found.submission, found.work) {
            (MatchRelationship::OwnSubmission, Some((id, state)), _)
                if seen == 1 && (target.is_none() || state == SubmissionState::AwaitingUpload) =>
            {
                self.ui.say(&format!(
                    "Hub already has this archive as your submission {}.",
                    short(id.0)
                ));
                self.set_pointer(Pointer {
                    submission: Some(id),
                    ..current
                })
            }
            (MatchRelationship::SameAsCurrentVersion, _, Some((work, _))) if seen == 1 => self
                .set_pointer(Pointer {
                    submission: None,
                    work: Some(work),
                }),
            // Hub says `same_as_current_version` only for an upload that targets the work, so
            // a folder with no `[hub]` hears `own_work` even when these are the current files.
            // Linking it and reading the work again tells "nothing changed" from an older version.
            (MatchRelationship::OwnWork, _, Some((work, title)))
                if seen == 1 && current.work.is_none() =>
            {
                self.set_pointer(Pointer {
                    submission: None,
                    work: Some(work),
                })?;
                turns.own_work = Some(err);
                self.ui.say(&format!(
                    "These files are already on Hub in your paper \"{title}\"; this folder is now \
                     linked to it."
                ));
                Ok(())
            }
            _ => refused(err),
        }
    }

    /// `[hub]` lets go of the submission before the DELETE, so a run stopped in between leaves
    /// an orphan that `duplicate_file` hands back, not a pointer to a discarded submission.
    async fn discard(&self, id: SubmissionId, turns: &mut Turns) -> Result<(), CliError> {
        let work = self.pointer.borrow().work;
        self.set_pointer(Pointer {
            submission: None,
            work,
        })?;
        turns.stale_seen_at = None;
        let review_url = self.review_url.borrow_mut().take();
        match self.hub.discard(id).await {
            Ok(()) => {}
            Err(err) if not_found(&err) => {}
            Err(err) if moved_on(&err) && !turns.conflict_retried => {
                turns.conflict_retried = true;
                *self.review_url.borrow_mut() = review_url;
                return self.set_pointer(Pointer {
                    submission: Some(id),
                    work,
                });
            }
            Err(err) => return Err(err.into()),
        }
        self.ui.say(&format!(
            "Discarded submission {}, which an earlier run left waiting for its upload.",
            short(id.0)
        ));
        Ok(())
    }

    /// Sleeps one poll interval, or until `--wait` ends, whichever comes first.
    async fn pause(&self, turns: &mut Turns, line: &str) -> Option<Outcome> {
        let next = self.next_poll(turns);
        match self.wait_deadline(turns) {
            Some(at) if at <= next => {
                tokio::time::sleep_until(at).await;
                Some(self.stopped(Stop::WaitExpired))
            }
            _ => {
                self.ui.waiting(line);
                tokio::time::sleep_until(next).await;
                None
            }
        }
    }

    fn next_poll(&self, turns: &mut Turns) -> Instant {
        let poll = (FIRST_POLL + Duration::from_secs(turns.polls.into())).min(LAST_POLL);
        turns.polls += 1;
        Instant::now() + poll
    }

    /// `--wait`, held open up to 30 s after this run's upload until Hub has it. Stopping
    /// sooner would leave an `AWAITING_UPLOAD` that the next run waits out and discards. While
    /// an earlier run's upload is checked, there is none: that check ends on its own after 30 s,
    /// and a shorter `--wait` would stop every run before it.
    fn wait_deadline(&self, turns: &Turns) -> Option<Instant> {
        if turns.stale_seen_at.is_some() {
            return None;
        }
        match (self.wait_deadline, turns.uploaded_at) {
            (Some(at), Some(uploaded)) => Some(at.max(uploaded + UPLOAD_GRACE)),
            (at, _) => at,
        }
    }

    async fn finish(
        &self,
        id: SubmissionId,
        turns: &mut Turns,
    ) -> Result<Option<Outcome>, CliError> {
        if !self.ask_review_choice()? {
            return Ok(Some(self.stopped(Stop::Interrupted)));
        }
        self.ui.activity("Saving your answers...");
        let saved = async {
            let (metadata, etag) = self.hub.metadata(id).await?;
            self.hub
                .save_metadata(id, &metadata.with_answers(self.answers), &etag)
                .await?;
            turns.saved = true;
            let cleared = metadata.name_parts_cleared_by(self.answers);
            if cleared.contains(&true) {
                let (saved, etag) = self.hub.metadata(id).await?;
                let restored = saved.with_answers_restoring_name_parts(self.answers, &cleared);
                self.hub.save_metadata(id, &restored, &etag).await?;
            }
            self.ui.say("Saved your answers");
            if self.pointer.borrow().work.is_some() && metadata.authors_editable() {
                self.say_author_notes(id).await;
            }
            Ok(())
        }
        .await;
        let finalized = match saved {
            Ok(()) => match self.send_review_choice(id, turns).await? {
                AfterChoice::Finalize => {
                    self.ui.activity("Finalizing your submission...");
                    self.hub.finalize(id, self.answers).await
                }
                AfterChoice::Read => return Ok(None),
                AfterChoice::Stop(outcome) => return Ok(Some(outcome)),
            },
            Err(err) => Err(err),
        };
        match finalized {
            Ok(status) => {
                turns.finalized_here = true;
                turns.finalized = Some(status);
            }
            Err(err) if moved_on(&err) && !turns.conflict_retried => {
                turns.conflict_retried = true;
                turns.finish_conflicted = true;
            }
            Err(HubError::Api(err)) if err.code == "finalize_refused" => {
                self.refused_at_finalize(id, err, turns).await?;
            }
            Err(err) => return Err(err.into()),
        }
        Ok(None)
    }

    /// Finalize closes the upload to the choice for good, so a refused or unconfirmed choice
    /// stops the run with the upload open.
    async fn send_review_choice(
        &self,
        id: SubmissionId,
        turns: &mut Turns,
    ) -> Result<AfterChoice, CliError> {
        let Some((choice, source)) = self.choice.get() else {
            if !turns.no_choice_said {
                turns.no_choice_said = true;
                self.ui.say(NO_REVIEW_CHOICE);
            }
            return Ok(AfterChoice::Finalize);
        };
        if turns.review != ReviewSent::NotSent {
            return Ok(AfterChoice::Finalize);
        }
        let review_url = || self.review_url.borrow().clone().unwrap_or_default();
        self.ui.activity("Saving your review and DOI choice...");
        match self.hub.save_review_choice(id, choice).await {
            Ok(receipt) => {
                turns.review = ReviewSent::Saved { receipt, source };
                Ok(AfterChoice::Finalize)
            }
            Err(HubError::Api(err)) if err.code == "review_limit_reached" => {
                if self.finalize_without_review(&err, choice)? {
                    turns.review = ReviewSent::LimitReached {
                        next_review_at: err.next_review_at,
                    };
                    return Ok(AfterChoice::Finalize);
                }
                Err(CliError::ReviewLimitReached {
                    err,
                    review_url: review_url(),
                })
            }
            Err(err) if err.status() == Some(404) => match self.hub.submission(id).await {
                Ok(status)
                    if !matches!(
                        status.state,
                        SubmissionState::Finalized | SubmissionState::Failed
                    ) =>
                {
                    Err(CliError::ReviewChoiceUnavailable {
                        review_url: review_url(),
                    })
                }
                Ok(status) => {
                    turns.finish_conflicted = true;
                    if status.state == SubmissionState::Finalized {
                        turns.review = ReviewSent::FinalizedElsewhere;
                    }
                    turns.finalized = Some(status);
                    Ok(AfterChoice::Read)
                }
                Err(err) if not_found(&err) => {
                    Ok(AfterChoice::Stop(Outcome::Gone(Gone::Submission(id))))
                }
                Err(err) if unanswered(&err) => Ok(AfterChoice::Stop(
                    self.stopped(Stop::ReviewChoiceUnconfirmed),
                )),
                Err(err) => Err(err.into()),
            },
            Err(err) if unanswered(&err) => Ok(AfterChoice::Stop(
                self.stopped(Stop::ReviewChoiceUnconfirmed),
            )),
            Err(err) => Err(err.into()),
        }
    }

    /// At the weekly limit, asks whether to finalize now without the review. Hub saved nothing
    /// from the refused choice, so finalize then carries no review from this run.
    fn finalize_without_review(
        &self,
        err: &ApiError,
        choice: ReviewChoice,
    ) -> Result<bool, CliError> {
        if !self.ask || !self.ui.is_terminal() {
            return Ok(false);
        }
        self.ui
            .say(&HubError::Api(Box::new(err.clone())).to_string());
        self.ui.esc_cancels();
        let keeps_open = "No keeps the upload open on Hub: run the same command again after \
                          next_review_at to finalize it with the review.";
        let help = match choice {
            ReviewChoice::ReviewAndDoi => {
                format!(
                    "A DOI needs the review, so yes finalizes without the DOI too. {keeps_open}"
                )
            }
            _ => keeps_open.to_owned(),
        };
        let answer = asked(
            self.ui
                .offer("Finalize now without a Valency review?", &help),
        )?;
        Ok(answer == Some(true))
    }

    fn refused(&self, err: Box<ApiError>) -> CliError {
        match self.review_url.borrow().clone() {
            Some(review_url) => CliError::FinalizeRefused { err, review_url },
            None => HubError::Api(err).into(),
        }
    }

    /// Hub refused to finalize. A question it takes CLI answers to is answered here, from
    /// `--answer-duplicate` or at the terminal, and finalize runs again. Without either it stops
    /// for the researcher (`confirmation_needed`); everything else goes to them with the link.
    async fn refused_at_finalize(
        &self,
        id: SubmissionId,
        err: Box<ApiError>,
        turns: &mut Turns,
    ) -> Result<(), CliError> {
        let open = answerable(&err) && !turns.answered;
        let Some(question) = err.question.clone().filter(|_| open) else {
            return Err(self.refused(err));
        };
        let Some(reply) = self.reply_to(&err, &question)? else {
            return Err(self.refused(err));
        };
        turns.answered = true;
        let answered = match self.hub.answer_question(id, &reply).await {
            Ok(answered) => answered,
            // Answered on the web or finalized in the wizard since the finalize asked: the loop
            // reads where the submission stands, as after either finalize.
            Err(err) if moved_on(&err) && !turns.conflict_retried => {
                turns.conflict_retried = true;
                turns.finish_conflicted = true;
                return Ok(());
            }
            Err(err) => return Err(err.into()),
        };
        self.ui.say(&format!(
            "Answered Hub's question: {}.",
            reply.answer.label()
        ));
        if answered.submission.state != SubmissionState::ReadyToFinalize {
            // A new version continuity failed, or a submission that moved on: the loop reads it.
            turns.finalized = Some(answered.submission);
            return Ok(());
        }
        if let Some(work) = answered.version_of {
            // Hub kept every answer saved here and filled only the blanks from that paper, and
            // merged its links: a save now would drop those, so finalize goes straight on.
            self.set_pointer(Pointer {
                submission: Some(id),
                work: Some(work),
            })?;
            self.ui
                .say("This submission is now a new version of that paper.");
        }
        match self.hub.finalize(id, self.answers).await {
            Ok(status) => {
                turns.finalized_here = true;
                turns.finalized = Some(status);
                Ok(())
            }
            // Finalized in the wizard meanwhile, as at the first finalize: the loop reads it.
            Err(err) if moved_on(&err) && !turns.conflict_retried => {
                turns.conflict_retried = true;
                turns.finish_conflicted = true;
                Ok(())
            }
            // Hub asks another question: put to the researcher, never answered with these flags.
            Err(HubError::Api(err)) if answerable(&err) => Err(CliError::QuestionUnanswered {
                review_url: self.review_url.borrow().clone().unwrap_or_default(),
                err,
            }),
            Err(HubError::Api(err)) if err.code == "finalize_refused" => Err(self.refused(err)),
            Err(err) => Err(err.into()),
        }
    }

    /// The answer to send: the flags' when given, else the researcher's at the terminal. None
    /// when they would rather answer on Hub.
    fn reply_to(
        &self,
        err: &ApiError,
        question: &Question,
    ) -> Result<Option<QuestionReply>, CliError> {
        let matched = err.duplicate.as_ref().and_then(|m| m.work.as_ref());
        if let Some(given) = &self.duplicate {
            let review_url = self.review_url.borrow().clone().unwrap_or_default();
            let invalid = |why: String| {
                Err(CliError::DuplicateAnswer {
                    why,
                    asked: Some((Box::new(err.clone()), review_url.clone())),
                })
            };
            let Some((work, _)) = matched else {
                return invalid(
                    "Hub didn't say which paper its question is about, so --duplicate-work can't \
                     be checked."
                        .to_owned(),
                );
            };
            if given.work != *work {
                return invalid(format!(
                    "Hub's question is about paper {}, not {}, the paper --duplicate-work names.",
                    work.0, given.work.0
                ));
            }
            let Some(note_needed) = question.takes(given.answer) else {
                return invalid(format!(
                    "Hub doesn't take --answer-duplicate {} for this question. It takes: {}.",
                    given.answer.flag(),
                    allowed_flags(question)
                ));
            };
            let note = given
                .note
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned);
            if note_needed && note.is_none() {
                return invalid(format!(
                    "--answer-duplicate {} needs --duplicate-note: a line on how it differs.",
                    given.answer.flag()
                ));
            }
            return Ok(Some(QuestionReply {
                finding: question.finding,
                answer: given.answer,
                note,
                author_position: given.author_position,
            }));
        }
        if !self.ui.is_terminal() {
            return Err(CliError::QuestionUnanswered {
                err: Box::new(err.clone()),
                review_url: self.review_url.borrow().clone().unwrap_or_default(),
            });
        }
        self.ask(err, question)
    }

    /// Shows the match and asks. Esc, or "on Hub", leaves the answer to the review page.
    fn ask(&self, err: &ApiError, question: &Question) -> Result<Option<QuestionReply>, CliError> {
        self.ui.esc_cancels();
        let paper = crate::cli::matched_paper(err);
        self.ui
            .say(&format!("Hub thinks this paper may duplicate {paper}."));
        if let Some(url) = err.duplicate.as_ref().and_then(|m| m.work_url.as_ref()) {
            self.ui.say(&format!("The matching paper: {url}"));
        }
        let mut options: Vec<String> = question
            .allowed
            .iter()
            .map(|(answer, _)| answer.label().to_owned())
            .collect();
        options.push("Answer it on Hub instead".to_owned());
        let Some(pick) = asked(self.ui.select(
            "Which is it?",
            "Hub asks before it finalizes. Esc leaves it to answer on Hub.",
            &options,
            0,
        ))?
        else {
            return Ok(None);
        };
        let Some(&(answer, note_needed)) = question.allowed.get(pick) else {
            return Ok(None);
        };
        if answer == QuestionAnswer::NewVersion
            && asked(self.ui.offer(
                &format!("Make this submission a new version of {paper}? This can't be undone."),
                "Esc or no leaves it to answer on Hub.",
            ))? != Some(true)
        {
            return Ok(None);
        }
        let note = match answer {
            QuestionAnswer::NewVersion => None,
            QuestionAnswer::DifferentWork | QuestionAnswer::RequestWork => {
                let (message, help) = if answer == QuestionAnswer::DifferentWork {
                    (
                        "How it differs",
                        "Kept with the submission, where Valency staff can read it.",
                    )
                } else {
                    ("A note for Valency staff", "Optional.")
                };
                let check = move |text: &str| {
                    let text = text.trim();
                    if note_needed && text.is_empty() {
                        Err("Add a line on how it differs.".to_owned())
                    } else if text.chars().count() > NOTE_MAX_CHARS {
                        Err(format!("At most {NOTE_MAX_CHARS} characters."))
                    } else {
                        Ok(())
                    }
                };
                let Some(text) = asked(self.ui.text(message, help, "", check))? else {
                    return Ok(None);
                };
                Some(text.trim().to_owned()).filter(|t| !t.is_empty())
            }
        };
        Ok(Some(QuestionReply {
            finding: question.finding,
            answer,
            note,
            // Optional to Hub's request for a work; only --duplicate-author gives one.
            author_position: None,
        }))
    }

    /// An earlier upload keeps the reading it was sent with, which this CLI can't see.
    fn say_choice_not_applied(&self, id: SubmissionId) {
        if let Some(Chosen { choice, by }) = &self.paper {
            let named = match by {
                By::Flag => format!("--{} {}", choice.key(), choice.path()),
                By::ValencyToml | By::Answers | By::Prompt => {
                    format!("{} = \"{}\" in valency.toml", choice.key(), choice.path())
                }
            };
            self.ui.say(&format!(
                "Submission {} keeps the files and the paper file it was uploaded with. If that \
                 wasn't {named}, discard it on Hub, then run submit again to send this choice.",
                short(id.0)
            ));
        }
    }

    /// On a new version, after the save: whose entry Hub holds unconfirmed, and who is new.
    /// The notes only report what Hub decided, so a failed read skips them and nothing else.
    async fn say_author_notes(&self, id: SubmissionId) {
        let Ok((saved, _)) = self.hub.metadata(id).await else {
            return;
        };
        for note in saved.author_notes() {
            self.ui.say(&match note {
                AuthorNote::Unconfirmed(name) => {
                    format!("{name}'s entry is unconfirmed on this version.")
                }
                AuthorNote::New(name) => format!("{name} is new on this version."),
            });
        }
    }

    fn settle(&self, outcome: Outcome, turns: &Turns) -> Result<Outcome, CliError> {
        let pointer = *self.pointer.borrow();
        let outcome = match outcome {
            Outcome::Finalized {
                submission,
                work,
                review_url,
                document,
                ..
            } => {
                if work.is_some() {
                    self.set_pointer(Pointer {
                        submission: None,
                        work,
                    })?;
                }
                let by = match (turns.finalized_here, turns.finish_conflicted, turns.saved) {
                    (true, _, _) => FinalizedBy::ThisRun,
                    (false, true, true) => FinalizedBy::WizardAfterSave,
                    (false, true, false) => FinalizedBy::Wizard,
                    (false, false, _) => FinalizedBy::Earlier,
                };
                Outcome::Finalized {
                    submission,
                    work,
                    review_url,
                    document,
                    by,
                    review: turns.review,
                }
            }
            Outcome::Failed {
                failure,
                review_url,
                ..
            } => {
                self.set_pointer(Pointer {
                    submission: None,
                    ..pointer
                })?;
                Outcome::Failed {
                    failure,
                    review_url,
                    during_review: turns.finish_conflicted,
                }
            }
            Outcome::Unchanged { work, title, .. } => Outcome::Unchanged {
                work,
                title,
                linked: turns.own_work.is_some(),
            },
            other => other,
        };
        Ok(outcome)
    }

    fn set_pointer(&self, pointer: Pointer) -> Result<(), CliError> {
        if *self.pointer.borrow() == pointer {
            return Ok(());
        }
        valency_toml::set_hub(&self.toml, &pointer.to_toml()).map_err(|source| {
            CliError::TomlWrite {
                path: self.toml.clone(),
                source,
            }
        })?;
        crate::git::keep_private(self.ui, &self.toml);
        *self.pointer.borrow_mut() = pointer;
        Ok(())
    }

    fn stopped(&self, why: Stop) -> Outcome {
        self.ui.done_waiting();
        Outcome::Stopped {
            review_url: self.review_url.borrow().clone(),
            why,
        }
    }

    fn declined(&self) -> Outcome {
        Outcome::Declined {
            review_url: self.review_url.borrow().clone(),
        }
    }
}

/// Where `[hub]` points, with GETs only. A work `--work` named that Hub doesn't have is Hub's own
/// error, not a stale `[hub]` table.
async fn read(
    hub: &impl HubApi,
    pointer: Pointer,
    explicit_work: Option<WorkId>,
) -> Result<Remote, CliError> {
    if let Some(id) = pointer.submission {
        return match hub.submission(id).await {
            Ok(status) => Ok(Remote::Submission(status)),
            Err(err) if not_found(&err) => Ok(Remote::Gone(Gone::Submission(id))),
            Err(err) => Err(err.into()),
        };
    }
    if let Some(id) = pointer.work {
        return match hub.work(id).await {
            Ok(work) => Ok(Remote::Work(work)),
            Err(err) if not_found(&err) && explicit_work != Some(id) => {
                Ok(Remote::Gone(Gone::Work(id)))
            }
            Err(err) => Err(err.into()),
        };
    }
    Ok(Remote::Nothing)
}

/// A Hub from before `declared_format` and `main_file` refuses them as unknown fields, and
/// creates nothing.
fn predates_paper_choice(err: &ApiError) -> bool {
    err.status == 422
        && err.code == "request_invalid"
        && err.errors.iter().any(|e| {
            e.code == "extra_forbidden"
                && matches!(e.path.as_str(), "declared_format" | "main_file")
        })
}

/// The request may have reached Hub and been saved: no reply, or a 5xx from Hub or a gateway.
fn unanswered(err: &HubError) -> bool {
    matches!(err, HubError::Network(_)) || err.status().is_some_and(|s| s >= 500)
}

fn not_found(err: &HubError) -> bool {
    matches!(err, HubError::Api(api) if api.status == 404 && api.code == "not_found")
}

fn moved_on(err: &HubError) -> bool {
    matches!(err, HubError::Api(api)
        if api.status == 409 && matches!(api.code.as_str(), "wrong_status" | "etag_stale" | "conflict"))
}

fn short(id: Uuid) -> String {
    id.simple().to_string()[..8].to_owned()
}

impl Outcome {
    fn next(&self) -> Option<Next> {
        match self {
            Outcome::Finalized { .. } | Outcome::Unchanged { .. } => None,
            Outcome::Failed { failure, .. } => Some(next::for_failure(failure.as_ref())),
            Outcome::Stopped {
                why: Stop::RateLimited,
                ..
            } => Some(next::RATE_LIMITED),
            Outcome::Stopped { .. } => Some(next::STOPPED),
            Outcome::Gone(_) => Some(next::for_code("hub_pointer_not_found", None)),
            Outcome::UnknownState { .. } => Some(next::for_code("submission_state_unknown", None)),
            Outcome::Declined { .. } => Some(next::for_code("declined", None)),
        }
    }

    fn lines(&self) -> Vec<String> {
        let mut lines = self.what_happened();
        lines.extend(self.next().map(|next| next.step.to_owned()));
        lines
    }

    fn what_happened(&self) -> Vec<String> {
        let mut lines = Vec::new();
        match self {
            Outcome::Finalized {
                review_url,
                document,
                by,
                review,
                ..
            } => {
                lines.push(match by {
                    FinalizedBy::ThisRun => {
                        format!("Finalized. Preview and publish it on Hub: {review_url}")
                    }
                    FinalizedBy::Earlier => {
                        format!("Already finalized. Preview and publish it on Hub: {review_url}")
                    }
                    FinalizedBy::Wizard => format!(
                        "It was finalized in the Hub wizard while this run was saving, so the \
                         answers in valency.toml weren't applied. Preview and publish it on \
                         Hub: {review_url}"
                    ),
                    FinalizedBy::WizardAfterSave => format!(
                        "Your answers were saved, but it was finalized in the Hub wizard before \
                         this run could finalize it, so the AI use and ancillary answers in \
                         valency.toml weren't sent. Preview and publish it on Hub: {review_url}"
                    ),
                });
                if *document == Some(DocumentState::Processing) {
                    lines.push(
                        "The full render is still running; the preview appears at the same link \
                         when it's done."
                            .into(),
                    );
                }
                lines.extend(review.lines());
            }
            Outcome::Unchanged { title, linked, .. } => {
                lines.push(format!(
                    "Nothing changed since the version of \"{title}\" on Hub."
                ));
                if *linked {
                    lines.push(
                        "valency.toml's [hub] table now names that paper, so the next submit \
                         sends a new version of it once the files change."
                            .into(),
                    );
                }
            }
            Outcome::Failed {
                failure,
                review_url,
                during_review,
            } => {
                let code = failure.as_ref().map_or("unknown", |f| f.code.as_str());
                let when = if *during_review {
                    "Hub's detailed parse failed while the submission was in review"
                } else {
                    "Hub couldn't process the submission"
                };
                lines.push(format!("{when} ({code}): {review_url}"));
                if let Some(Disposition::Retry) = failure.as_ref().map(|f| f.disposition) {
                    lines.push("The failure was on Hub's side.".into());
                }
            }
            Outcome::Gone(gone) => lines.push(match gone {
                Gone::Submission(id) => format!(
                    "Hub has no submission {id} for this token (hub_pointer_not_found), from \
                     `submission` in valency.toml's [hub] table. It was discarded on Hub, or it \
                     is from another Hub or account."
                ),
                Gone::Work(id) => format!(
                    "Hub has no work {id} for this token (hub_pointer_not_found), from \
                     valency.toml's [hub] table. It was removed from Hub, or it is from another \
                     Hub or account."
                ),
            }),
            Outcome::UnknownState { review_url } => lines.push(format!(
                "Hub reports a state this version of the CLI doesn't know \
                 (submission_state_unknown). See it on Hub: {review_url}"
            )),
            Outcome::Stopped { review_url, why } => {
                lines.push(match why {
                    Stop::Interrupted => "Stopped before it finished.".into(),
                    Stop::WaitExpired => {
                        "Stopped at the --wait limit; Hub is still working.".into()
                    }
                    Stop::RateLimited => "Hub is rate limiting requests (rate_limited).".into(),
                    Stop::ReviewChoiceUnconfirmed => "Hub didn't confirm it saved the review and \
                                                      DOI choice (review_choice_unconfirmed), so \
                                                      this run stopped before finalizing."
                        .into(),
                });
                if let Some(url) = review_url {
                    lines.push(format!("The submission: {url}"));
                }
            }
            Outcome::Declined { review_url } => {
                lines.push("Left it as it is on Hub.".into());
                if let Some(url) = review_url {
                    lines.push(format!("The submission: {url}"));
                }
            }
        }
        lines
    }

    pub fn json(&self) -> Value {
        let mut json = self.bare_json();
        if let Some(next) = self.next() {
            let object = match json.get_mut("error") {
                Some(error) => error,
                None => &mut json,
            };
            next.add_to(object.as_object_mut().expect("an outcome is an object"));
        }
        json
    }

    fn bare_json(&self) -> Value {
        let message = self.what_happened().join(" ");
        match self {
            Outcome::Finalized {
                submission,
                work,
                review_url,
                document,
                by,
                review,
            } => json!({
                "status": "finalized",
                "submission_id": submission.to_string(),
                "review_url": review_url,
                "work_id": work.map(|w| w.to_string()),
                "finalized_by": match by {
                    FinalizedBy::ThisRun => "this_run",
                    FinalizedBy::Earlier => "earlier",
                    FinalizedBy::Wizard => "wizard",
                    FinalizedBy::WizardAfterSave => "wizard_after_save",
                },
                "document": document.map(|d| match d {
                    DocumentState::Processing => "processing",
                    DocumentState::Ready => "ready",
                    DocumentState::Failed => "failed",
                    DocumentState::Unknown => "unknown",
                }),
                "review_choice": review.json(),
            }),
            Outcome::Unchanged {
                work,
                title,
                linked,
            } => json!({
                "status": "unchanged",
                "work_id": work.to_string(),
                "title": title,
                "linked": linked,
            }),
            Outcome::Failed {
                failure,
                review_url,
                ..
            } => json!({
                "status": "failed",
                "review_url": review_url,
                "failure": failure.as_ref().map(|f| json!({
                    "code": f.code,
                    "disposition": match f.disposition {
                        Disposition::Retry => "retry",
                        Disposition::FixAndResubmit => "fix_and_resubmit",
                        Disposition::Rejected => "rejected",
                        Disposition::Unknown => "unknown",
                    },
                })),
            }),
            Outcome::Gone(_) => json!({ "error": {
                "code": "hub_pointer_not_found",
                "message": message,
            }}),
            Outcome::Stopped { review_url, why } => json!({
                "status": "incomplete",
                "review_url": review_url,
                "reason": match why {
                    Stop::Interrupted => "interrupted",
                    Stop::WaitExpired => "wait_expired",
                    Stop::RateLimited => "rate_limited",
                    Stop::ReviewChoiceUnconfirmed => "review_choice_unconfirmed",
                },
            }),
            Outcome::UnknownState { review_url } => json!({ "error": {
                "code": "submission_state_unknown",
                "message": message,
                "review_url": review_url,
            }}),
            Outcome::Declined { review_url } => json!({ "error": {
                "code": "declined",
                "message": message,
                "review_url": review_url,
            }}),
        }
    }
}

impl ReviewSent {
    fn lines(self) -> Vec<String> {
        match self {
            ReviewSent::NotSent => vec![],
            ReviewSent::Saved { receipt, .. } => {
                let mut lines = vec![
                    if receipt.review_requested {
                        "Valency review requested on the upload."
                    } else {
                        "No Valency review requested on the upload."
                    }
                    .into(),
                    if receipt.doi_requested {
                        "DOI preference saved on the upload. Confirm it when you publish on Hub."
                    } else {
                        "No DOI requested for this upload."
                    }
                    .into(),
                ];
                if receipt.review_requested {
                    lines.push(REVIEW_ON_ITS_WAY.into());
                }
                lines
            }
            ReviewSent::LimitReached { next_review_at } => vec![match next_review_at {
                Some(at) => format!(
                    "Finalized without a Valency review: Hub's weekly limit on reviews was \
                     reached, and Hub takes the next request after {at}. No DOI preference was \
                     saved either; a DOI needs the review."
                ),
                None => "Finalized without a Valency review: Hub's weekly limit on reviews was \
                         reached. No DOI preference was saved either; a DOI needs the review."
                    .to_owned(),
            }],
            ReviewSent::FinalizedElsewhere => vec![
                "This run couldn't confirm the review and DOI choice it sent; the Review \
                 tab on Hub shows whether a review was requested."
                    .into(),
            ],
        }
    }

    fn json(self) -> Value {
        match self {
            ReviewSent::Saved { receipt, source } => json!({
                "review_requested": receipt.review_requested,
                "doi_requested": receipt.doi_requested,
                "review_request_id": receipt.review_request_id,
                "source": source.key(),
            }),
            ReviewSent::NotSent
            | ReviewSent::FinalizedElsewhere
            | ReviewSent::LimitReached { .. } => Value::Null,
        }
    }
}

const REVIEW_ON_ITS_WAY: &str =
    "Valency's review is on its way. Check or wait with: valency reviews status --wait 20m";

pub fn report(outcome: &Outcome, ui: &impl Ui, json: bool) -> Exit {
    for (i, line) in outcome.lines().iter().enumerate() {
        if i == 0
            && matches!(
                outcome,
                Outcome::Finalized { .. } | Outcome::Unchanged { .. }
            )
        {
            ui.success(line);
        } else {
            ui.say(line);
        }
    }
    if json {
        outln!("{}", outcome.json());
    }
    Exit::from(outcome)
}

#[cfg(test)]
mod tests;

/// The answers a question takes, as `--answer-duplicate` values.
pub(crate) fn allowed_flags(question: &Question) -> String {
    question
        .allowed
        .iter()
        .map(|(answer, note)| {
            if *note {
                format!("{} (with --duplicate-note)", answer.flag())
            } else {
                answer.flag().to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A prompt's answer, or None when the researcher pressed Esc.
fn asked<T>(result: Result<T, PromptError>) -> Result<Option<T>, CliError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(PromptError::Cancelled) => Ok(None),
        Err(err) => Err(CliError::Prompt(err)),
    }
}

/// Whether the CLI can answer the question a refusal names: an open question Hub put to the CLI,
/// about a named work, with an answer this CLI knows. Anything else goes to the review page.
fn answerable(err: &ApiError) -> bool {
    err.notice_status == Some(NoticeStatus::Unanswered)
        && err.question.as_ref().is_some_and(|q| !q.allowed.is_empty())
        && err.duplicate.as_ref().is_some_and(|m| m.work.is_some())
}
