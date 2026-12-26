use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::answers::{Answers, HubPointer};
use crate::archive::{self, Limits};
use crate::authors_book::AuthorsBook;
use crate::cli::CliError;
use crate::commands::submit::paper_choice;
use crate::commands::{authors, dir_arg, shell_arg, skill};
use crate::hub::{HubApi, WhoAmI, WorkId};
use crate::output::outln;
use crate::paper::{self, Choice, Proposal, Reading, Survey};
use crate::prompts;
use crate::ui::Ui;
use crate::valency_toml;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswersSource {
    File(PathBuf),
    Stdin,
}

impl AnswersSource {
    pub fn from_arg(arg: PathBuf) -> Self {
        if arg.as_os_str() == "-" {
            AnswersSource::Stdin
        } else {
            AnswersSource::File(arg)
        }
    }

    pub(crate) fn read(&self, stdin: impl Read) -> Result<Answers, AnswersError> {
        let (from, bytes) = match self {
            AnswersSource::Stdin => ("stdin".to_owned(), read_all(stdin)),
            AnswersSource::File(path) => (path.display().to_string(), fs::read(path)),
        };
        let bytes = bytes.map_err(|err| AnswersError {
            from: from.clone(),
            problem: err.to_string(),
            unreadable: true,
        })?;
        serde_json::from_slice(&bytes).map_err(|err| AnswersError {
            problem: err.to_string(),
            from,
            unreadable: false,
        })
    }
}

fn read_all(mut stdin: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    stdin.read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[derive(Debug)]
pub struct AnswersError {
    from: String,
    problem: String,
    unreadable: bool,
}

impl AnswersError {
    pub(crate) fn new(from: String, problem: String, unreadable: bool) -> Self {
        Self {
            from,
            problem,
            unreadable,
        }
    }

    pub fn is_attestation(&self) -> bool {
        !self.unreadable
            && (self.problem.contains(crate::answers::NOT_ATTESTED)
                || self.problem.contains("missing field `attested`"))
    }

    pub fn is_version_note(&self) -> bool {
        self.from == crate::commands::submit::VERSION_NOTE_FLAG
    }

    pub fn code(&self) -> &'static str {
        if self.unreadable {
            "answers_unreadable"
        } else {
            "answers_invalid"
        }
    }
}

impl fmt::Display for AnswersError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Couldn't read the answers from {} ({}): {}",
            self.from,
            self.code(),
            self.problem
        )
    }
}

pub struct Options {
    pub answers: Option<AnswersSource>,
    pub yes: bool,
    pub json: bool,
    /// DIR as it was given, for commands init prints to run from where valency started.
    pub dir: Option<PathBuf>,
}

/// What `init` settles before it contacts Hub: where the answers come from, and that
/// valency.toml may be written.
pub struct Ready {
    dir: Option<PathBuf>,
    path: PathBuf,
    given: Option<Answers>,
    kept_hub: Option<HubPointer>,
    target: Option<WorkId>,
    saved_answers: Option<PathBuf>,
}

/// `Ok(None)` when the researcher keeps the valency.toml that is there.
pub fn prepare(
    root: &Path,
    ui: &impl Ui,
    options: &Options,
    stdin: impl Read,
) -> Result<Option<Ready>, CliError> {
    let given = match &options.answers {
        Some(source) => {
            let mut answers = source.read(stdin).map_err(CliError::Answers)?;
            paper::check_answers(root, &mut answers)?;
            Some(answers)
        }
        None if ui.is_terminal() => None,
        None => return Err(CliError::NotATerminal),
    };
    let path = root.join("valency.toml");
    let kept_hub = if path.exists() {
        // An unreadable file is no author draft: the replace question still guards it.
        if !options.yes && !valency_toml::is_author_draft(&path).unwrap_or(false) {
            if !ui.is_terminal() {
                return Err(CliError::ValencyTomlExists);
            }
            if !ui.yes_no(
                "valency.toml already exists. Replace it?",
                "Its [hub] table is kept, so the paper stays linked to Hub.",
                false,
            )? {
                ui.say("Kept valency.toml as it was.");
                print_json(options.json, &path, false);
                return Ok(None);
            }
        }
        valency_toml::read_hub(&path).map_err(CliError::ValencyToml)?
    } else {
        None
    };
    let kept_hub = kept_hub.or_else(|| given.as_ref().and_then(|answers| answers.hub.clone()));
    let target = kept_hub.as_ref().and_then(|hub| hub.work).map(WorkId);
    let mut saved_answers = None;
    if let Some(AnswersSource::File(file)) = &options.answers {
        if packed_with_the_paper(root, file) {
            ui.say(&format!(
                "{} is in the paper's folder, so valency submit would send it with the paper. \
                 Move it out of the folder or add it to .hubignore.",
                file.display()
            ));
        }
        if is_saved_answers(root, file) {
            saved_answers = Some(file.clone());
        }
    }
    Ok(Some(Ready {
        dir: options.dir.clone(),
        path,
        given,
        kept_hub,
        target,
        saved_answers,
    }))
}

pub async fn init(
    hub: &impl HubApi,
    root: &Path,
    ui: &impl Ui,
    book: io::Result<AuthorsBook>,
    ready: Ready,
    json: bool,
    install_skill: Option<&dyn Fn() -> Result<(), CliError>>,
) -> Result<(), CliError> {
    let Ready {
        dir,
        path,
        given,
        kept_hub,
        target,
        saved_answers,
    } = ready;
    ui.activity("Connecting to Hub...");
    let me = hub.whoami().await;
    ui.done_waiting();
    let me = me?;
    if !me.can_submit {
        return Err(CliError::TokenCannotSubmit {
            hint: hub.token_hint(),
        });
    }
    let destination = destination(&me.hub_origin);
    if given.is_none() && !json {
        ui.connected(&me.user.email, &destination);
    } else {
        ui.say(&connected(&me));
    }

    let mut book = authors::book_or_warn(book, |line| ui.say(&line));
    let interviewed = given.is_none();
    let (mut answers, manuscript) = match given {
        Some(answers) => (answers, None),
        None => {
            ui.activity("Loading publication options...");
            let reference = hub.reference().await?;
            let entries = book.as_ref().map_or(&[][..], AuthorsBook::entries);
            let listing = paper::list_uncapped(root)?;
            let survey = Survey::of(root, &listing)?;
            let matching = paper::proposal(root, &listing, &survey);
            let saved = if path.exists() {
                let (pdf, tex) = valency_toml::read_paper(&path)?;
                paper::saved_choice(root, &listing, pdf.as_deref(), tex.as_deref())
            } else {
                Ok(None)
            };
            let chosen = ask_paper(ui, root, &survey, matching.as_ref(), saved)?;
            let reading = chosen
                .as_ref()
                .map_or_else(|| survey.reading(), Choice::reading);
            match &reading {
                Reading::Pdf(path) => {
                    ui.say(&format!(
                        "Found your manuscript: {path} (Hub will read it as a PDF)"
                    ));
                    ui.say("This step saves your answers. Upload with valency submit when you're ready.");
                }
                Reading::Latex(path) => {
                    ui.say(&format!(
                        "Found your manuscript: {path} (Hub will read it as LaTeX)"
                    ));
                    ui.say("This step saves your answers. Upload with valency submit when you're ready.");
                }
                _ => ui.say(&reading.line()),
            }
            ui.activity("Preparing the author list...");
            let draft_from = Proposal::draft_source(matching.as_ref(), chosen.as_ref());
            let draft = authors::draft(hub, root, &me.user, entries, draft_from.as_ref()).await?;
            let saved_choice = path
                .exists()
                .then(|| valency_toml::read_review_choice(&path).ok().flatten())
                .flatten();
            let stale_pdf = path
                .exists()
                .then(|| valency_toml::read_stale_pdf(&path).ok().flatten())
                .flatten();
            let mut answers = prompts::ask_all(
                ui,
                &reference,
                draft,
                &me.user,
                target.is_some(),
                saved_choice,
            )?;
            paper::set(&mut answers, chosen);
            answers.stale_pdf = stale_pdf;
            (answers, Some(reading))
        }
    };
    answers.hub = kept_hub;

    ui.activity("Checking your answers with Hub...");
    let checked = hub.check(&answers, target).await;
    ui.done_waiting();
    if let Err(err) = checked {
        if interviewed {
            save_interview(ui, root, &answers, dir.as_deref());
        }
        return Err(err.into());
    }
    valency_toml::write_new(&path, &answers).map_err(|source| CliError::TomlWrite {
        path: path.clone(),
        source,
    })?;
    crate::git::keep_private(ui, &path);
    if let Some(Err(err)) = book
        .as_mut()
        .map(|book| book.add_confirmed(&answers.authors))
    {
        ui.say(&format!(
            "Couldn't add these authors to your author book (authors_book_failed): {err}"
        ));
    }
    if let Some(saved) = saved_answers {
        forget_saved_interview(ui, &saved);
    }
    if let (true, Some(install), Some(book)) = (interviewed, install_skill, &book) {
        offer_skill(ui, root, book, install);
    }
    // Last, so the next step doesn't scroll away above the skill offer.
    let dir_arg = dir_arg(dir.as_deref());
    if let Some(reading) = manuscript.filter(|_| !json) {
        let linked = answers.hub.as_ref().and_then(linked_hint);
        show_next_steps(ui, &reading, &destination, &dir_arg, linked);
    } else {
        ui.success(&format!(
            "Wrote valency.toml. Check it, then run valency submit{dir_arg}."
        ));
    }
    print_json(json, &path, true);
    Ok(())
}

/// Use the browser origin reported by the Hub that verified the account.
fn destination(hub_origin: &str) -> String {
    let Some(origin) = crate::hub::browser_origin(hub_origin) else {
        return "Valency Hub".into();
    };
    match origin.as_str() {
        "https://hub.valency.io" => "Valency Hub · production".into(),
        "https://hub.staging.valency.io" => "Valency Hub · staging".into(),
        _ => origin,
    }
}

/// `submit` reads `[hub]` the same way: an open submission first, then the paper it versions.
fn linked_hint(hub: &HubPointer) -> Option<&'static str> {
    if hub.submission.is_some() {
        Some("To continue this submission, run")
    } else {
        hub.work
            .map(|_| "To send these files as a new version of your paper on Hub, run")
    }
}

fn show_next_steps(
    ui: &impl Ui,
    reading: &Reading,
    destination: &str,
    dir_arg: &str,
    linked: Option<&str>,
) {
    let (manuscript, upload) = match reading {
        Reading::Pdf(path) => (
            path.as_str(),
            Some("To upload the PDF and create a private draft, run"),
        ),
        Reading::Latex(path) => (
            path.as_str(),
            Some("To upload the LaTeX files and create a private draft, run"),
        ),
        Reading::NoRoot => ("No LaTeX main file found", None),
        Reading::Undetermined => ("No manuscript identified", None),
    };
    let mut message = format!(
        "Saved your answers to valency.toml\n\nManuscript   {manuscript}\nDestination  {destination}"
    );
    let submit = linked.or(upload);
    if let Some(hint) = submit {
        message.push_str(&format!("\n\n{hint}\n  valency submit{dir_arg}"));
    }
    message.push_str(&format!(
        "\n\nTo preview which files will be sent, run\n  valency submit --dry-run{dir_arg}"
    ));
    ui.success(&message);
}

fn ask_paper(
    ui: &impl Ui,
    root: &Path,
    survey: &Survey,
    matching: Option<&Proposal>,
    saved: Result<Option<Choice>, paper::PaperError>,
) -> Result<Option<Choice>, CliError> {
    let mut candidates = paper::candidates(survey, matching);
    let (preferred, help) = match saved {
        Ok(None) if !paper::needs_choice(survey, matching) => return Ok(None),
        Ok(None) if let Some(proposal) = matching => (
            Reading::Pdf(proposal.pdfs[0].clone()),
            paper_choice::question_help(proposal),
        ),
        Ok(None) => (
            survey.reading(),
            "This folder could be read more than one way. valency.toml records the choice as pdf or tex.".to_owned(),
        ),
        Ok(Some(previous)) => {
            // An explicit PDF may be nested or ignored and still be valid for submit.
            if !candidates.contains(&previous) {
                candidates.push(previous.clone());
            }
            if candidates.len() == 1 {
                return Ok(Some(previous));
            }
            (
                previous.reading(),
                "Your saved manuscript is selected. Press Enter to keep it or choose another file."
                    .to_owned(),
            )
        }
        Err(err) => {
            if candidates.is_empty() {
                return Err(CliError::Paper(err));
            }
            ui.say(&err.to_string());
            (
                survey.reading(),
                "Choose the manuscript to save in valency.toml.".to_owned(),
            )
        }
    };
    let cursor = candidates
        .iter()
        .position(|c| c.reading() == preferred)
        .unwrap_or(0);
    let mut options: Vec<String> = candidates.iter().map(paper_choice::option).collect();
    options.push(paper_choice::ANOTHER_FILE.to_owned());
    let picked = ui.select("Which file is the paper?", &help, &options, cursor)?;
    match candidates.get(picked) {
        Some(choice) => Ok(Some(choice.clone())),
        None => paper_choice::ask_another(ui, root).map(Some),
    }
}

/// The archive's own file list decides, so `.hubignore`, `.gitignore` and hidden names count.
pub(crate) fn packed_with_the_paper(root: &Path, file: &Path) -> bool {
    let (Ok(root), Ok(file)) = (root.canonicalize(), file.canonicalize()) else {
        return false;
    };
    let Ok(rel) = file.strip_prefix(&root) else {
        return false;
    };
    archive::list(&root, Limits::HUB).is_ok_and(|listing| listing.files().any(|(_, f)| f == rel))
}

const SAVED_ANSWERS: &str = ".valency-answers";

fn is_saved_answers(root: &Path, file: &Path) -> bool {
    let dir = file
        .canonicalize()
        .ok()
        .and_then(|f| f.parent().map(Path::to_owned));
    let in_root = dir.is_some() && dir == root.canonicalize().ok();
    let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
    in_root && name.starts_with(SAVED_ANSWERS) && name.ends_with(".json")
}

/// A new file each time, never one that is there already, so a refusal can't overwrite
/// anything.
fn save_interview(ui: &impl Ui, root: &Path, answers: &Answers, dir: Option<&Path>) {
    let mut json = serde_json::to_vec_pretty(answers).expect("answers serialize");
    json.push(b'\n');
    let names = std::iter::once(format!("{SAVED_ANSWERS}.json"))
        .chain((2..100).map(|n| format!("{SAVED_ANSWERS}-{n}.json")));
    for name in names {
        let created = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(root.join(&name));
        match created {
            Ok(mut file) => {
                match file.write_all(&json) {
                    Ok(()) => {
                        let again = match dir {
                            Some(dir) => format!(
                                "{} {}",
                                shell_arg(join_with_typed_separator(dir, &name)),
                                shell_arg(dir.display().to_string())
                            ),
                            None => name.clone(),
                        };
                        ui.say(&format!(
                            "Saved your answers in {name}. To fix what Hub names without \
                             answering every question again, edit that file, then run: valency \
                             init --answers {again}"
                        ));
                        crate::git::keep_private(ui, &root.join(&name));
                    }
                    Err(err) => ui.say(&format!("Couldn't save your answers in {name}: {err}")),
                }
                return;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                ui.say(&format!("Couldn't save your answers in {name}: {err}"));
                return;
            }
        }
    }
}

/// On Windows, `Path::join` puts `\` after a `works/ice-trends` the user typed.
fn join_with_typed_separator(dir: &Path, name: &str) -> String {
    let typed = dir.display().to_string();
    if cfg!(windows) && typed.contains('/') && !typed.ends_with(['/', '\\']) {
        format!("{typed}/{name}")
    } else {
        dir.join(name).display().to_string()
    }
}

/// Its answers are in valency.toml now, and it holds every co-author's email.
fn forget_saved_interview(ui: &impl Ui, saved: &Path) {
    if let Err(err) = fs::remove_file(saved) {
        ui.say(&format!("Couldn't remove {}: {err}", saved.display()));
    }
}

/// Asked once per researcher, beside the author book, and never in a folder that has it.
fn offer_skill(
    ui: &impl Ui,
    root: &Path,
    book: &AuthorsBook,
    install: &dyn Fn() -> Result<(), CliError>,
) {
    let asked = book.path().with_file_name("skill-offered");
    if asked.exists() || skill::installed_in(root) {
        return;
    }
    // valency.toml is written by now, so stopping here asks again next time instead of failing.
    let Ok(yes) = ui.offer(
        "Install the Valency skills for the agents in this folder?",
        "It writes valency and valency-review-loop into .agents/skills and .claude/skills, so \
         Claude Code, Codex and other agents can run valency for you. Only asked once; valency \
         skill install does it later.",
    ) else {
        return;
    };
    if let Err(err) = fs::write(&asked, if yes { "yes\n" } else { "no\n" }) {
        ui.say(&format!(
            "Couldn't remember the answer in {}: {err}",
            asked.display()
        ));
    }
    if let Err(err) = if yes { install() } else { Ok(()) } {
        ui.say(&format!(
            "{err}\nFix what that names, then run valency skill install."
        ));
    }
}

fn connected(me: &WhoAmI) -> String {
    let user = &me.user;
    match user.name.as_deref().filter(|n| !n.trim().is_empty()) {
        Some(name) => format!(
            "Connected to Hub as {name} ({}). This token can submit papers.",
            user.email
        ),
        None => format!(
            "Connected to Hub as {}. This token can submit papers.",
            user.email
        ),
    }
}

fn print_json(json: bool, path: &Path, written: bool) {
    if json {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        let path = path.to_string_lossy();
        outln!(
            "{}",
            json!({ "valency_toml": { "path": path, "written": written } })
        );
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::hub::fake::{self, Call, FakeHub};
    use crate::hub::{AuthorDraft, DraftAuthor};
    use crate::ui::fake::{Reply::*, Script};

    const ANSWERS: &str = r#"{
        "schema_version": 1,
        "license": "CC-BY-4.0",
        "fields": { "primary": "oceanography" },
        "authors": [
            { "given_names": "Ada", "family_name": "Lovelace", "email": "ada@example.edu", "me": true },
            { "given_names": "Charles", "family_name": "Babbage", "email": "cb@example.org" }
        ],
        "ai": { "none": true },
        "ancillary": { "answer": "no" },
        "attested": true
    }"#;

    struct Folder {
        dir: tempfile::TempDir,
        book: PathBuf,
    }

    impl Folder {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir(dir.path().join("paper")).unwrap();
            let book = dir.path().join("authors.json");
            Folder { dir, book }
        }

        fn root(&self) -> PathBuf {
            self.dir.path().join("paper")
        }

        fn toml(&self) -> PathBuf {
            self.root().join("valency.toml")
        }

        fn book_names(&self) -> Vec<String> {
            AuthorsBook::open_at(self.book.clone())
                .unwrap()
                .entries()
                .iter()
                .map(|e| e.given_names.clone())
                .collect()
        }

        async fn init(
            &mut self,
            hub: &FakeHub,
            ui: &Script,
            answers: Option<AnswersSource>,
            yes: bool,
            stdin: &str,
        ) -> Result<(), CliError> {
            let options = Options {
                answers,
                yes,
                json: false,
                dir: None,
            };
            let root = self.root();
            let Some(ready) = prepare(&root, ui, &options, stdin.as_bytes())? else {
                return Ok(());
            };
            let book = AuthorsBook::open_at(self.book.clone());
            init(hub, &root, ui, book, ready, options.json, None).await
        }
    }

    fn hub() -> FakeHub {
        FakeHub::default()
            .whoami_replies([Ok(fake::whoami(true))])
            .check_replies([Ok(())])
    }

    #[tokio::test]
    async fn answers_from_a_file_are_checked_written_and_booked() {
        let mut folder = Folder::new();
        let file = folder.dir.path().join("answers.json");
        fs::write(&file, ANSWERS).unwrap();
        let hub = hub();
        let ui = Script::without_terminal();

        folder
            .init(&hub, &ui, Some(AnswersSource::File(file)), false, "")
            .await
            .unwrap();

        assert_eq!(hub.calls(), [Call::WhoAmI, Call::Check(None)]);
        let written = valency_toml::read(&folder.toml()).unwrap();
        assert_eq!(written, serde_json::from_str::<Answers>(ANSWERS).unwrap());
        assert_eq!(folder.book_names(), ["Ada", "Charles"]);
        assert_eq!(
            ui.transcript(),
            [
                "Connected to Hub as Ada Lovelace (ada@example.edu). This token can submit papers.",
                "Wrote valency.toml. Check it, then run valency submit.",
            ]
        );
    }

    #[tokio::test]
    async fn answers_write_the_review_choice_only_when_they_give_one() {
        for (given, written) in [
            (
                Some("review_only"),
                Some(crate::answers::ReviewChoice::ReviewOnly),
            ),
            (Some("neither"), Some(crate::answers::ReviewChoice::Neither)),
            (None, None),
        ] {
            let mut folder = Folder::new();
            let answers = match given {
                Some(choice) => ANSWERS.replace(
                    "\"attested\": true",
                    &format!("\"attested\": true, \"review_choice\": \"{choice}\""),
                ),
                None => ANSWERS.to_owned(),
            };

            folder
                .init(
                    &hub(),
                    &Script::without_terminal(),
                    Some(AnswersSource::Stdin),
                    false,
                    &answers,
                )
                .await
                .unwrap();

            let text = fs::read_to_string(folder.toml()).unwrap();
            assert_eq!(text.contains("review_choice"), given.is_some(), "{text}");
            assert_eq!(
                valency_toml::read(&folder.toml()).unwrap().review_choice,
                written
            );
        }
    }

    #[tokio::test]
    async fn answers_with_a_review_choice_hub_doesnt_offer_are_refused_before_hub() {
        let mut folder = Folder::new();
        let answers = ANSWERS.replace(
            "\"attested\": true",
            "\"attested\": true, \"review_choice\": \"doi_only\"",
        );
        let hub = FakeHub::default();

        let err = folder
            .init(
                &hub,
                &Script::without_terminal(),
                Some(AnswersSource::Stdin),
                false,
                &answers,
            )
            .await
            .unwrap_err();

        assert_eq!(err.code(), "answers_invalid");
        assert!(err.to_string().contains("doi_only"), "{err}");
        assert!(hub.calls().is_empty());
        assert!(!folder.toml().exists());
    }

    #[test]
    fn the_example_in_the_help_is_answers_init_takes() {
        let answers = AnswersSource::Stdin.read(crate::answers::EXAMPLE.as_bytes());
        assert!(answers.is_ok(), "{answers:?}");
        let format = crate::answers::FORMAT
            .split_whitespace()
            .collect::<Vec<_>>();
        assert!(
            format.join(" ").contains(crate::prompts::ATTESTATION),
            "the attestation init asks"
        );
    }

    #[test]
    fn answers_without_the_attestation_are_the_researchers_to_fix() {
        let example: serde_json::Value = serde_json::from_str(crate::answers::EXAMPLE).unwrap();
        let mut missing = example.clone();
        missing.as_object_mut().unwrap().remove("attested");
        let mut cases = vec![missing];
        for value in [json!(false), json!(null), json!("no"), json!(1)] {
            let mut refused = example.clone();
            refused["attested"] = value;
            cases.push(refused);
        }
        for answers in cases {
            let bytes = answers.to_string();
            let err = CliError::Answers(AnswersSource::Stdin.read(bytes.as_bytes()).unwrap_err());
            assert_eq!(err.code(), "answers_invalid");
            assert_eq!(err.next(), crate::next::ATTEST, "{err}");
        }
        let other = AnswersSource::Stdin.read(&b"{}"[..]).unwrap_err();
        assert_ne!(CliError::Answers(other).next(), crate::next::ATTEST);
    }

    #[tokio::test]
    async fn answers_come_from_stdin_with_a_dash() {
        let mut folder = Folder::new();
        let hub = hub();
        let source = AnswersSource::from_arg("-".into());

        folder
            .init(
                &hub,
                &Script::without_terminal(),
                Some(source),
                false,
                ANSWERS,
            )
            .await
            .unwrap();

        assert!(folder.toml().exists());
    }

    #[tokio::test]
    async fn bad_answers_name_the_line_and_write_nothing() {
        let mut folder = Folder::new();
        let hub = hub();
        let bad = ANSWERS.replace("\"license\"", "\"licence\"");

        let err = folder
            .init(
                &hub,
                &Script::without_terminal(),
                Some(AnswersSource::Stdin),
                false,
                &bad,
            )
            .await
            .unwrap_err();

        let CliError::Answers(err) = &err else {
            panic!("{err:?}");
        };
        assert_eq!(err.code(), "answers_invalid");
        let message = err.to_string();
        assert!(message.contains("unknown field `licence`"), "{message}");
        assert!(message.contains("line 3"), "{message}");
        assert!(hub.calls().is_empty());
        assert!(!folder.toml().exists());
    }

    #[tokio::test]
    async fn without_a_terminal_or_answers_it_stops_before_hub() {
        let mut folder = Folder::new();
        let hub = FakeHub::default();

        let err = folder
            .init(&hub, &Script::without_terminal(), None, false, "")
            .await
            .unwrap_err();

        assert!(matches!(err, CliError::NotATerminal), "{err:?}");
        assert_eq!(
            err.to_string(),
            "There's no terminal to ask the questions on (not_a_terminal)."
        );
        assert!(err.next().step.contains("valency init --help"), "{err}");
        assert!(hub.calls().is_empty());
    }

    #[tokio::test]
    async fn a_token_that_cant_submit_stops_with_the_fix() {
        let mut folder = Folder::new();
        let hub = FakeHub::default().whoami_replies([Ok(fake::whoami(false))]);

        let err = folder
            .init(
                &hub,
                &Script::without_terminal(),
                Some(AnswersSource::Stdin),
                false,
                ANSWERS,
            )
            .await
            .unwrap_err();

        assert!(matches!(err, CliError::TokenCannotSubmit { .. }), "{err:?}");
        assert_eq!(
            err.to_string(),
            "VALENCY_TOKEN can't submit papers (token_permission)."
        );
        let hinted = CliError::TokenCannotSubmit {
            hint: Some("tok_AbCd…Qex8".into()),
        };
        assert_eq!(
            hinted.to_string(),
            "VALENCY_TOKEN (tok_AbCd…Qex8) can't submit papers (token_permission)."
        );
        assert!(
            err.next().step.starts_with("Turn on \"Submit papers\""),
            "{err}"
        );
        assert_eq!(hub.calls(), [Call::WhoAmI]);
    }

    #[tokio::test]
    async fn hubs_field_errors_print_and_nothing_is_written() {
        let mut folder = Folder::new();
        let body = json!({ "error": {
            "code": "answers_invalid",
            "message": "Some answers need fixing. Each error names the field.",
            "errors": [{ "path": "authors[1].email", "code": "missing",
                         "message": "Co-authors need an email." }],
        }});
        let refused = fake::api_error_body(422, body);
        let hub = FakeHub::default()
            .whoami_replies([Ok(fake::whoami(true))])
            .check_replies([Err(refused)]);

        let err = folder
            .init(
                &hub,
                &Script::without_terminal(),
                Some(AnswersSource::Stdin),
                false,
                ANSWERS,
            )
            .await
            .unwrap_err();

        assert_eq!(
            err.to_string(),
            "Some answers need fixing. Each error names the field (answers_invalid).\n  \
             authors[1].email: Co-authors need an email (missing)."
        );
        assert!(!folder.toml().exists());
        assert!(folder.book_names().is_empty());
    }

    #[tokio::test]
    async fn a_book_that_cant_be_written_doesnt_undo_valency_toml() {
        let mut folder = Folder::new();
        let blocked = folder.dir.path().join("blocked");
        folder.book = blocked.join("authors.json");
        let book = AuthorsBook::open_at(folder.book.clone());
        fs::write(&blocked, "a file where the book's folder goes").unwrap();
        let ui = Script::without_terminal();

        let options = Options {
            answers: Some(AnswersSource::Stdin),
            yes: false,
            json: false,
            dir: None,
        };
        let ready = prepare(&folder.root(), &ui, &options, ANSWERS.as_bytes())
            .unwrap()
            .unwrap();
        init(&hub(), &folder.root(), &ui, book, ready, false, None)
            .await
            .unwrap();

        assert!(folder.toml().exists());
        let transcript = ui.transcript();
        assert!(
            transcript[1].starts_with(
                "Couldn't add these authors to your author book (authors_book_failed): "
            ),
            "{transcript:?}"
        );
        assert_eq!(
            transcript[2],
            "Wrote valency.toml. Check it, then run valency submit."
        );
    }

    #[tokio::test]
    async fn an_unreadable_book_is_skipped_and_left_alone() {
        let mut folder = Folder::new();
        fs::write(&folder.book, "{not json").unwrap();
        let ui = Script::without_terminal();

        folder
            .init(&hub(), &ui, Some(AnswersSource::Stdin), false, ANSWERS)
            .await
            .unwrap();

        assert!(folder.toml().exists());
        assert_eq!(fs::read_to_string(&folder.book).unwrap(), "{not json");
        assert!(
            ui.transcript()[1].starts_with("Couldn't read your author book (authors_book_failed)"),
            "{:?}",
            ui.transcript()
        );
    }

    #[tokio::test]
    async fn a_hub_table_in_the_answers_is_kept_when_there_is_no_file() {
        let mut folder = Folder::new();
        let hub = hub();
        let answers = ANSWERS.replace(
            "\"attested\": true",
            "\"attested\": true, \"hub\": { \"work\": \"00000000-0000-0000-0000-000000000b6f\" }",
        );

        folder
            .init(
                &hub,
                &Script::without_terminal(),
                Some(AnswersSource::Stdin),
                false,
                &answers,
            )
            .await
            .unwrap();

        assert_eq!(hub.calls()[1], Call::Check(Some(fake::WORK)));
        let written = valency_toml::read(&folder.toml()).unwrap();
        assert!(written.hub.unwrap().work.is_some());
    }

    #[tokio::test]
    async fn a_hub_work_that_isnt_an_id_stops_before_the_check() {
        let mut folder = Folder::new();
        fs::write(folder.toml(), "[hub]\nwork = \"0b6f\"\n").unwrap();
        let hub = hub();

        let err = folder
            .init(
                &hub,
                &Script::without_terminal(),
                Some(AnswersSource::Stdin),
                true,
                ANSWERS,
            )
            .await
            .unwrap_err();

        assert!(matches!(err, CliError::ValencyToml(_)), "{err:?}");
        assert!(
            err.to_string().ends_with("(valency_toml_invalid)."),
            "{err}"
        );
        assert!(hub.calls().is_empty());
    }

    const EXISTING: &str = "license = \"MIT\"\n\n[hub]\nsubmission = \"00000000-0000-0000-0000-000000007c1e\"\n\
                            work = \"00000000-0000-0000-0000-000000000b6f\"\n";

    #[tokio::test]
    async fn a_malformed_existing_file_is_kept_without_yes() {
        let mut folder = Folder::new();
        fs::write(folder.toml(), "license = \n").unwrap();
        let err = folder
            .init(
                &FakeHub::default(),
                &Script::without_terminal(),
                Some(AnswersSource::Stdin),
                false,
                ANSWERS,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, CliError::ValencyTomlExists), "{err:?}");
    }

    #[tokio::test]
    async fn an_existing_file_is_kept_without_yes() {
        let mut folder = Folder::new();
        fs::write(folder.toml(), EXISTING).unwrap();
        let hub = FakeHub::default();

        let err = folder
            .init(
                &hub,
                &Script::without_terminal(),
                Some(AnswersSource::Stdin),
                false,
                ANSWERS,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, CliError::ValencyTomlExists), "{err:?}");

        let ui = Script::new([("valency.toml already exists", No)]);
        folder
            .init(&hub, &ui, Some(AnswersSource::Stdin), false, ANSWERS)
            .await
            .unwrap();

        assert_eq!(fs::read_to_string(folder.toml()).unwrap(), EXISTING);
        assert!(hub.calls().is_empty());
    }

    #[tokio::test]
    async fn replacing_the_file_keeps_its_hub_table_and_checks_as_a_new_version() {
        let mut folder = Folder::new();
        fs::write(folder.toml(), EXISTING).unwrap();
        let hub = hub();

        folder
            .init(
                &hub,
                &Script::without_terminal(),
                Some(AnswersSource::Stdin),
                true,
                ANSWERS,
            )
            .await
            .unwrap();

        let written = valency_toml::read(&folder.toml()).unwrap();
        let hub_table = written.hub.unwrap();
        assert_eq!(hub_table.submission, Some(fake::SUBMISSION.0));
        assert_eq!(hub.calls()[1], Call::Check(Some(fake::WORK)));
    }

    fn terminal_hub() -> FakeHub {
        let mut me = fake::whoami(true);
        me.hub_origin = "https://hub.staging.valency.io".into();
        FakeHub::default()
            .whoami_replies([Ok(me)])
            .reference_replies([Ok(fake::reference())])
            .draft_authors_replies([Ok(AuthorDraft {
                main_file: Some("main.tex".into()),
                authors: vec![DraftAuthor {
                    name: "Ada Lovelace".into(),
                    email: None,
                    orcid: None,
                    affiliations: vec!["University of London".into()],
                }],
            })])
    }

    fn interview_replies() -> Vec<(&'static str, crate::ui::fake::Reply)> {
        vec![
            ("License", Pick("CC BY")),
            ("Has this paper", No),
            ("Valency review and DOI", Enter),
            ("Primary field", Pick("Oceanography")),
            ("Topics", Picks(vec![])),
            ("Tags", Type("")),
            ("AI contributors", Pick("None")),
            ("Do you have code", Pick("No")),
            ("Author 1 of 1", Pick("Keep")),
            ("Add another author?", Pick("No")),
            ("I am an author", Yes),
        ]
    }

    fn interview() -> Script {
        Script::new(interview_replies())
    }

    fn saved_interview() -> Script {
        let mut replies = interview_replies();
        replies.retain(|(question, _)| !question.starts_with("Add another author"));
        for reply in &mut replies {
            if reply.0.starts_with("Author 1") {
                *reply = ("Authors from valency.toml", Pick("Confirm author list"));
            }
        }
        Script::new(replies)
    }

    #[tokio::test]
    async fn on_a_terminal_it_drafts_authors_and_asks_the_questions() {
        let mut folder = Folder::new();
        fs::write(folder.root().join("main.tex"), ROOT_TEX).unwrap();
        let hub = terminal_hub().check_replies([Ok(())]);
        let ui = interview();

        folder.init(&hub, &ui, None, false, "").await.unwrap();

        let transcript = ui.transcript();
        assert!(transcript[0].contains("Connected · Valency Hub · staging"));
        assert!(transcript[1].contains("Found your manuscript: main.tex"));
        assert!(
            transcript
                .iter()
                .any(|s| s == "Found 1 author in main.tex.")
        );
        assert!(transcript.join("\n").contains("Manuscript   main.tex"));
        let written = valency_toml::read(&folder.toml()).unwrap();
        assert_eq!(written.license.0, "CC-BY-4.0");
        assert_eq!(folder.book_names(), ["Ada"]);
    }

    const ROOT_TEX: &str = "\\documentclass{article}\\author{Ada Lovelace}\\begin{document}";

    #[tokio::test]
    async fn reinit_enter_keeps_the_saved_pdf_and_its_upload_mode() {
        for (pdf, with_tex) in [
            ("paper.pdf", true),
            ("drafts/paper.pdf", true),
            ("paper.pdf", false),
        ] {
            let mut folder = Folder::new();
            fs::create_dir(folder.root().join("drafts")).unwrap();
            fs::write(folder.root().join(pdf), "%PDF").unwrap();
            fs::write(folder.root().join(".hubignore"), "drafts/\n").unwrap();
            let mut replies = Vec::new();
            if with_tex {
                fs::write(folder.root().join("main.tex"), ROOT_TEX).unwrap();
                replies.push(("Which file is the paper?", crate::ui::fake::Reply::Enter));
            }
            fs::write(folder.toml(), format!("pdf = \"./{pdf}\"\n")).unwrap();
            replies.extend(interview_replies());
            let ui = Script::new(replies);
            folder
                .init(&terminal_hub().check_replies([Ok(())]), &ui, None, true, "")
                .await
                .unwrap();
            assert_eq!(
                valency_toml::read(&folder.toml()).unwrap().pdf.as_deref(),
                Some(pdf)
            );
        }
    }

    #[tokio::test]
    async fn reinit_enter_keeps_the_saved_review_choice() {
        let mut folder = Folder::new();
        fs::write(folder.root().join("main.tex"), ROOT_TEX).unwrap();
        fs::write(folder.toml(), "review_choice = \"neither\"\n").unwrap();

        folder
            .init(
                &terminal_hub().check_replies([Ok(())]),
                &interview(),
                None,
                true,
                "",
            )
            .await
            .unwrap();

        assert_eq!(
            valency_toml::read(&folder.toml()).unwrap().review_choice,
            Some(crate::answers::ReviewChoice::Neither)
        );
    }

    #[tokio::test]
    async fn reinit_names_a_missing_manuscript_and_asks_even_for_a_single_replacement() {
        let mut folder = Folder::new();
        fs::write(folder.toml(), "pdf = \"old.pdf\"\n").unwrap();
        fs::write(folder.root().join("new.pdf"), "%PDF").unwrap();
        let mut replies = vec![("Which file is the paper?", Pick("new.pdf"))];
        replies.extend(interview_replies());
        let ui = Script::new(replies);
        folder
            .init(&terminal_hub().check_replies([Ok(())]), &ui, None, true, "")
            .await
            .unwrap();
        assert!(ui.transcript().join("\n").contains("old.pdf"));
        assert_eq!(
            valency_toml::read(&folder.toml()).unwrap().pdf.as_deref(),
            Some("new.pdf")
        );
    }

    #[tokio::test]
    async fn reinit_keeps_the_old_file_if_no_manuscript_can_replace_it() {
        let mut folder = Folder::new();
        let original = "tex = \"missing.tex\"\n";
        fs::write(folder.toml(), original).unwrap();
        let err = folder
            .init(&terminal_hub(), &Script::new([]), None, true, "")
            .await
            .unwrap_err();
        assert_eq!(err.code(), "paper_file_invalid");
        assert!(err.to_string().contains("missing.tex"));
        assert_eq!(fs::read_to_string(folder.toml()).unwrap(), original);
    }

    #[tokio::test]
    async fn a_main_file_and_its_pdf_ask_which_is_the_paper_and_record_it() {
        let mut folder = Folder::new();
        fs::write(folder.root().join("main.tex"), ROOT_TEX).unwrap();
        fs::write(folder.root().join("main.pdf"), "%PDF").unwrap();
        let hub = terminal_hub().check_replies([Ok(())]);
        let mut replies = vec![("Which file is the paper?", Pick("main.pdf"))];
        replies.extend(interview_replies());
        let ui = Script::new(replies);

        folder.init(&hub, &ui, None, false, "").await.unwrap();

        let text = ui.transcript().join("\n");
        assert!(text.contains("Found your manuscript: main.pdf"), "{text}");
        assert!(text.contains("Manuscript   main.pdf"), "{text}");
        assert_eq!(drafted_from(&hub), [["main.tex"]], "the PDF built from it");
        let written = valency_toml::read(&folder.toml()).unwrap();
        assert_eq!(
            (written.pdf.as_deref(), written.tex.as_deref()),
            (Some("main.pdf"), None)
        );
    }

    #[tokio::test]
    async fn a_lone_pdf_is_named_as_the_paper_and_left_for_hub_to_read() {
        let mut folder = Folder::new();
        fs::write(folder.root().join("arxiv__2609.10678.pdf"), "%PDF").unwrap();
        let hub = terminal_hub().check_replies([Ok(())]);
        let ui = interview();

        folder.init(&hub, &ui, None, false, "").await.unwrap();

        let transcript = ui.transcript().join("\n");
        let before_license = transcript.split_once("? License").unwrap().0;
        assert!(
            !transcript.contains("Hub will read this as"),
            "{transcript}"
        );
        assert!(
            before_license.contains("Valency Hub · staging"),
            "{before_license}"
        );
        assert!(
            before_license.contains("Found your manuscript: arxiv__2609.10678.pdf"),
            "{before_license}"
        );
        let (before_byline, after_byline) = transcript.split_once(prompts::PDF_AUTHORS).unwrap();
        assert!(
            before_byline.contains("? Do you have code"),
            "{before_byline}"
        );
        assert!(after_byline.contains("? Author 1 of 1"), "{after_byline}");
        let summary = [
            "Saved your answers to valency.toml",
            "",
            "Manuscript   arxiv__2609.10678.pdf",
            "Destination  Valency Hub · staging",
            "",
            "To upload the PDF and create a private draft, run",
            "  valency submit",
            "",
            "To preview which files will be sent, run",
            "  valency submit --dry-run",
        ]
        .join("\n");
        assert!(transcript.ends_with(&summary), "{transcript}");
        let written = valency_toml::read(&folder.toml()).unwrap();
        assert_eq!((written.pdf, written.tex), (None, None));
    }

    #[tokio::test]
    async fn a_saved_byline_keeps_the_pdf_visible_and_the_commands_target_its_folder() {
        let folder = Folder::new();
        fs::write(folder.root().join("paper.pdf"), "%PDF").unwrap();
        let answers: Answers = serde_json::from_str(ANSWERS).unwrap();
        valency_toml::write_new(&folder.toml(), &answers).unwrap();
        let ui = saved_interview();
        let options = Options {
            answers: None,
            yes: true,
            json: false,
            dir: Some("My Papers".into()),
        };
        let ready = prepare(&folder.root(), &ui, &options, io::empty())
            .unwrap()
            .unwrap();
        let hub = terminal_hub().check_replies([Ok(())]);
        init(
            &hub,
            &folder.root(),
            &ui,
            AuthorsBook::open_at(folder.book.clone()),
            ready,
            false,
            None,
        )
        .await
        .unwrap();

        let transcript = ui.transcript().join("\n");
        assert!(
            transcript.contains("Found your manuscript: paper.pdf"),
            "{transcript}"
        );
        assert!(
            transcript.contains("Loaded 2 authors from valency.toml."),
            "{transcript}"
        );
        assert!(
            !transcript.contains("starts with your account name"),
            "{transcript}"
        );
        assert!(
            transcript.contains("Manuscript   paper.pdf"),
            "{transcript}"
        );
        assert!(
            transcript.contains("\n  valency submit \"My Papers\"\n"),
            "{transcript}"
        );
        assert!(
            transcript.ends_with("valency submit --dry-run \"My Papers\""),
            "{transcript}"
        );
    }

    #[tokio::test]
    async fn a_chosen_main_file_is_the_only_one_drafted_from() {
        let mut folder = Folder::new();
        fs::write(folder.root().join("main.tex"), ROOT_TEX).unwrap();
        fs::create_dir(folder.root().join("thesis")).unwrap();
        fs::write(folder.root().join("thesis/thesis.tex"), ROOT_TEX).unwrap();
        let hub = terminal_hub().check_replies([Ok(())]);
        let mut replies = vec![("Which file is the paper?", Pick("thesis/thesis.tex"))];
        replies.extend(interview_replies());
        let ui = Script::new(replies);

        folder.init(&hub, &ui, None, false, "").await.unwrap();

        let drafted: Vec<_> = hub
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::DraftAuthors(tex) => {
                    Some(tex.into_iter().map(|t| t.path).collect::<Vec<_>>())
                }
                _ => None,
            })
            .collect();
        assert_eq!(drafted, [["thesis/thesis.tex"]]);
        let written = valency_toml::read(&folder.toml()).unwrap();
        assert_eq!(written.tex.as_deref(), Some("thesis/thesis.tex"));
        let text = fs::read_to_string(folder.toml()).unwrap();
        assert!(
            text.contains("schema_version = 1\ntex = \"thesis/thesis.tex\"\n"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn answers_naming_the_paper_are_checked_against_the_folder_before_hub() {
        let mut folder = Folder::new();
        fs::write(folder.root().join("main.tex"), ROOT_TEX).unwrap();
        let with = |tex: &str| {
            ANSWERS.replacen(
                "\"schema_version\": 1,",
                &format!("\"schema_version\": 1, \"tex\": \"{tex}\","),
                1,
            )
        };

        let hub = hub();
        folder
            .init(
                &hub,
                &Script::without_terminal(),
                Some(AnswersSource::Stdin),
                false,
                &with("./main.tex"),
            )
            .await
            .unwrap();
        let written = valency_toml::read(&folder.toml()).unwrap();
        assert_eq!(written.tex.as_deref(), Some("main.tex"));

        let untouched = FakeHub::default();
        let err = folder
            .init(
                &untouched,
                &Script::without_terminal(),
                Some(AnswersSource::Stdin),
                true,
                &with("missing.tex"),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), "paper_file_invalid");
        assert!(untouched.calls().is_empty());
        assert_eq!(
            valency_toml::read(&folder.toml()).unwrap().tex.as_deref(),
            Some("main.tex")
        );
    }

    #[tokio::test]
    async fn a_refused_interview_is_saved_for_answers() {
        let mut folder = Folder::new();
        fs::write(folder.root().join("main.tex"), "\\author{Ada Lovelace}").unwrap();
        let git = std::process::Command::new("git")
            .current_dir(folder.root())
            .args(["init", "--quiet"])
            .status()
            .unwrap();
        assert!(git.success());
        let refused = fake::api_error_body(
            422,
            json!({ "error": { "code": "answers_invalid", "message": "Some answers need fixing." } }),
        );
        let hub = terminal_hub().check_replies([Err(refused), Ok(())]);
        let ui = interview();

        assert!(folder.init(&hub, &ui, None, false, "").await.is_err());

        assert!(!folder.toml().exists());
        assert_eq!(
            fs::read_to_string(folder.root().join(".gitignore")).unwrap(),
            "# Holds author emails\n.valency-answers.json\n"
        );
        let saved = folder.root().join(".valency-answers.json");
        assert!(
            ui.transcript().contains(
                &"Saved your answers in .valency-answers.json. To fix what Hub names without \
              answering every question again, edit that file, then run: \
              valency init --answers .valency-answers.json"
                    .to_owned()
            )
        );
        folder
            .init(
                &hub,
                &Script::without_terminal(),
                Some(AnswersSource::File(saved)),
                false,
                "",
            )
            .await
            .unwrap();
        assert_eq!(
            valency_toml::read(&folder.toml()).unwrap().license.0,
            "CC-BY-4.0"
        );
        assert!(!folder.root().join(".valency-answers.json").exists());
    }

    #[tokio::test]
    async fn a_second_refusal_saves_beside_the_first_and_neither_is_packed() {
        let mut folder = Folder::new();
        fs::write(folder.root().join("main.tex"), "\\author{Ada Lovelace}").unwrap();
        fs::write(folder.root().join(".valency-answers.json"), "kept").unwrap();
        let refused = fake::api_error(422, "answers_invalid");
        let hub = terminal_hub().check_replies([Err(refused)]);

        assert!(
            folder
                .init(&hub, &interview(), None, false, "")
                .await
                .is_err()
        );

        let root = folder.root();
        assert_eq!(
            fs::read_to_string(root.join(".valency-answers.json")).unwrap(),
            "kept"
        );
        assert!(root.join(".valency-answers-2.json").exists());
        let listing = archive::list(&root, Limits::HUB).unwrap();
        let packed: Vec<_> = listing.files().map(|(name, _)| name.to_owned()).collect();
        assert_eq!(packed, ["main.tex"]);
    }

    #[tokio::test]
    async fn answers_from_elsewhere_leave_a_saved_interview_alone() {
        let mut folder = Folder::new();
        let saved = folder.root().join(".valency-answers.json");
        fs::write(&saved, "{}").unwrap();

        folder
            .init(
                &hub(),
                &Script::without_terminal(),
                Some(AnswersSource::Stdin),
                false,
                ANSWERS,
            )
            .await
            .unwrap();

        assert!(saved.exists());
    }

    #[tokio::test]
    async fn an_answers_file_inside_the_paper_is_named_as_one_submit_would_send() {
        let mut folder = Folder::new();
        let file = folder.root().join("answers.json");
        fs::write(&file, ANSWERS).unwrap();
        let ui = Script::without_terminal();

        folder
            .init(
                &hub(),
                &ui,
                Some(AnswersSource::File(file.clone())),
                false,
                "",
            )
            .await
            .unwrap();

        assert!(
            ui.transcript()[0].ends_with(
                "answers.json is in the paper's folder, so valency submit would send it with \
                 the paper. Move it out of the folder or add it to .hubignore."
            ),
            "{:?}",
            ui.transcript()
        );
    }

    async fn offered(folder: &mut Folder, ui: &Script, installs: &std::cell::Cell<u32>) {
        fs::write(folder.root().join("paper.pdf"), "%PDF").unwrap();
        let options = Options {
            answers: None,
            yes: true,
            json: false,
            dir: None,
        };
        let ready = prepare(&folder.root(), ui, &options, "".as_bytes())
            .unwrap()
            .unwrap();
        let book = AuthorsBook::open_at(folder.book.clone());
        let install = || {
            installs.set(installs.get() + 1);
            ui.say("Installed the Valency skills for your agents: .agents/skills/valency");
            Ok(())
        };
        let hub = terminal_hub().check_replies([Ok(())]);
        init(&hub, &folder.root(), ui, book, ready, false, Some(&install))
            .await
            .unwrap();
        // Installed, declined, stopped or never offered: both commands stay on screen.
        let transcript = ui.transcript();
        let last = transcript.last().unwrap();
        assert!(last.contains("\n  valency submit\n"), "{last}");
        assert!(last.ends_with("  valency submit --dry-run"), "{last}");
    }

    fn interview_then(last: (&'static str, crate::ui::fake::Reply)) -> Script {
        let mut replies = interview_replies();
        replies.push(last);
        Script::new(replies)
    }

    #[tokio::test]
    async fn the_skill_install_is_offered_once() {
        let mut folder = Folder::new();
        let installs = std::cell::Cell::new(0);

        offered(
            &mut folder,
            &interview_then(("Install the Valency skills", Yes)),
            &installs,
        )
        .await;
        assert_eq!(installs.get(), 1);
        assert_eq!(
            fs::read_to_string(folder.dir.path().join("skill-offered")).unwrap(),
            "yes\n"
        );

        offered(&mut folder, &saved_interview(), &installs).await;
        assert_eq!(installs.get(), 1);
    }

    #[tokio::test]
    async fn a_failed_install_says_how_to_install_later() {
        let folder = Folder::new();
        let ui = interview_then(("Install the Valency skills", Yes));
        let options = Options {
            answers: None,
            yes: true,
            json: false,
            dir: None,
        };
        let ready = prepare(&folder.root(), &ui, &options, "".as_bytes())
            .unwrap()
            .unwrap();
        let book = AuthorsBook::open_at(folder.book.clone());
        let install = || {
            Err(CliError::SkillInstall {
                path: ".claude/skills/valency".into(),
                source: io::Error::other("a file is in the way"),
            })
        };
        let hub = terminal_hub().check_replies([Ok(())]);
        init(
            &hub,
            &folder.root(),
            &ui,
            book,
            ready,
            false,
            Some(&install),
        )
        .await
        .unwrap();

        let said = ui.transcript().join("\n");
        assert!(said.contains("(skill_install_failed)"), "{said}");
        assert!(said.contains("then run valency skill install."), "{said}");
        assert!(
            ui.transcript()
                .last()
                .unwrap()
                .ends_with("  valency submit --dry-run")
        );
    }

    #[tokio::test]
    async fn no_to_the_skill_is_remembered_and_answers_never_ask() {
        let mut folder = Folder::new();
        let installs = std::cell::Cell::new(0);

        offered(
            &mut folder,
            &interview_then(("Install the Valency skills", No)),
            &installs,
        )
        .await;
        offered(&mut folder, &saved_interview(), &installs).await;
        assert_eq!(installs.get(), 0);

        let fresh = Folder::new();
        let options = Options {
            answers: Some(AnswersSource::Stdin),
            yes: false,
            json: false,
            dir: None,
        };
        let ui = Script::new([]);
        let ready = prepare(&fresh.root(), &ui, &options, ANSWERS.as_bytes())
            .unwrap()
            .unwrap();
        let book = AuthorsBook::open_at(fresh.book.clone());
        let install = || -> Result<(), CliError> { panic!("never offered with --answers") };
        init(
            &hub(),
            &fresh.root(),
            &ui,
            book,
            ready,
            false,
            Some(&install),
        )
        .await
        .unwrap();
        assert!(!fresh.dir.path().join("skill-offered").exists());
    }

    #[tokio::test]
    async fn stopping_at_the_skill_offer_keeps_valency_toml_and_asks_next_time() {
        let mut folder = Folder::new();
        let installs = std::cell::Cell::new(0);

        offered(
            &mut folder,
            &interview_then(("Install the Valency skills", Cancel)),
            &installs,
        )
        .await;

        assert!(folder.toml().exists());
        assert!(!folder.dir.path().join("skill-offered").exists());
    }

    #[tokio::test]
    async fn a_folder_with_the_skill_isnt_offered_it() {
        let mut folder = Folder::new();
        fs::create_dir_all(folder.root().join(".claude/skills/valency")).unwrap();
        let installs = std::cell::Cell::new(0);

        offered(&mut folder, &interview(), &installs).await;

        assert_eq!(installs.get(), 0);
        assert!(!folder.dir.path().join("skill-offered").exists());
    }

    #[test]
    fn the_submit_hint_says_what_submit_will_do_with_the_hub_table() {
        let id = Some(uuid::Uuid::nil());
        let hint = |submission, work| linked_hint(&HubPointer { submission, work });
        assert_eq!(hint(None, None), None);
        assert_eq!(hint(id, None), Some("To continue this submission, run"));
        assert_eq!(hint(id, id), Some("To continue this submission, run"));
        assert_eq!(
            hint(None, id),
            Some("To send these files as a new version of your paper on Hub, run")
        );
    }

    #[test]
    fn destination_uses_the_connected_hubs_public_origin() {
        for (origin, label) in [
            ("https://hub.valency.io/", "Valency Hub · production"),
            ("https://hub.staging.valency.io", "Valency Hub · staging"),
            ("http://localhost:8123", "http://localhost:8123"),
            ("https://example.org/lab", "https://example.org"),
            ("", "Valency Hub"),
        ] {
            assert_eq!(destination(origin), label);
        }
    }

    #[test]
    fn a_folder_name_stays_one_literal_argument_in_the_suggested_commands() {
        assert_eq!(
            shell_arg("Ada's paper".into()),
            if cfg!(windows) {
                "'Ada''s paper'"
            } else {
                r"'Ada'\''s paper'"
            }
        );
        assert_eq!(shell_arg("Draft (final)".into()), "'Draft (final)'");
        assert_eq!(shell_arg("-draft".into()), "./-draft");
        assert_eq!(shell_arg("Budget $5".into()), "'Budget $5'");
    }

    #[test]
    fn a_saved_interview_names_the_command_to_run_from_where_valency_started() {
        let answers: Answers =
            toml::from_str(include_str!("../../tests/fixtures/answers/example.toml")).unwrap();
        for (dir, again) in [
            (
                None,
                "valency init --answers .valency-answers.json".to_owned(),
            ),
            (
                Some(Path::new("works/ice-trends")),
                "valency init --answers works/ice-trends/.valency-answers.json works/ice-trends"
                    .to_owned(),
            ),
            (
                Some(Path::new("My Papers")),
                format!(
                    "valency init --answers \"{}\" \"My Papers\"",
                    Path::new("My Papers")
                        .join(".valency-answers.json")
                        .display()
                ),
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let ui = Script::new([]);

            save_interview(&ui, root.path(), &answers, dir);

            let said = ui.lines.borrow().join("\n");
            assert!(said.ends_with(&again), "{said}");
        }
    }

    fn drafted_from(hub: &FakeHub) -> Vec<Vec<String>> {
        hub.calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::DraftAuthors(tex) => Some(tex.into_iter().map(|t| t.path).collect()),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn a_built_pdf_is_proposed_first_and_the_byline_still_comes_from_the_latex() {
        let mut folder = Folder::new();
        fs::write(folder.root().join("main.tex"), ROOT_TEX).unwrap();
        fs::create_dir(folder.root().join("build")).unwrap();
        fs::write(folder.root().join("build/main.pdf"), "%PDF").unwrap();
        fs::write(folder.root().join(".gitignore"), "build/\n").unwrap();
        let hub = terminal_hub().check_replies([Ok(())]);
        let mut replies = vec![("Which file is the paper?", Enter)];
        replies.extend(interview_replies());
        let ui = Script::new(replies);

        folder.init(&hub, &ui, None, false, "").await.unwrap();

        let lines = ui.transcript();
        let asked = lines
            .iter()
            .position(|l| l == "? Which file is the paper?")
            .expect("asked");
        assert!(
            lines[asked + 1].contains("Prefer submitting PDFs over LaTeX files where possible."),
            "{lines:?}"
        );
        assert_eq!(lines[asked + 2], "> build/main.pdf: this PDF alone");
        let text = lines.join("\n");
        assert!(text.contains("Found 1 author in main.tex."), "{text}");
        assert!(!text.contains(prompts::PDF_AUTHORS), "{text}");
        assert_eq!(drafted_from(&hub), [["main.tex"]]);
        let written = valency_toml::read(&folder.toml()).unwrap();
        assert_eq!(
            (written.pdf.as_deref(), written.tex.as_deref()),
            (Some("build/main.pdf"), None)
        );
    }

    #[tokio::test]
    async fn the_researcher_can_choose_the_latex_over_the_proposed_pdf() {
        let mut folder = Folder::new();
        fs::write(folder.root().join("main.tex"), ROOT_TEX).unwrap();
        fs::create_dir(folder.root().join("out")).unwrap();
        fs::write(folder.root().join("out/main.pdf"), "%PDF").unwrap();
        let hub = terminal_hub().check_replies([Ok(())]);
        let mut replies = vec![("Which file is the paper?", Pick("main.tex"))];
        replies.extend(interview_replies());
        let ui = Script::new(replies);

        folder.init(&hub, &ui, None, false, "").await.unwrap();

        let written = valency_toml::read(&folder.toml()).unwrap();
        assert_eq!(
            (written.pdf.as_deref(), written.tex.as_deref()),
            (None, Some("main.tex"))
        );
    }

    #[tokio::test]
    async fn reinit_keeps_stale_pdf() {
        let mut folder = Folder::new();
        fs::write(folder.root().join("main.tex"), ROOT_TEX).unwrap();
        fs::write(folder.toml(), "stale_pdf = \"use_latex\"\n").unwrap();

        folder
            .init(
                &terminal_hub().check_replies([Ok(())]),
                &interview(),
                None,
                true,
                "",
            )
            .await
            .unwrap();

        assert_eq!(
            valency_toml::read(&folder.toml()).unwrap().stale_pdf,
            Some(crate::answers::StalePdf::UseLatex)
        );
    }

    #[tokio::test]
    async fn another_file_at_the_paper_question_takes_a_typed_path() {
        let mut folder = Folder::new();
        fs::write(folder.root().join("main.tex"), ROOT_TEX).unwrap();
        fs::write(folder.root().join("main.pdf"), "%PDF").unwrap();
        fs::create_dir(folder.root().join("final")).unwrap();
        fs::write(folder.root().join("final/camera-ready.pdf"), "%PDF").unwrap();
        let hub = terminal_hub().check_replies([Ok(())]);
        let mut replies = vec![
            ("Which file is the paper?", Pick("Another file")),
            ("Path to the paper", Type("final/camera-ready.pdf")),
        ];
        replies.extend(interview_replies());
        let ui = Script::new(replies);

        folder.init(&hub, &ui, None, false, "").await.unwrap();

        let written = valency_toml::read(&folder.toml()).unwrap();
        assert_eq!(written.pdf.as_deref(), Some("final/camera-ready.pdf"));
    }
}
