//! The `crewline` subcommands of the schedule slice (docs/dev/SLICES.md). Owned by
//! that slice; main.rs flattens them into the command list.

use std::process::ExitCode;

use clap::Subcommand;

#[derive(Subcommand)]
pub enum Cmd {}

pub fn run(cmd: Cmd) -> anyhow::Result<ExitCode> {
    match cmd {}
}
