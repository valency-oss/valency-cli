use std::process::ExitCode;

use crate::cli::CliError;

/// The process exit code. Only `Incomplete` means "run the same command again"; every other
/// failure exits `Error` and names its reason in the error code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Exit {
    /// Finalized, nothing changed, or the check passed.
    Ok = 0,
    /// The reason is the error code: Hub's v1 code, or the CLI's own for a local failure.
    Error = 1,
    /// Bad flags, or no terminal and no `--answers`.
    Usage = 2,
    /// EX_TEMPFAIL: stopped before the submission was finalized.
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
            CliError::NotImplemented(_)
            | CliError::Pack(_)
            | CliError::TokenMissing
            | CliError::TokenMalformed
            | CliError::HubUrlInvalid(_)
            | CliError::Hub(_)
            | CliError::ValencyTomlMissing
            | CliError::ValencyToml(_) => Exit::Error,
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
