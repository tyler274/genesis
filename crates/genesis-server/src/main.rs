//! CLI entrypoint for `genesis-server`.

use std::net::IpAddr;
use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "genesis-server",
    about = "Authenticated OPDS 1.2/2.0 content server, SeaORM sync, audiobook studio SSE API, and Range streaming server for Genesis"
)]
struct Cli {
    /// Interface address to bind (also accepts legacy `CALIBRE_SERVER_HOST`).
    #[arg(long, env = "GENESIS_SERVER_HOST")]
    host: Option<IpAddr>,

    /// TCP port to listen on (also accepts legacy `CALIBRE_SERVER_PORT`).
    #[arg(long, env = "GENESIS_SERVER_PORT")]
    port: Option<u16>,

    /// Path to the library directory containing `metadata.db` (also accepts legacy `CALIBRE_LIBRARY`).
    #[arg(long, env = "GENESIS_LIBRARY")]
    library: Option<PathBuf>,

    /// State directory holding `auth.db` and studio metadata (also accepts legacy `CALIBRE_STATE_DIR`).
    #[arg(long, env = "GENESIS_STATE_DIR")]
    state_dir: Option<PathBuf>,

    /// Human-readable catalog title shown in OPDS feeds.
    #[arg(long, default_value = "Genesis: As I've Written")]
    title: String,

    /// Enforce authentication for `/api/*` (except health/login/register) and `/opds/*` (also accepts legacy `CALIBRE_AUTH_REQUIRED`).
    #[arg(long, env = "GENESIS_AUTH_REQUIRED", num_args = 0..=1, default_missing_value = "true")]
    auth_required: Option<bool>,

    /// Disable authentication checks (opt-in for local dev/legacy mode).
    #[arg(long, default_value_t = false)]
    no_auth: bool,

    /// Optional directory containing the built SPA web assets with `index.html` fallback (also accepts legacy `CALIBRE_WEB_DIR`).
    #[arg(long, env = "GENESIS_WEB_DIR")]
    web_dir: Option<PathBuf>,

    /// Mark session cookies as `Secure` when behind HTTPS (also accepts legacy `CALIBRE_COOKIE_SECURE`).
    #[arg(long, env = "GENESIS_COOKIE_SECURE", num_args = 0..=1, default_missing_value = "true")]
    cookie_secure: Option<bool>,
}

fn legacy_env_parse<T: std::str::FromStr>(key: &str) -> Result<Option<T>>
where
    T::Err: std::fmt::Display,
{
    let Ok(raw) = std::env::var(key) else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed
        .parse::<T>()
        .map(Some)
        .map_err(|e| anyhow::anyhow!("invalid value for {key}: {e}"))
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let host = match cli.host {
        Some(h) => h,
        None => legacy_env_parse("CALIBRE_SERVER_HOST")?
            .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
    };
    let port = match cli.port {
        Some(p) => p,
        None => legacy_env_parse("CALIBRE_SERVER_PORT")?.unwrap_or(8080),
    };
    let library_path = cli
        .library
        .or_else(|| {
            std::env::var_os("CALIBRE_LIBRARY")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .ok_or_else(|| {
            anyhow::anyhow!(
                "missing required --library <path> (or set GENESIS_LIBRARY / CALIBRE_LIBRARY)"
            )
        })?;
    let state_dir = cli.state_dir.or_else(|| {
        std::env::var_os("CALIBRE_STATE_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    });
    let auth_required = match cli.auth_required {
        Some(v) => v,
        None => legacy_env_parse("CALIBRE_AUTH_REQUIRED")?.unwrap_or(true),
    };
    let web_dir = cli.web_dir.or_else(|| {
        std::env::var_os("CALIBRE_WEB_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    });
    let cookie_secure = match cli.cookie_secure {
        Some(v) => v,
        None => legacy_env_parse("CALIBRE_COOKIE_SECURE")?.unwrap_or(false),
    };
    let config = genesis_server::ServerConfig {
        host,
        port,
        library_path,
        state_dir,
        catalog_title: cli.title,
        auth_required: auth_required && !cli.no_auth,
        web_dir,
        cookie_secure,
    };
    genesis_server::serve(config).await
}
