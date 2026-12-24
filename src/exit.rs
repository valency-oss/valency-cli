use std::process::ExitCode;

use crate::cli::CliError;
use crate::commands::submit::Outcome;
use crate::hub::HubError;

/// The process exit code. Only `Incomplete` can mean "run the same command again"; every other
/// failure exits `Error` and names its reason in the error code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Exit {
    /// Finalized, nothing changed, or the dry run passed.
    Ok = 0,
    /// The reason is the error code: Hub's v1 code, or the CLI's own for a local failure.
    Error = 1,
    /// Bad flags, or no terminal and no `--answers`.
    Usage = 2,
    /// EX_TEMPFAIL: the command stopped before it finished, or can't tell whether its write
    /// landed. Rerun it unchanged only when the error's `retry` is true; when `retry` is false, as
    /// on `review_write_uncertain`, follow `next` instead.
    Incomplete = 75,
}

impl From<Exit> for ExitCode {
    fn from(exit: Exit) -> Self {
        ExitCode::from(exit as u8)
    }
}

impl From<&CliError> for Exit {
    fn from(err: &CliError) -> Self {
        match err {
            CliError::Hub(HubError::RateLimited { .. }) => Exit::Incomplete,
            CliError::Review(err) => err.exit(),
            CliError::ConfirmationNeeded(_)
            | CliError::QuestionUnanswered { .. }
            | CliError::DuplicateAnswer { .. } => Exit::Usage,
            CliError::Pack(_)
            | CliError::TokenMissing
            | CliError::TokenMalformed
            | CliError::HubUrlInvalid(_)
            | CliError::Hub(_)
            | CliError::ValencyTomlMissing
            | CliError::ValencyToml(_)
            | CliError::TomlWrite { .. }
            | CliError::Upload { .. }
            | CliError::FinalizeRefused { .. }
            | CliError::ReviewLimitReached { .. }
            | CliError::ReviewChoiceUnavailable { .. }
            | CliError::WorkRemoved { .. }
            | CliError::TokenCannotSubmit { .. }
            | CliError::NotAttested
            | CliError::Answers(_)
            | CliError::Prompt(_)
            | CliError::Update(_)
            | CliError::SkillInstall { .. }
            | CliError::MainFileUnsupported { .. }
            | CliError::Config(_) => Exit::Error,
            CliError::NotATerminal
            | CliError::ValencyTomlExists
            | CliError::WorkMismatch { .. }
            | CliError::DirInvalid { .. }
            | CliError::VersionsTargetMissing
            | CliError::Paper(_)
            | CliError::ArchiveEmpty { .. }
            | CliError::PaperChoiceNeeded { .. }
            | CliError::PdfStale { .. } => Exit::Usage,
        }
    }
}

impl From<&Outcome> for Exit {
    fn from(outcome: &Outcome) -> Self {
        match outcome {
            Outcome::Finalized { .. } | Outcome::Unchanged { .. } => Exit::Ok,
            Outcome::Stopped { .. } => Exit::Incomplete,
            Outcome::Failed { .. }
            | Outcome::Gone(_)
            | Outcome::UnknownState { .. }
            | Outcome::Declined { .. } => Exit::Error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        assert_eq!(Exit::Ok as u8, 0);
        assert_eq!(Exit::Error as u8, 1);
        assert_eq!(Exit::Usage as u8, 2);
        assert_eq!(Exit::Incomplete as u8, 75);
    }
}
