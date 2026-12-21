//! The `teambrew` subcommands of the calendar slice (docs/dev/SLICES.md). Owned by
//! that slice; main.rs flattens them into the command list.

use std::process::ExitCode;

use clap::Subcommand;

#[derive(Subcommand)]
pub enum Cmd {
    /// Run the Dhiva Labs Google relay for self-hosted team servers
    /// (docs/GOOGLE.md). Stateless; put it behind an https proxy. Reads
    /// TEAMBREW_RELAY_PUBLIC_URL, TEAMBREW_RELAY_CLIENT_ID,
    /// TEAMBREW_RELAY_CLIENT_SECRET and TEAMBREW_RELAY_KEY from the environment.
    GoogleRelay {
        /// The address to listen on.
        #[arg(long, default_value = "127.0.0.1:8095")]
        listen: std::net::SocketAddr,
    },
}

pub fn run(cmd: Cmd) -> anyhow::Result<ExitCode> {
    match cmd {
        Cmd::GoogleRelay { listen } => {
            use teambrew_core::features::calendar::google::relay;
            let cfg = relay::RelayConfig::from_env().map_err(anyhow::Error::msg)?;
            let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
            rt.block_on(relay::serve(cfg, listen))?;
            Ok(ExitCode::SUCCESS)
        }
    }
}
