#![deny(warnings)]

use std::process::Command;

use calibre_db::Library;
use serde_json::Value;
use tempfile::TempDir;

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_calibredb-rs")
}

#[tokio::test]
async fn calibredb_notes_subcommands_roundtrip() {
    let tmp = TempDir::new().unwrap();
    let lib_dir = tmp.path().join("lib");
    Library::create(&lib_dir).await.unwrap();

    // Set note
    let out = Command::new(bin_path())
        .args([
            "--library-path",
            lib_dir.to_str().unwrap(),
            "notes",
            "set",
            "authors",
            "Ursula K. Le Guin",
            "<p>Wrote Earthsea and Hainish Cycle.</p>",
            "--for-machine",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let created: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(created["category"], "authors");
    assert_eq!(created["item"], "Ursula K. Le Guin");

    // Get note
    let out = Command::new(bin_path())
        .args([
            "--library-path",
            lib_dir.to_str().unwrap(),
            "notes",
            "get",
            "authors",
            "Ursula K. Le Guin",
            "--for-machine",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let fetched: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(fetched["doc"], "<p>Wrote Earthsea and Hainish Cycle.</p>");

    // List notes
    let out = Command::new(bin_path())
        .args([
            "--library-path",
            lib_dir.to_str().unwrap(),
            "notes",
            "list",
            "--category",
            "authors",
            "--for-machine",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let listed: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(listed.len(), 1);

    // Search notes
    let out = Command::new(bin_path())
        .args([
            "--library-path",
            lib_dir.to_str().unwrap(),
            "notes",
            "search",
            "Earthsea",
            "--for-machine",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let hits: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(hits.len(), 1);

    // Delete note
    let out = Command::new(bin_path())
        .args([
            "--library-path",
            lib_dir.to_str().unwrap(),
            "notes",
            "delete",
            "authors",
            "Ursula K. Le Guin",
            "--for-machine",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let del: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(del["deleted"], true);

    // Verify list empty
    let out = Command::new(bin_path())
        .args([
            "--library-path",
            lib_dir.to_str().unwrap(),
            "notes",
            "list",
            "--for-machine",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let listed: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    assert!(listed.is_empty());
}
