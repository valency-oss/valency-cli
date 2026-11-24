use std::cell::{Cell, RefCell};
use std::fmt;
use std::io::{self, BufRead, IsTerminal};
use std::time::Duration;

use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
use inquire::error::InquireError;
use inquire::list_option::ListOption;
use inquire::validator::Validation;
use inquire::{Confirm, MultiSelect, Select, Text};

use crate::cli::CliError;
use crate::output::{err, errln};

pub trait Ui {
    fn say(&self, line: &str);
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
        let spinner = stderr.then(|| {
            let narrow = Box::new(NarrowStderr(console::Term::buffered_stderr()));
            let target = ProgressDrawTarget::term_like_with_hz(narrow, 20);
            let bar = ProgressBar::with_draw_target(None, target);
            bar.set_style(
                ProgressStyle::with_template("{spinner} {wide_msg}").expect("a valid template"),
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
    fn say(&self, line: &str) {
        self.done_waiting();
        if self.prompt_open.replace(false) {
            errln!("");
        }
        errln!("{line}");
    }

    fn waiting(&self, line: &str) {
        if self.shown.borrow().as_deref() == Some(line) {
            return;
        }
        self.done_waiting();
        *self.shown.borrow_mut() = Some(line.to_owned());
        match &self.spinner {
            Some(bar) => {
                bar.reset();
                bar.set_message(line.to_owned());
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
        err!("{question} [y/N] ");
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
        self.done_waiting();
        self.until_answered(|| {
            let mut prompt = Select::new(message, options.to_vec()).with_starting_cursor(cursor);
            if !help.is_empty() {
                prompt = prompt.with_help_message(help);
            }
            Ok(prompt.raw_prompt()?.index)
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
        self.done_waiting();
        self.until_answered(|| {
            let mut prompt = MultiSelect::new(message, options.to_vec()).with_validator(
                move |picked: &[ListOption<&String>]| {
                    Ok(match count_error(picked.len(), min, max) {
                        Some(message) => Validation::Invalid(message.into()),
                        None => Validation::Valid,
                    })
                },
            );
            if !help.is_empty() {
                prompt = prompt.with_help_message(help);
            }
            Ok(prompt.raw_prompt()?.into_iter().map(|o| o.index).collect())
        })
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
        self.done_waiting();
        self.until_answered(|| {
            let check = check.clone();
            let mut prompt = Text::new(message)
                .with_initial_value(initial)
                .with_validator(move |input: &str| {
                    Ok(match check(input) {
                        Ok(()) => Validation::Valid,
                        Err(message) => Validation::Invalid(message.into()),
                    })
                });
            if !help.is_empty() {
                prompt = prompt.with_help_message(help);
            }
            prompt.prompt()
        })
    }

    fn yes_no(&self, message: &str, help: &str, default: bool) -> Result<bool, PromptError> {
        self.done_waiting();
        self.until_answered(|| {
            let mut prompt = Confirm::new(message).with_default(default);
            if !help.is_empty() {
                prompt = prompt.with_help_message(help);
            }
            prompt.prompt()
        })
    }

    fn esc_cancels(&self) {
        self.esc_cancels.set(true);
    }

    fn offer(&self, message: &str, help: &str) -> Result<bool, PromptError> {
        self.done_waiting();
        Confirm::new(message)
            .with_default(false)
            .with_help_message(help)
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
                let stop = Confirm::new("Stop without writing valency.toml?")
                    .with_default(false)
                    .with_help_message("Your answers so far will be lost.")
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

    use std::cell::RefCell;
    use std::collections::VecDeque;

    use super::{PromptError, Ui, count_error};
    use crate::cli::CliError;

    #[derive(Debug, Clone)]
    pub enum Reply {
        /// The option that starts with this text.
        Pick(&'static str),
        Picks(Vec<&'static str>),
        Type(&'static str),
        Yes,
        No,
        Cancel,
    }

    #[derive(Default)]
    pub struct Script {
        pub lines: RefCell<Vec<String>>,
        pub asked: RefCell<Vec<String>>,
        shown: RefCell<Option<String>>,
        answers: RefCell<VecDeque<bool>>,
        replies: RefCell<VecDeque<(&'static str, Reply)>>,
        no_terminal: bool,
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

        fn select(
            &self,
            message: &str,
            help: &str,
            options: &[String],
            _cursor: usize,
        ) -> Result<usize, PromptError> {
            assert_options(message, options);
            let Reply::Pick(pick) = self.next(message, help)? else {
                panic!("{message:?} is a select");
            };
            let index = position(options, pick);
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
    }
}

#[cfg(test)]
mod tests {
    use super::{SPARE_COLUMNS, is_yes, narrowed};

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
