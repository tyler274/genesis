#![deny(warnings)]
//! `calibre-migrate-rs` — dry-run planner and SHA-256-verified migration CLI.

use std::path::PathBuf;

use anyhow::Result;
use calibre_devices::{MigrationOptions, execute_migration};
use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "calibre-migrate-rs",
    about = "Plan or execute a zero-loss migration of a Calibre library without mutating the source"
)]
struct Cli {
    /// Source Calibre library directory containing metadata.db.
    #[arg(long)]
    source: PathBuf,

    /// Target directory for the migrated library.
    #[arg(long)]
    target: PathBuf,

    /// Optional directory containing read-along JSON marks.
    #[arg(long)]
    readalong_dir: Option<PathBuf>,

    /// Optional directory for rollback snapshots when target already exists.
    #[arg(long)]
    rollback_dir: Option<PathBuf>,

    /// Actually apply the verified copy (omitting runs strictly as a dry-run).
    #[arg(long, default_value_t = false)]
    apply: bool,

    /// Emit JSON report instead of human-readable summary.
    #[arg(long, default_value_t = false)]
    json: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let opts = MigrationOptions {
        source: cli.source,
        target: cli.target,
        apply: cli.apply,
        readalong_dir: cli.readalong_dir,
        rollback_dir: cli.rollback_dir,
    };
    let report = execute_migration(&opts).await?;
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        let mode = if report.applied { "APPLIED" } else { "DRY-RUN" };
        println!("[{mode}] {} -> {}", report.plan.source.display(), report.plan.target.display());
        println!(
            "  books={} formats={} opf={} readalong={} custom_columns={} files={} bytes={}",
            report.plan.book_count,
            report.plan.format_count,
            report.plan.opf_count,
            report.plan.readalong_count,
            report.plan.custom_columns.len(),
            report.plan.files.len(),
            report.plan.total_bytes
        );
        if report.applied {
            println!(
                "  verified_files={} target_book_count={}",
                report.verified_files,
                report.target_book_count.unwrap_or(0)
            );
            if let Some(snap) = &report.rollback_snapshot {
                println!("  rollback_snapshot={}", snap.display());
            }
        }
        for w in &report.plan.warnings {
            println!("  warning: {w}");
        }
    }
    Ok(())
}
