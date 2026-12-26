//! The program `actl`: arguments, output, and one module for each command.

pub mod args;
pub mod commands;
pub mod junit;
pub mod output;
pub mod registry;
pub mod setup;

use args::{Cli, Command};

/// Runs the command and returns the exit code of the program.
pub async fn run(cli: Cli) -> u8 {
    let format = cli.command.format();
    let result = match cli.command {
        Command::Prompt(args) => commands::prompt::run(args).await,
        Command::Inspect(args) => commands::inspect::run(args).await,
        Command::Call(args) => commands::call::run(args).await,
        Command::Test(args) => commands::test::run(args).await,
        Command::Check(args) => commands::check::run(args).await,
        Command::Mock(args) => commands::mock::run(args).await,
        Command::Bridge(args) => commands::bridge::run(args).await,
        Command::Protocols(args) => commands::protocols::run(&args),
        Command::Skill(args) => commands::skill::run(&args),
    };
    result.unwrap_or_else(|error| {
        output::error(&error, format);
        output::exit_code(&error)
    })
}
