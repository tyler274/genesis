//! CLI entrypoint for `calibre-server-rs`.

use std::net::IpAddr;
use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "calibre-server-rs",
    about = "Authenticated OPDS 1.2/2.0 content server, SeaORM sync, audiobook studio SSE API, and Range streaming server for calibre-rs"
)]
struct Cli {
    /// Interface address to bind.
    #[arg(long, default_value = "127.0.0.1", env = "CALIBRE_SERVER_HOST")]
    host: IpAddr,

    /// TCP port to listen on.
    #[arg(long, default_value_t = 8080, env = "CALIBRE_SERVER_PORT")]
    port: u16,

    /// Path to the Calibre library directory containing `metadata.db`.
    #[arg(long, env = "CALIBRE_LIBRARY")]
    library: PathBuf,

    /// State directory holding `auth.db` and studio metadata.
    #[arg(long, env = "CALIBRE_STATE_DIR")]
    state_dir: Option<PathBuf>,

    /// Human-readable catalog title shown in OPDS feeds.
    #[arg(long, default_value = "Genesis: As I've Written")]
    title: String,

    /// Enforce authentication for `/api/*` (except health/login/register) and `/opds/*`.
    #[arg(long, default_value_t = true, env = "CALIBRE_AUTH_REQUIRED")]
    auth_required: bool,

    /// Disable authentication checks (opt-in for local dev/legacy mode).
    #[arg(long, default_value_t = false)]
    no_auth: bool,

    /// Optional directory containing the built SPA web assets (with `index.html` fallback).
    #[arg(long, env = "CALIBRE_WEB_DIR")]
    web_dir: Option<PathBuf>,

    /// Mark session cookies as `Secure` (enable behind HTTPS).
    #[arg(long, default_value_t = false, env = "CALIBRE_COOKIE_SECURE")]
    cookie_secure: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let config = calibre_server::ServerConfig {
        host: cli.host,
        port: cli.port,
        library_path: cli.library,
        state_dir: cli.state_dir,
        catalog_title: cli.title,
        auth_required: cli.auth_required && !cli.no_auth,
        web_dir: cli.web_dir,
        cookie_secure: cli.cookie_secure,
    };
    calibre_server::serve(config).await
}
