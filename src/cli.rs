use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Parser, Subcommand};

use crate::archive::PackError;
use crate::authors_book::AuthorsBook;
use crate::commands;
use crate::commands::init::{AnswersError, AnswersSource};
use crate::exit::Exit;
use crate::hub::{Hub, HubError, UploadError};
use crate::output::{errln, outln};
use crate::ui::{PromptError, Terminal};
use crate::valency_toml::FileError;

const AGENT_FOOTER: &str = "Using an agent? `valency skill` prints its instructions; \
                            `valency skill install` adds them for your agents.";

#[derive(Debug, Parser)]
#[command(name = "valency", version, about = "Submit papers to Valency Hub", after_help = AGENT_FOOTER)]
pub struct Cli {
    /// Print one JSON object on stdout; messages still go to stderr
    #[arg(long, global = true)]
    pub json: bool,

    /// Answer yes to replacing valency.toml and to submit's questions; give init's answers with --answers
    #[arg(long, global = true)]
    pub yes: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Answer the submission questions and write valency.toml
    Init {
        /// Read the answers as JSON from FILE, or from stdin with -, instead of prompting
        #[arg(long, value_name = "FILE|-")]
        answers: Option<PathBuf>,
    },

    /// Check this folder and valency.toml with Hub without submitting
    Check,

    /// Submit this folder to Hub, or finish a submission an earlier run started
    Submit {
        /// Stop after this long, for example 90s or 10m, and exit 75; run it again to continue
        #[arg(long, value_name = "DURATION", value_parser = crate::duration::parse)]
        wait: Option<Duration>,
    },

    /// List the licenses, credit roles, fields, topics and AI templates Hub accepts
    Reference,

    /// Work with the author list
    Authors {
        #[command(subcommand)]
        command: AuthorsCommand,
    },

    /// Print the agent skill's instructions, or install the skill
    Skill {
        #[command(subcommand)]
        command: Option<SkillCommand>,
    },
}

#[derive(Debug, Subcommand)]
pub enum AuthorsCommand {
    /// Draft the author list from the paper, your Hub account and your author book
    Draft,
}

#[derive(Debug, Subcommand)]
pub enum SkillCommand {
    /// Install the agent skill for the agents in this folder, or for all your projects
    Install {
        /// Install into .agents/skills and .claude/skills in this folder (the default)
        #[arg(long, conflicts_with = "global")]
        project: bool,

        /// Install into ~/.agents/skills and ~/.claude/skills
        #[arg(long)]
        global: bool,
    },
}

#[derive(Debug)]
pub enum CliError {
    NotImplemented(&'static str),
    Pack(PackError),
    TokenMissing,
    TokenMalformed,
    HubUrlInvalid(String),
    Hub(HubError),
    ValencyTomlMissing,
    ValencyToml(FileError),
    TomlWrite {
        path: PathBuf,
        source: io::Error,
    },
    Upload {
        err: UploadError,
        review_url: String,
    },
    ConfirmationNeeded(String),
    NotATerminal,
    ValencyTomlExists,
    TokenCannotSubmit,
    NotAttested,
    Answers(AnswersError),
    Prompt(PromptError),
}

impl From<PromptError> for CliError {
    fn from(err: PromptError) -> Self {
        CliError::Prompt(err)
    }
}

impl From<PackError> for CliError {
    fn from(err: PackError) -> Self {
        CliError::Pack(err)
    }
}

impl From<FileError> for CliError {
    fn from(err: FileError) -> Self {
        match err {
            FileError::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound => {
                CliError::ValencyTomlMissing
            }
            err => CliError::ValencyToml(err),
        }
    }
}

impl From<HubError> for CliError {
    fn from(err: HubError) -> Self {
        CliError::Hub(err)
    }
}

impl CliError {
    pub(crate) fn code(&self) -> &str {
        match self {
            CliError::NotImplemented(_) => "not_implemented",
            CliError::Pack(err) => err.code(),
            CliError::TokenMissing => "cli_token_missing",
            CliError::TokenMalformed => "cli_token_invalid",
            CliError::HubUrlInvalid(_) => "hub_url_invalid",
            CliError::Hub(err) => err.code(),
            CliError::ValencyTomlMissing => "valency_toml_missing",
            CliError::ValencyToml(FileError::Io { .. }) => "valency_toml_unreadable",
            CliError::ValencyToml(FileError::Parse { .. }) => "valency_toml_invalid",
            CliError::TomlWrite { .. } => "valency_toml_unwritable",
            CliError::Upload { err, .. } => err.code(),
            CliError::ConfirmationNeeded(_) => "confirmation_needed",
            CliError::NotATerminal => "not_a_terminal",
            CliError::ValencyTomlExists => "valency_toml_exists",
            CliError::TokenCannotSubmit => "token_permission",
            CliError::NotAttested => "not_attested",
            CliError::Answers(err) => err.code(),
            CliError::Prompt(PromptError::Cancelled) => "cancelled",
            CliError::Prompt(PromptError::Io(_)) => "prompt_failed",
        }
    }

    pub(crate) fn json(&self) -> serde_json::Value {
        match self {
            CliError::Hub(err) => err.json(),
            // An agent asks the researcher this, then runs the command again with --yes.
            CliError::ConfirmationNeeded(question) => {
                serde_json::json!({ "error": { "code": self.code(), "message": question } })
            }
            _ => {
                serde_json::json!({ "error": { "code": self.code(), "message": self.to_string() } })
            }
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::NotImplemented(command) => {
                write!(f, "valency {command}: not implemented yet")
            }
            CliError::Pack(err) => err.fmt(f),
            CliError::TokenMissing => write!(
                f,
                "VALENCY_TOKEN isn't set (cli_token_missing). \
                 Create a token in Hub settings and export it."
            ),
            CliError::TokenMalformed => write!(
                f,
                "VALENCY_TOKEN has spaces or other characters a token never has \
                 (cli_token_invalid). Copy the token from Hub settings again and export it."
            ),
            CliError::HubUrlInvalid(reason) => {
                write!(
                    f,
                    "VALENCY_HUB_URL isn't a Hub address (hub_url_invalid): {reason}"
                )
            }
            CliError::Hub(err) => err.fmt(f),
            CliError::ValencyTomlMissing => write!(
                f,
                "There's no valency.toml in this folder (valency_toml_missing). \
                 Run `valency init` in the paper's folder to write it."
            ),
            CliError::ValencyToml(err) => write!(f, "{err} ({})", self.code()),
            CliError::TomlWrite { path, source } => write!(
                f,
                "Couldn't update {} (valency_toml_unwritable): {source}",
                path.display()
            ),
            CliError::Upload { err, review_url } => write!(
                f,
                "{err} (upload_failed). Run `valency submit` again; it starts the upload over. \
                 The submission: {review_url}"
            ),
            CliError::ConfirmationNeeded(question) => write!(
                f,
                "{question}\nThere's no terminal to answer on (confirmation_needed). \
                 Run it in a terminal, or pass --yes to answer yes."
            ),
            CliError::NotATerminal => {
                write!(f, "not a terminal; pass --answers (see valency skill)")
            }
            CliError::ValencyTomlExists => write!(
                f,
                "valency.toml already exists (valency_toml_exists). Pass --yes to replace it; \
                 its [hub] table is kept."
            ),
            CliError::TokenCannotSubmit => write!(
                f,
                "VALENCY_TOKEN can't submit papers (token_permission). \
                 Turn on \"Submit papers\" for this token in Hub settings."
            ),
            CliError::NotAttested => write!(
                f,
                "valency.toml needs the attestation (not_attested), so it wasn't written."
            ),
            CliError::Answers(err) => err.fmt(f),
            CliError::Prompt(err) => write!(f, "{err} ({})", self.code()),
        }
    }
}

pub async fn run(cli: Cli) -> Exit {
    let result = match cli.command {
        Command::Init { answers } => init(answers, cli.yes, cli.json).await,
        Command::Check => match Hub::from_env() {
            Ok(hub) => commands::check::check(&hub, Path::new("."), cli.json).await,
            Err(err) => Err(err),
        },
        Command::Submit { wait } => {
            let deadline = wait.and_then(|wait| tokio::time::Instant::now().checked_add(wait));
            let ui = Terminal::new(cli.yes);
            let submitted = match Hub::from_env() {
                Ok(hub) => {
                    let interrupt = async {
                        if tokio::signal::ctrl_c().await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    };
                    commands::submit::submit(&hub, Path::new("."), &ui, interrupt, deadline).await
                }
                Err(err) => Err(err),
            };
            match submitted {
                Ok(outcome) => return commands::submit::report(&outcome, &ui, cli.json),
                Err(err) => Err(err),
            }
        }
        Command::Reference => match Hub::from_env() {
            Ok(hub) => commands::reference::reference(&hub, cli.json).await,
            Err(err) => Err(err),
        },
        Command::Authors {
            command: AuthorsCommand::Draft,
        } => authors_draft(cli.json).await,
        Command::Skill { command: None } => Err(CliError::NotImplemented("skill")),
        Command::Skill {
            command: Some(SkillCommand::Install { .. }),
        } => Err(CliError::NotImplemented("skill install")),
    };
    match result {
        Ok(()) => Exit::Ok,
        Err(err) => report(&err, cli.json),
    }
}

async fn init(answers: Option<PathBuf>, yes: bool, json: bool) -> Result<(), CliError> {
    let options = commands::init::Options {
        answers: answers.map(AnswersSource::from_arg),
        yes,
        json,
    };
    let root = Path::new(".");
    let ui = Terminal::new(yes);
    let Some(ready) = commands::init::prepare(root, &ui, &options, io::stdin())? else {
        return Ok(());
    };
    let hub = Hub::from_env()?;
    let book = AuthorsBook::open();
    commands::init::init(&hub, root, &ui, book, ready, json, None).await
}

async fn authors_draft(json: bool) -> Result<(), CliError> {
    let hub = Hub::from_env()?;
    commands::authors::authors_draft(&hub, Path::new("."), AuthorsBook::open(), json).await
}

fn report(err: &CliError, json: bool) -> Exit {
    errln!("{err}");
    if json {
        outln!("{}", err.json());
    }
    Exit::from(err)
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn command_tree_is_valid() {
        Cli::command().debug_assert();
    }
}
