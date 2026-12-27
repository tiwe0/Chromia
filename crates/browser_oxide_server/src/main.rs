//! Binary entrypoint for `browser-oxide-server`.
//!
//! Reads configuration from environment variables and CLI flags, initializes
//! structured `tracing` logs, binds the HTTP + WebSocket control plane server,
//! and handles graceful shutdown on Ctrl-C / SIGTERM (auto-persisting &
//! destroying all active browser instances before exiting).

use browser_oxide_server::config::{CliAction, ServerConfig};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("browser_oxide_server=info,tower_http=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let config = match ServerConfig::from_env_and_args(&args) {
        Ok(CliAction::Run(cfg)) => cfg,
        Ok(CliAction::PrintHelp) => {
            print!("{}", ServerConfig::usage());
            return;
        }
        Ok(CliAction::PrintVersion) => {
            println!(
                "browser-oxide-server {}",
                browser_oxide_server::SERVER_VERSION
            );
            return;
        }
        Err(err) => {
            eprintln!("configuration error: {err}");
            eprintln!("\n{}", ServerConfig::usage());
            std::process::exit(2);
        }
    };

    if let Err(err) = browser_oxide_server::serve(config).await {
        tracing::error!("server terminated with error: {err}");
        std::process::exit(1);
    }
}
