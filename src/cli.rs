use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Parser, Subcommand};

use crate::archive::PackError;
use crate::commands;
use crate::exit::Exit;

const AGENT_FOOTER: &str = "Using an agent? `valency skill` prints its instructions; \
                            `valency skill install` adds them for your agents.";

#[derive(Debug, Parser)]
#[command(name = "valency", version, about = "Submit papers to Valency Hub", after_help = AGENT_FOOTER)]
pub struct Cli {
    /// Print one JSON object on stdout; messages still go to stderr
    #[arg(long, global = true)]
    pub json: bool,

    /// Answer yes to every confirmation, for agents and scripts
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
        #[arg(long, value_name = "DURATION", value_parser = humantime::parse_duration)]
        wait: Option<Duration>,
    },

    /// List the licenses, credit roles, fields and topics Hub accepts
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
}

impl From<PackError> for CliError {
    fn from(err: PackError) -> Self {
        CliError::Pack(err)
    }
}

impl CliError {
    fn code(&self) -> &'static str {
        match self {
            CliError::NotImplemented(_) => "not_implemented",
            CliError::Pack(err) => err.code(),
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
        }
    }
}

pub fn run(cli: Cli) -> Exit {
    let result = match cli.command {
        Command::Init { .. } => Err(CliError::NotImplemented("init")),
        Command::Check => commands::check::check(Path::new("."), cli.json),
        Command::Submit { .. } => Err(CliError::NotImplemented("submit")),
        Command::Reference => Err(CliError::NotImplemented("reference")),
        Command::Authors {
            command: AuthorsCommand::Draft,
        } => Err(CliError::NotImplemented("authors draft")),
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

fn report(err: &CliError, json: bool) -> Exit {
    eprintln!("{err}");
    if json {
        let body =
            serde_json::json!({ "error": { "code": err.code(), "message": err.to_string() } });
        println!("{body}");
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
