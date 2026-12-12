use std::cell::{Cell, RefCell};
use std::fmt;
use std::io::{self, BufRead, IsTerminal};
use std::time::Duration;

use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
use inquire::error::InquireError;
use inquire::validator::Validation;
use inquire::{Confirm, Text};

use crate::cli::CliError;
use crate::output::{err, errln};

mod menu;
pub mod roles;
use roles::{RoleAction, RoleChoice};
pub mod theme;

pub trait Ui {
    fn say(&self, line: &str);
    /// Show verified identity in a terminal header; keep the plain transcript for scripts.
    fn connected(&self, email: &str, destination: &str) {
        self.say(&format!("{email} · Connected · {destination}"));
    }
    /// Optional presentation for an operation; plain transcripts need no extra chatter.
    fn activity(&self, _line: &str) {}
    fn section(&self, _number: usize, _title: &str) {}
    fn success(&self, line: &str) {
        self.say(line);
    }
    fn waiting(&self, line: &str);
    fn done_waiting(&self);
    /// A question `--yes` answers. With neither `--yes` nor a terminal: `confirmation_needed`.
    async fn confirm(&self, question: &str) -> Result<bool, CliError>;
    /// Whether the interview's prompts can be asked: stdin and stderr are terminals.
    fn is_terminal(&self) -> bool;
    fn select(
        &self,
        message: &str,
        help: &str,
        options: &[String],
        cursor: usize,
    ) -> Result<usize, PromptError>;
    fn multi_select(
        &self,
        message: &str,
        help: &str,
        options: &[String],
        min: usize,
        max: usize,
    ) -> Result<Vec<usize>, PromptError>;
    /// Role-oriented assignment; non-terminal implementations use ordinary choices.
    fn role_grid(&self, roles: &[RoleChoice], _cursor: usize) -> Result<RoleAction, PromptError> {
        let has_models = roles.iter().any(|role| !role.models.is_empty());
        let mut actions = vec![RoleAction::Assign((0..roles.len()).collect())];
        let mut options = vec!["Apply a model to all roles".to_owned()];
        for (i, role) in roles.iter().enumerate() {
            options.push(format!("{}: {}", role.label, role.models.join(", ")));
            actions.push(RoleAction::Assign(vec![i]));
            if !role.models.is_empty() {
                options.push(format!("Remove model from {}", role.label));
                actions.push(RoleAction::Remove(i));
            }
        }
        options.push(
            if has_models {
                "Continue"
            } else {
                "None of my tools were AI."
            }
            .to_owned(),
        );
        actions.push(if has_models {
            RoleAction::Done
        } else {
            RoleAction::None
        });
        let picked = self.select(
            "AI contributors",
            "Assign models to the CRediT roles they helped with.",
            &options,
            options.len() - 1,
        )?;
        Ok(actions.remove(picked))
    }
    fn text<C>(
        &self,
        message: &str,
        help: &str,
        initial: &str,
        check: C,
    ) -> Result<String, PromptError>
    where
        C: Fn(&str) -> Result<(), String> + Clone + 'static;
    /// A yes or no that only the researcher answers, never `--yes`.
    fn yes_no(&self, message: &str, help: &str, default: bool) -> Result<bool, PromptError>;
    /// A yes or no asked after `valency.toml` is written, defaulting to no: Esc is `Cancelled`,
    /// not the interview's "Stop without writing valency.toml?".
    fn offer(&self, message: &str, help: &str) -> Result<bool, PromptError>;
    /// From now on, Esc at a prompt is `Cancelled` at once, without the interview's stop
    /// question: `submit` asks after `valency.toml` is written, and Esc there leaves the answer.
    fn esc_cancels(&self) {}
    /// Several lines of text, ended by `.send` on a line of its own (`Some`) or `.cancel`
    /// (`None`). `..send` and `..cancel` enter those lines with one dot. End of input sends what
    /// was typed, or cancels when nothing was.
    async fn compose(&self, message: &str, help: &str) -> Result<Option<String>, PromptError>;
}

/// The composer's reading, apart from the terminal: lines up to a control line or the end.
pub fn read_composed(mut input: impl BufRead, prompt: impl Fn()) -> io::Result<Option<String>> {
    let mut lines: Vec<String> = Vec::new();
    loop {
        prompt();
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok((!lines.is_empty()).then(|| lines.join("\n")));
        }
        let bare = line.trim_end_matches(['\n', '\r']);
        match bare {
            ".send" => return Ok(Some(lines.join("\n"))),
            ".cancel" => return Ok(None),
            "..send" | "..cancel" => lines.push(bare[1..].to_owned()),
            _ => lines.push(bare.to_owned()),
        }
    }
}

#[derive(Debug)]
pub enum PromptError {
    Cancelled,
    Io(io::Error),
}

impl fmt::Display for PromptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PromptError::Cancelled => write!(f, "Stopped. valency.toml wasn't written."),
            PromptError::Io(err) => write!(f, "The prompt failed: {err}"),
        }
    }
}

impl From<InquireError> for PromptError {
    fn from(err: InquireError) -> Self {
        match err {
            InquireError::OperationCanceled | InquireError::OperationInterrupted => {
                PromptError::Cancelled
            }
            InquireError::IO(err) => PromptError::Io(err),
            other => PromptError::Io(io::Error::other(other.to_string())),
        }
    }
}

pub struct Terminal {
    yes: bool,
    can_ask: bool,
    esc_cancels: Cell<bool>,
    spinner: Option<ProgressBar>,
    shown: RefCell<Option<String>>,
    prompt_open: Cell<bool>,
}

impl Terminal {
    pub fn new(yes: bool) -> Self {
        let stderr = std::io::stderr().is_terminal();
        let spinner = theme::interactive_output().then(|| {
            let narrow = Box::new(NarrowStderr(console::Term::buffered_stderr()));
            let target = ProgressDrawTarget::term_like_with_hz(narrow, 20);
            let bar = ProgressBar::with_draw_target(None, target);
            bar.set_style(
                ProgressStyle::with_template(if theme::colors() {
                    "  {spinner:.cyan} {wide_msg} {elapsed:.dim}"
                } else {
                    "  {spinner} {wide_msg} {elapsed}"
                })
                .expect("a valid template")
                .tick_strings(&[".  ", ".. ", "...", " ..", "  .", "   "]),
            );
            bar
        });
        Terminal {
            yes,
            can_ask: std::io::stdin().is_terminal() && stderr,
            esc_cancels: Cell::new(false),
            spinner,
            shown: RefCell::new(None),
            prompt_open: Cell::new(false),
        }
    }

    fn intro(&self, email: &str, destination: &str) {
        self.done_waiting();
        let width = usize::from(console::Term::stderr().size().1.saturating_sub(2));
        let details = [
            format!(
                "{}  {}",
                theme::accent().bold().apply_to("Valency"),
                theme::muted().apply_to(env!("CARGO_PKG_VERSION"))
            ),
            format!("Connected · {destination}"),
            email.to_owned(),
            theme::muted().apply_to(theme::folder()).to_string(),
        ];
        errln!("");
        for detail in details {
            errln!("  {}", console::truncate_str(&detail, width, "…"));
        }
        errln!("");
    }

    fn question(&self, message: &str, description: &str) {
        self.before_prompt();
        errln!("  {}", theme::heading().apply_to(theme::help(message, "")));
        if !description.is_empty() {
            for line in theme::help(description, "").lines() {
                errln!("  {}", theme::muted().apply_to(line.trim_start()));
            }
        }
        errln!("");
    }

    fn before_prompt(&self) {
        self.done_waiting();
        errln!("");
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.done_waiting();
    }
}

/// Stderr, reported narrower than it is. indicatif fills every line it draws out to its target's
/// width, whatever the template, which leaves the cursor at the right margin; `{wide_msg}` only
/// cuts a long message to one line. At the margin, a full-width line pushes the `^C` a
/// terminal echoes at Ctrl-C onto a line of its own, and clearing the spinner then clears that
/// line instead. The spare columns keep the echo on the spinner's line, so both clear together.
#[derive(Debug)]
struct NarrowStderr(console::Term);

/// `^C`, and one column more.
const SPARE_COLUMNS: u16 = 3;

fn narrowed(columns: u16) -> u16 {
    columns.saturating_sub(SPARE_COLUMNS).max(1)
}

impl indicatif::TermLike for NarrowStderr {
    fn width(&self) -> u16 {
        narrowed(self.0.size().1)
    }

    fn height(&self) -> u16 {
        self.0.size().0
    }

    fn move_cursor_up(&self, n: usize) -> std::io::Result<()> {
        self.0.move_cursor_up(n)
    }

    fn move_cursor_down(&self, n: usize) -> std::io::Result<()> {
        self.0.move_cursor_down(n)
    }

    fn move_cursor_right(&self, n: usize) -> std::io::Result<()> {
        self.0.move_cursor_right(n)
    }

    fn move_cursor_left(&self, n: usize) -> std::io::Result<()> {
        self.0.move_cursor_left(n)
    }

    fn write_line(&self, s: &str) -> std::io::Result<()> {
        self.0.write_line(s)
    }

    fn write_str(&self, s: &str) -> std::io::Result<()> {
        self.0.write_str(s)
    }

    fn clear_line(&self) -> std::io::Result<()> {
        self.0.clear_line()
    }

    fn flush(&self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl Ui for Terminal {
    fn connected(&self, email: &str, destination: &str) {
        if self.can_ask && theme::interactive_output() {
            self.intro(email, destination);
        } else {
            self.say(&format!("{email} · Connected · {destination}"));
        }
    }

    fn activity(&self, line: &str) {
        if theme::interactive_output() {
            self.waiting(line);
        }
    }

    fn section(&self, number: usize, title: &str) {
        self.done_waiting();
        if theme::interactive_output() {
            let width = usize::from(console::Term::stderr().size().1.saturating_sub(4)).min(72);
            let rule = "─".repeat(width.saturating_sub(title.len() + 10));
            errln!(
                "\n  {}  {}  {}",
                theme::heading().apply_to(title),
                theme::muted().apply_to(rule),
                theme::muted().apply_to(format!("{number} / 5"))
            );
        }
    }

    fn success(&self, line: &str) {
        if theme::interactive_output() {
            self.done_waiting();
            errln!("");
            self.say(&format!("{} {line}", theme::accent().apply_to("+")));
            errln!("");
        } else {
            self.say(line);
        }
    }

    fn say(&self, line: &str) {
        self.done_waiting();
        if self.prompt_open.replace(false) {
            errln!("");
        }
        if theme::interactive_output() {
            for line in line.lines() {
                errln!("  {line}");
            }
        } else {
            errln!("{line}");
        }
    }

    fn waiting(&self, line: &str) {
        if self.shown.borrow().as_deref() == Some(line) {
            return;
        }
        self.done_waiting();
        *self.shown.borrow_mut() = Some(line.to_owned());
        match &self.spinner {
            Some(bar) => {
                bar.set_message(line.to_owned());
                bar.reset();
                bar.enable_steady_tick(Duration::from_millis(120));
            }
            None => errln!("{line}"),
        }
    }

    fn done_waiting(&self) {
        if self.shown.borrow_mut().take().is_some()
            && let Some(bar) = &self.spinner
        {
            bar.finish_and_clear();
        }
    }

    async fn confirm(&self, question: &str) -> Result<bool, CliError> {
        self.done_waiting();
        if self.yes {
            errln!("{question} yes (--yes)");
            return Ok(true);
        }
        if !self.can_ask {
            return Err(CliError::ConfirmationNeeded(question.to_owned()));
        }
        self.before_prompt();
        errln!(
            "  {} {}",
            theme::accent().apply_to("?"),
            theme::heading().apply_to(question)
        );
        err!("    [y/N] ");
        self.prompt_open.set(true);
        // A thread of its own, not spawn_blocking: Ctrl-C ends the command while the read
        // still blocks, and the runtime would wait for a blocking task before exiting.
        let (sender, answer) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let read = std::io::stdin().lock().read_line(&mut line);
            let _ = sender.send(read.map(|_| line));
        });
        let line = answer
            .await
            .map_err(|_| CliError::ConfirmationNeeded(question.to_owned()))?
            .map_err(|_| CliError::ConfirmationNeeded(question.to_owned()))?;
        self.prompt_open.set(false);
        Ok(is_yes(&line))
    }

    fn is_terminal(&self) -> bool {
        self.can_ask
    }

    fn select(
        &self,
        message: &str,
        help: &str,
        options: &[String],
        cursor: usize,
    ) -> Result<usize, PromptError> {
        self.before_prompt();
        self.until_answered(|| {
            menu::ask(message, help, options, cursor, None).map(|picked| picked[0])
        })
    }

    fn multi_select(
        &self,
        message: &str,
        help: &str,
        options: &[String],
        min: usize,
        max: usize,
    ) -> Result<Vec<usize>, PromptError> {
        self.before_prompt();
        self.until_answered(|| menu::ask(message, help, options, 0, Some((min, max))))
    }

    fn role_grid(&self, roles: &[RoleChoice], cursor: usize) -> Result<RoleAction, PromptError> {
        self.before_prompt();
        self.until_answered(|| roles::ask(roles, cursor))
    }

    fn text<C>(
        &self,
        message: &str,
        help: &str,
        initial: &str,
        check: C,
    ) -> Result<String, PromptError>
    where
        C: Fn(&str) -> Result<(), String> + Clone + 'static,
    {
        self.question(message, help);
        let help = theme::help("", "Enter to continue · Esc to stop");
        self.until_answered(|| {
            let check = check.clone();
            let prompt = Text::new("")
                .with_render_config(theme::prompt())
                .with_help_message(&help)
                .with_initial_value(initial)
                .with_validator(move |input: &str| {
                    Ok(match check(input) {
                        Ok(()) => Validation::Valid,
                        Err(message) => Validation::Invalid(message.into()),
                    })
                });
            prompt.prompt()
        })
    }

    fn yes_no(&self, message: &str, help: &str, default: bool) -> Result<bool, PromptError> {
        self.question(message, help);
        let help = theme::help("", "Y / N · Enter to confirm · Esc to stop");
        self.until_answered(|| {
            let prompt = Confirm::new("")
                .with_default(default)
                .with_render_config(theme::prompt())
                .with_help_message(&help);
            prompt.prompt()
        })
    }

    fn esc_cancels(&self) {
        self.esc_cancels.set(true);
    }

    async fn compose(&self, message: &str, help: &str) -> Result<Option<String>, PromptError> {
        self.question(message, help);
        // A thread of its own, as for confirm: Ctrl-C can end the command while it reads.
        let (sender, answer) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let read = read_composed(std::io::stdin().lock(), || err!("  > "));
            let _ = sender.send(read);
        });
        answer
            .await
            .map_err(|_| PromptError::Cancelled)?
            .map_err(PromptError::Io)
    }

    fn offer(&self, message: &str, help: &str) -> Result<bool, PromptError> {
        self.question(message, help);
        let help = theme::help("", "Y / N · Enter to confirm · Esc to skip");
        Confirm::new("")
            .with_render_config(theme::prompt())
            .with_default(false)
            .with_help_message(&help)
            .prompt()
            .map_err(PromptError::from)
    }
}

impl Terminal {
    fn until_answered<T>(
        &self,
        ask: impl Fn() -> Result<T, InquireError>,
    ) -> Result<T, PromptError> {
        if self.esc_cancels.get() {
            return ask().map_err(PromptError::from);
        }
        until_answered(ask)
    }
}

fn until_answered<T>(ask: impl Fn() -> Result<T, InquireError>) -> Result<T, PromptError> {
    loop {
        match ask() {
            Err(InquireError::OperationCanceled) => {
                errln!("");
                let stop = Confirm::new("Stop without writing valency.toml?")
                    .with_render_config(theme::prompt())
                    .with_default(false)
                    .with_help_message(
                        "Your answers so far will be lost. Y to stop / N to keep going.",
                    )
                    .prompt();
                match stop {
                    Ok(false) => continue,
                    Ok(true) | Err(InquireError::OperationCanceled) => {
                        return Err(PromptError::Cancelled);
                    }
                    Err(err) => return Err(err.into()),
                }
            }
            answered => return answered.map_err(PromptError::from),
        }
    }
}

fn count_error(count: usize, min: usize, max: usize) -> Option<String> {
    if count < min {
        Some(format!("Choose at least {min}."))
    } else if count > max {
        Some(format!("Choose up to {max}."))
    } else {
        None
    }
}

fn is_yes(line: &str) -> bool {
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

#[cfg(test)]
pub mod fake {
    //! Answers from a script. `lines` keeps everything shown and asked, so a test reads the
    //! whole interview: question order, wording, help lines and re-asks.

    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    use super::{PromptError, Ui, count_error};
    use crate::cli::CliError;

    #[derive(Debug, Clone)]
    pub enum Reply {
        /// The option that starts with this text.
        Pick(&'static str),
        Enter,
        Picks(Vec<&'static str>),
        Type(&'static str),
        Yes,
        No,
        Cancel,
        /// Composed text, sent with `.send`.
        Compose(&'static str),
        /// A composer left with `.cancel`.
        Discard,
    }

    #[derive(Default)]
    pub struct Script {
        pub lines: RefCell<Vec<String>>,
        pub asked: RefCell<Vec<String>>,
        shown: RefCell<Option<String>>,
        answers: RefCell<VecDeque<bool>>,
        replies: RefCell<VecDeque<(&'static str, Reply)>>,
        no_terminal: bool,
        /// How many prompts had been asked when `esc_cancels` was called.
        pub esc_cancels_from: Cell<Option<usize>>,
    }

    impl Script {
        /// Each reply answers the next prompt, whose message must start with its text.
        pub fn new(replies: impl IntoIterator<Item = (&'static str, Reply)>) -> Self {
            let script = Script::default();
            script.replies.borrow_mut().extend(replies);
            script
        }

        pub fn answering(answers: impl IntoIterator<Item = bool>) -> Self {
            let script = Script::default();
            script.answers.borrow_mut().extend(answers);
            script
        }

        /// Replies for the prompts, and answers for `confirm`.
        pub fn with_answers(self, answers: impl IntoIterator<Item = bool>) -> Self {
            self.answers.borrow_mut().extend(answers);
            self
        }

        pub fn without_terminal() -> Self {
            let mut script = Script::default();
            script.no_terminal = true;
            script
        }

        pub fn transcript(&self) -> Vec<String> {
            self.lines.borrow().clone()
        }

        fn next(&self, message: &str, help: &str) -> Result<Reply, PromptError> {
            self.log(format!("? {message}"));
            if !help.is_empty() {
                self.log(format!("  {help}"));
            }
            let (expected, reply) = self
                .replies
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| panic!("no reply scripted for {message:?}"));
            assert!(
                message.starts_with(expected),
                "expected a prompt starting {expected:?}, got {message:?}"
            );
            match reply {
                Reply::Cancel => Err(PromptError::Cancelled),
                reply => Ok(reply),
            }
        }

        fn log(&self, line: String) {
            self.lines.borrow_mut().push(line);
        }
    }

    impl Drop for Script {
        fn drop(&mut self) {
            if !std::thread::panicking() {
                let left = self.replies.borrow();
                assert!(left.is_empty(), "replies never asked for: {left:?}");
            }
        }
    }

    fn assert_options(message: &str, options: &[String]) {
        assert!(
            !options.is_empty(),
            "{message:?} has no options; inquire would fail"
        );
    }

    fn position(options: &[String], pick: &str) -> usize {
        options
            .iter()
            .position(|o| o.starts_with(pick))
            .unwrap_or_else(|| panic!("no option starts {pick:?} in {options:?}"))
    }

    impl Ui for Script {
        fn say(&self, line: &str) {
            self.done_waiting();
            self.lines.borrow_mut().push(line.to_owned());
        }

        fn waiting(&self, line: &str) {
            if self.shown.borrow().as_deref() != Some(line) {
                *self.shown.borrow_mut() = Some(line.to_owned());
                self.lines.borrow_mut().push(line.to_owned());
            }
        }

        fn done_waiting(&self) {
            *self.shown.borrow_mut() = None;
        }

        async fn confirm(&self, question: &str) -> Result<bool, CliError> {
            self.asked.borrow_mut().push(question.to_owned());
            if self.no_terminal {
                return Err(CliError::ConfirmationNeeded(question.to_owned()));
            }
            let answer = self.answers.borrow_mut().pop_front();
            Ok(answer.unwrap_or_else(|| panic!("Script: no answer scripted for {question:?}")))
        }

        fn is_terminal(&self) -> bool {
            !self.no_terminal
        }

        fn esc_cancels(&self) {
            let asked = self
                .lines
                .borrow()
                .iter()
                .filter(|l| l.starts_with("? "))
                .count();
            self.esc_cancels_from.set(Some(asked));
        }

        fn select(
            &self,
            message: &str,
            help: &str,
            options: &[String],
            cursor: usize,
        ) -> Result<usize, PromptError> {
            assert_options(message, options);
            let index = match self.next(message, help)? {
                Reply::Pick(pick) => position(options, pick),
                Reply::Enter => cursor,
                _ => panic!("{message:?} is a select"),
            };
            self.log(format!("> {}", options[index]));
            Ok(index)
        }

        fn multi_select(
            &self,
            message: &str,
            help: &str,
            options: &[String],
            min: usize,
            max: usize,
        ) -> Result<Vec<usize>, PromptError> {
            assert_options(message, options);
            loop {
                let Reply::Picks(picks) = self.next(message, help)? else {
                    panic!("{message:?} is a multi-select");
                };
                // inquire answers in list order, whatever order the options were picked in.
                let mut indexes: Vec<_> = picks.iter().map(|p| position(options, p)).collect();
                indexes.sort_unstable();
                indexes.dedup();
                match count_error(indexes.len(), min, max) {
                    Some(err) => self.log(format!("! {err}")),
                    None => {
                        let labels: Vec<_> = indexes.iter().map(|&i| &*options[i]).collect();
                        self.log(format!("> {}", labels.join(", ")));
                        return Ok(indexes);
                    }
                }
            }
        }

        fn text<C>(
            &self,
            message: &str,
            help: &str,
            initial: &str,
            check: C,
        ) -> Result<String, PromptError>
        where
            C: Fn(&str) -> Result<(), String> + Clone + 'static,
        {
            if !initial.is_empty() {
                self.log(format!("  [{initial}]"));
            }
            loop {
                let Reply::Type(typed) = self.next(message, help)? else {
                    panic!("{message:?} is a text prompt");
                };
                match check(typed) {
                    Ok(()) => {
                        self.log(format!("> {typed}"));
                        return Ok(typed.to_owned());
                    }
                    Err(err) => self.log(format!("! {err}")),
                }
            }
        }

        fn yes_no(&self, message: &str, help: &str, _default: bool) -> Result<bool, PromptError> {
            let yes = match self.next(message, help)? {
                Reply::Yes => true,
                Reply::No => false,
                other => panic!("{message:?} is a confirm, scripted {other:?}"),
            };
            self.log(format!("> {}", if yes { "yes" } else { "no" }));
            Ok(yes)
        }

        fn offer(&self, message: &str, help: &str) -> Result<bool, PromptError> {
            self.yes_no(message, help, false)
        }

        async fn compose(&self, message: &str, help: &str) -> Result<Option<String>, PromptError> {
            match self.next(message, help)? {
                Reply::Compose(text) => {
                    for line in text.lines() {
                        self.log(format!("> {line}"));
                    }
                    Ok(Some(text.to_owned()))
                }
                Reply::Discard => {
                    self.log("> .cancel".into());
                    Ok(None)
                }
                other => panic!("{message:?} is a composer, scripted {other:?}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SPARE_COLUMNS, is_yes, narrowed, read_composed};

    #[test]
    fn the_composer_ends_on_a_control_line_and_escapes_its_double() {
        let read = |text: &str| read_composed(text.as_bytes(), || {}).unwrap();
        assert_eq!(
            read("We will state it.\r\n\n$x^2$\n..send\n...ok\n.send\nafter\n").as_deref(),
            Some("We will state it.\n\n$x^2$\n.send\n...ok")
        );
        assert_eq!(read("draft\n.cancel\n"), None);
        assert_eq!(read("no end").as_deref(), Some("no end"));
        assert_eq!(read(""), None);
        assert_eq!(read(" .send\n.send\n").as_deref(), Some(" .send"));
    }

    #[test]
    fn only_y_or_yes_is_yes() {
        for yes in ["y", "Y", "yes", " YES \n"] {
            assert!(is_yes(yes), "{yes:?}");
        }
        for no in ["", "\n", "n", "no", "yep", "sure"] {
            assert!(!is_yes(no), "{no:?}");
        }
    }

    #[test]
    fn the_spinner_draws_short_of_the_margin_to_leave_room_for_ctrl_c() {
        for columns in [40_u16, 80, 200] {
            assert_eq!(narrowed(columns) + SPARE_COLUMNS, columns);
            assert!(
                narrowed(columns) + 2 < columns,
                "^C fits after a padded line"
            );
        }
        assert_eq!(narrowed(2), 1);
    }
}
