//! `skillmod`: a thin command-line front end over `skillmod-core`.
//!
//! The CLI owns argument parsing, output formatting (human and `--json`),
//! Ctrl-C → cancellation, and exit codes. It contains no domain logic.

// Doc comments double as clap help text, where `<repo>` placeholders are
// literal, not HTML.
#![allow(rustdoc::invalid_html_tags)]

mod cli;
mod commands;
mod interrupt;
mod output;

use std::process::ExitCode;

use clap::Parser;
use skillmod_core::CoreError;

fn main() -> ExitCode {
    let cli = cli::Cli::parse();
    match commands::run(cli) {
        Ok(code) => code,
        Err(error) => {
            if let Some(usage) = error.downcast_ref::<commands::UsageError>() {
                eprintln!("skillmod: {usage}");
                return ExitCode::from(commands::EXIT_USAGE);
            }
            eprintln!("skillmod: {error:#}");
            if let Some(core) = error.downcast_ref::<CoreError>() {
                if core.is_cancelled() {
                    return ExitCode::from(130);
                }
                if let Some(hint) = core.report().hint {
                    eprintln!("hint: {hint}");
                }
            }
            ExitCode::FAILURE
        }
    }
}
