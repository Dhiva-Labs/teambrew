//! The `crewline` subcommands of the ai slice (docs/dev/SLICES.md). Owned by
//! that slice; main.rs flattens them into the command list.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Subcommand;
use crewline_core::config;
use crewline_core::features::ai::mcp;

#[derive(Subcommand)]
pub enum Cmd {
    /// Serve this computer's workspace to Claude over MCP (stdio). The token
    /// comes from CREWLINE_TOKEN; make one in the app under Settings,
    /// Connect Claude. Works with the app open or closed; never upgrades the
    /// workspace.
    Mcp {
        /// The data folder. Default: ~/.local/share/crewline
        #[arg(long, env = "CREWLINE_DATA_DIR")]
        data_dir: Option<PathBuf>,
    },
}

pub fn run(cmd: Cmd) -> anyhow::Result<ExitCode> {
    match cmd {
        Cmd::Mcp { data_dir } => {
            let dir = match data_dir {
                Some(d) => d,
                None => config::default_data_dir()?,
            };
            let token = std::env::var("CREWLINE_TOKEN").ok();
            if token.as_deref().is_none_or(|t| t.trim().is_empty()) {
                eprintln!("crewline mcp: CREWLINE_TOKEN is not set; every call will say so");
            }
            // Every call looks at the workspace file again: one made, fixed
            // or restored after this starts is the one served.
            let handler = mcp::CrewlineMcp::stdio_dir(&dir, token);
            if let Some(p) = handler.problem() {
                // Claude gets this on every call until it is fixed.
                eprintln!("crewline mcp: {p}");
            }
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
            rt.block_on(mcp::serve_stdio(handler, tokio::io::stdin(), tokio::io::stdout()))?;
            Ok(ExitCode::SUCCESS)
        }
    }
}
