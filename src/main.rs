mod answers;
mod archive;
#[expect(
    dead_code,
    reason = "init is its caller; tests never open the real book"
)]
mod authors_book;
mod cli;
mod commands;
mod duration;
mod exit;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "init, check and submit call the rest")
)]
mod hub;
mod output;
mod ui;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "init and submit call its writers")
)]
mod valency_toml;

use std::process::ExitCode;

use clap::Parser;

use crate::cli::Cli;
use crate::exit::Exit;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            // --help and --version arrive here too, on stdout.
            let (exit, name) = if err.use_stderr() {
                (Exit::Usage, "stderr")
            } else {
                (Exit::Ok, "stdout")
            };
            output::written(err.print(), name);
            return exit.into();
        }
    };
    cli::run(cli).await.into()
}
