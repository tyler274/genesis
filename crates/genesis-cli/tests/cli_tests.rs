use std::fs;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;

fn bin_path(name: &str) -> PathBuf {
    let key = format!("CARGO_BIN_EXE_{name}");
    PathBuf::from(std::env::var(&key).unwrap_or_else(|_| panic!("missing env {key}")))
}

fn run_ok(cmd: &mut Command) -> String {
    let out = cmd.output().expect("failed to execute binary");
    assert!(
        out.status.success(),
        "command {:?} failed ({}):\nstdout: {}\nstderr: {}",
        cmd,
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    String::from_utf8(out.stdout).expect("stdout must be UTF-8")
}

#[test]
fn calibredb_rs_full_lifecycle_and_json_parity() {
    let tmp = TempDir::new().unwrap();
    let lib = tmp.path().join("lib");
    let src_txt = tmp.path().join("robots.txt");
    fs::write(&src_txt, "Chapter 1\n\nI am a robot. \"Hello!\" said Daneel.\n").unwrap();
    let export_dir = tmp.path().join("exported");

    let calibredb = bin_path("genesis-db");

    // Add book 1 (creates disposable metadata.db)
    let out = run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args([
                "add",
                "--title",
                "I, Robot",
                "--authors",
                "Isaac Asimov",
                "--tags",
                "sci-fi,classic",
                "--series",
                "Robots",
                "--series-index",
                "1",
                "--isbn",
                "9780553294385",
            ])
            .arg(&src_txt),
    );
    assert!(out.contains("Added book ids: 1"), "unexpected output: {out}");

    // Add empty book 2
    let out2 = run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args([
                "add",
                "--empty",
                "--title",
                "Foundation",
                "--authors",
                "Isaac Asimov",
                "--tags",
                "sci-fi,galactic",
                "--series",
                "Foundation",
                "--series-index",
                "1",
            ]),
    );
    assert!(out2.contains("Added book ids: 2"), "unexpected output: {out2}");

    // Add book 3
    let out3 = run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args([
                "add",
                "--empty",
                "--title",
                "The Left Hand of Darkness",
                "--authors",
                "Ursula K. Le Guin",
                "--tags",
                "sci-fi,anthropology",
            ]),
    );
    assert!(out3.contains("Added book ids: 3"), "unexpected output: {out3}");

    // list --for-machine JSON
    let json_raw = run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args([
                "list",
                "--for-machine",
                "--fields",
                "title,authors,tags,series,series_index,isbn,formats,size",
            ]),
    );
    let rows: Vec<Value> = serde_json::from_str(&json_raw).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["id"], 1);
    assert_eq!(rows[0]["title"], "I, Robot");
    assert_eq!(rows[0]["authors"], "Isaac Asimov");
    assert_eq!(rows[0]["isbn"], "9780553294385");
    assert_eq!(rows[0]["series"], "Robots");
    assert_eq!(rows[0]["formats"].as_array().unwrap().len(), 1);
    assert!(rows[0]["size"].as_i64().unwrap() > 0);

    // search
    let s1 = run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["search", "author:Asimov", "AND", "tag:classic"]),
    );
    assert_eq!(s1.trim(), "1");

    let s2 = run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["search", "tag:sci-fi"]),
    );
    assert_eq!(s2.trim(), "1,2,3");

    let s3 = run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["search", "formats:TXT"]),
    );
    assert_eq!(s3.trim(), "1");

    // set_metadata
    run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args([
                "set_metadata",
                "2",
                "--field",
                "publisher:Gnome Press",
                "--field",
                "tags:sci-fi,classic,epic",
            ]),
    );
    let s4 = run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["search", "tag:epic"]),
    );
    assert_eq!(s4.trim(), "2");

    // export
    run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["export", "1", "--to-dir", export_dir.to_str().unwrap(), "--single-dir"]),
    );
    let exported_entries: Vec<_> = fs::read_dir(&export_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(exported_entries.iter().any(|n| n.ends_with(".txt")));
    assert!(exported_entries.iter().any(|n| n.ends_with(".opf")));

    // check_library
    let chk = run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["check_library", "--for-machine"]),
    );
    let report: Value = serde_json::from_str(&chk).unwrap();
    assert_eq!(report["ok"], true);

    // remove
    run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["remove", "3"]),
    );
    let remaining = run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["search", "tag:sci-fi"]),
    );
    assert_eq!(remaining.trim(), "1,2");
}

#[test]
fn ebook_convert_rs_converts_html_txt_epub_json_and_ffmetadata() {
    let tmp = TempDir::new().unwrap();
    let html = tmp.path().join("sample.html");
    fs::write(
        &html,
        r#"<!DOCTYPE html>
<html><head><title>Signal and Noise</title><meta name="author" content="Ada Lovelace"/></head>
<body>
<h1>Chapter One</h1>
<p>“Hello,” said Ada. The world waited.</p>
<p>She didn't hesitate.</p>
</body></html>"#,
    )
    .unwrap();

    let convert = bin_path("genesis-convert");
    let out_epub = tmp.path().join("out.epub");
    let out_txt = tmp.path().join("out.txt");
    let out_json = tmp.path().join("out.json");
    let out_meta = tmp.path().join("out.ffmetadata");

    // HTML -> EPUB 3
    run_ok(
        Command::new(&convert)
            .arg(&html)
            .arg(&out_epub)
            .args(["--check-spans", "--title", "Signal and Noise", "--author", "Ada Lovelace"]),
    );
    assert!(out_epub.is_file() && fs::metadata(&out_epub).unwrap().len() > 200);

    // EPUB 3 -> TXT
    run_ok(Command::new(&convert).arg(&out_epub).arg(&out_txt));
    let txt = fs::read_to_string(&out_txt).unwrap();
    assert!(txt.contains("Chapter One") && txt.contains("Ada"));

    // EPUB 3 -> JSON IR + passages
    run_ok(
        Command::new(&convert)
            .arg(&out_epub)
            .arg(&out_json)
            .args(["--include-passages", "--check-spans"]),
    );
    let ir: Value = serde_json::from_str(&fs::read_to_string(&out_json).unwrap()).unwrap();
    assert_eq!(ir["document"]["title"], "Signal and Noise");
    assert!(!ir["passages"].as_array().unwrap().is_empty());

    // HTML -> FFMETADATA1
    run_ok(Command::new(&convert).arg(&html).arg(&out_meta));
    let meta = fs::read_to_string(&out_meta).unwrap();
    assert!(meta.starts_with(";FFMETADATA1"));
    assert!(meta.contains("[CHAPTER]"));
}

#[test]
fn audiobook_rs_in_process_fixture_synthesis_and_ffmetadata() {
    let tmp = TempDir::new().unwrap();
    let book = tmp.path().join("story.md");
    fs::write(
        &book,
        "# Arrival\n\n“We made it,” whispered Mara.\n\nThe engines cooled slowly.\n\n# Departure\n\nMorning broke over the ridge.\n",
    )
    .unwrap();

    let audiobook = bin_path("genesis-audiobook");
    for engine in ["qwen", "omnivoice"] {
        let out_dir = tmp.path().join(format!("out-{engine}"));
        let summary_raw = run_ok(
            Command::new(&audiobook)
                .arg(&book)
                .args([
                    "--out-dir",
                    out_dir.to_str().unwrap(),
                    "--engine",
                    engine,
                    "--backend",
                    "cpu",
                    "--fixture",
                    "--emit-wav",
                    "--title",
                    "Ridge Story",
                    "--author",
                    "Mara Vance",
                ]),
        );
        let summary: Value = serde_json::from_str(&summary_raw).unwrap();
        assert_eq!(summary["in_process"], true);
        assert_eq!(summary["http_hops"], 0);
        assert_eq!(summary["engine"], engine);
        assert_eq!(summary["sample_rate"], 24000);
        assert!(summary["passages"].as_u64().unwrap() >= 2);
        assert_eq!(summary["wavs_written"], summary["passages"]);

        let ffmeta = fs::read_to_string(out_dir.join("ffmetadata.txt")).unwrap();
        assert!(ffmeta.starts_with(";FFMETADATA1"));
        assert!(ffmeta.contains("TIMEBASE=1/24000"));
        assert!(ffmeta.contains("[CHAPTER]"));

        let combined_wav = out_dir.join("audiobook.wav");
        let wav_bytes = fs::read(&combined_wav).unwrap();
        assert!(wav_bytes.len() > 44);
        assert_eq!(&wav_bytes[0..4], b"RIFF");
        assert_eq!(&wav_bytes[8..12], b"WAVE");

        let manifest: Value =
            serde_json::from_str(&fs::read_to_string(out_dir.join("passages.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["in_process"], true);
        assert_eq!(manifest["http_hops"], 0);
        assert!(!manifest["chapters"].as_array().unwrap().is_empty());
    }
}
