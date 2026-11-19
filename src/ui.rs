use std::cell::{Cell, RefCell};
use std::io::{BufRead, IsTerminal};
use std::time::Duration;

use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};

use crate::cli::CliError;
use crate::output::{err, errln};

pub trait Ui {
    fn say(&self, line: &str);
    fn waiting(&self, line: &str);
    fn done_waiting(&self);
    async fn confirm(&self, question: &str) -> Result<bool, CliError>;
}

pub struct Terminal {
    yes: bool,
    can_ask: bool,
    spinner: Option<ProgressBar>,
    shown: RefCell<Option<String>>,
    prompt_open: Cell<bool>,
}

impl Terminal {
    pub fn new(yes: bool) -> Self {
        let stderr = std::io::stderr().is_terminal();
        let spinner = stderr.then(|| {
            let bar = ProgressBar::with_draw_target(None, ProgressDrawTarget::stderr());
            bar.set_style(
                ProgressStyle::with_template("{spinner} {msg}").expect("a valid template"),
            );
            bar
        });
        Terminal {
            yes,
            can_ask: std::io::stdin().is_terminal() && stderr,
            spinner,
            shown: RefCell::new(None),
            prompt_open: Cell::new(false),
        }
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
}

fn is_yes(line: &str) -> bool {
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

#[cfg(test)]
pub mod fake {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use super::Ui;
    use crate::cli::CliError;

    #[derive(Default)]
    pub struct Script {
        pub lines: RefCell<Vec<String>>,
        pub asked: RefCell<Vec<String>>,
        shown: RefCell<Option<String>>,
        answers: RefCell<VecDeque<bool>>,
        no_terminal: bool,
    }

    impl Script {
        pub fn answering(answers: impl IntoIterator<Item = bool>) -> Self {
            Script {
                answers: RefCell::new(answers.into_iter().collect()),
                ..Script::default()
            }
        }

        pub fn without_terminal() -> Self {
            Script {
                no_terminal: true,
                ..Script::default()
            }
        }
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
    }
}

#[cfg(test)]
mod tests {
    use super::is_yes;

    #[test]
    fn only_y_or_yes_is_yes() {
        for yes in ["y", "Y", "yes", " YES \n"] {
            assert!(is_yes(yes), "{yes:?}");
        }
        for no in ["", "\n", "n", "no", "yep", "sure"] {
            assert!(!is_yes(no), "{no:?}");
        }
    }
}
