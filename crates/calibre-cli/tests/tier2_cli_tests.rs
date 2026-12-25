use std::fs;
use std::path::PathBuf;
use std::process::Command;

use calibre_formats::{
    Block, BlockKind, BookFormat, Chapter, Document, parse_bytes, parse_file, parse_htmlz_bytes,
    parse_rtf_bytes, parse_txtz_bytes, write_docx_file, write_epub_file, write_fb2_file,
    write_htmlz_file, write_kepub_file, write_txtz_file,
};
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
fn ebook_convert_rs_writes_and_reads_htmlz_fb2_docx() {
    let tmp = TempDir::new().unwrap();
    let input_txt = tmp.path().join("story.txt");
    fs::write(
        &input_txt,
        "Chapter One\n\nOnce upon a time in Rustland, the gears spun cleanly.\n",
    )
    .unwrap();

    let convert = bin_path("ebook-convert-rs");
    let out_htmlz = tmp.path().join("story.htmlz");
    let out_fb2 = tmp.path().join("story.fb2");
    let out_docx = tmp.path().join("story.docx");

    run_ok(
        Command::new(&convert)
            .arg(&input_txt)
            .arg(&out_htmlz)
            .args(["--title", "Rustland Tales", "--author", "Ada Lovelace"]),
    );
    let htmlz_bytes = fs::read(&out_htmlz).unwrap();
    let htmlz_doc = parse_htmlz_bytes(&htmlz_bytes, "story.htmlz").unwrap();
    assert_eq!(htmlz_doc.title, "Rustland Tales");
    assert_eq!(htmlz_doc.authors, vec!["Ada Lovelace"]);

    // Also test HTMLZ input -> FB2 output
    run_ok(Command::new(&convert).arg(&out_htmlz).arg(&out_fb2));
    let fb2_doc = parse_file(&out_fb2, None).unwrap();
    assert_eq!(fb2_doc.format, "FB2");
    assert_eq!(fb2_doc.title, "Rustland Tales");
    assert_eq!(fb2_doc.authors, vec!["Ada Lovelace"]);

    // And FB2 input -> DOCX output
    run_ok(Command::new(&convert).arg(&out_fb2).arg(&out_docx));
    let docx_doc = parse_file(&out_docx, None).unwrap();
    assert_eq!(docx_doc.format, "DOCX");
    assert_eq!(docx_doc.title, "Rustland Tales");
    assert!(
        docx_doc
            .chapters
            .iter()
            .any(|c| c.text.contains("the gears spun cleanly"))
    );
}

#[test]
fn calibredb_rs_tier2_subcommands_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let lib = tmp.path().join("lib");
    let calibredb = bin_path("calibredb-rs");

    // Seed an EPUB file for book 1
    let mut doc = Document::new(
        "Initial Title",
        "EPUB",
        vec![Chapter::from_blocks(
            "One",
            vec![Block::new(
                "b1",
                BlockKind::Paragraph,
                "c1#p1",
                "Hello world from an EPUB.",
            )],
        )],
    );
    doc.authors = vec!["Initial Author".to_string()];
    let epub_path = tmp.path().join("seed.epub");
    write_epub_file(&doc, &epub_path).unwrap();

    let extra_txt = tmp.path().join("notes.txt");
    fs::write(&extra_txt, "Companion plain text note.").unwrap();

    // Add book 1 (empty) and book 2 (with tags)
    run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args([
                "add",
                "--empty",
                "--title",
                "Dune",
                "--authors",
                "Frank Herbert",
                "--tags",
                "sci-fi,classic",
                "--series",
                "Chronicles",
                "--series-index",
                "1",
                "--publisher",
                "Chilton",
            ]),
    );
    run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args([
                "add",
                "--empty",
                "--title",
                "Neuromancer",
                "--authors",
                "William Gibson",
                "--tags",
                "cyberpunk,sci-fi",
            ]),
    );

    // 1. add_custom_column (underscore) + custom_columns (kebab alias)
    let created_col: Value = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["add_custom_column", "read", "Read", "bool", "--for-machine"]),
    ))
    .unwrap();
    assert_eq!(created_col["label"], "read");

    run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args([
                "add-custom-column",
                "shelves",
                "Shelves",
                "text",
                "--is-multiple",
            ]),
    );

    let cols: Vec<Value> = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["custom-columns", "--details", "--for-machine"]),
    ))
    .unwrap();
    assert_eq!(cols.len(), 2);

    // 2. set_custom + append
    run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["set_custom", "read", "1", "true"]),
    );
    run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["set-custom", "#shelves", "1", "favorites,desert"]),
    );
    run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["set_custom", "shelves", "1", "reread", "--append"]),
    );

    // 3. show_metadata (JSON + OPF)
    let meta: Value = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["show_metadata", "1", "--for-machine"]),
    ))
    .unwrap();
    assert_eq!(meta["title"], "Dune");
    assert_eq!(meta["custom_columns"]["#read"]["value"], true);
    assert_eq!(
        meta["custom_columns"]["#shelves"]["value"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    let opf = run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["show-metadata", "1", "--as-opf"]),
    );
    assert!(opf.contains("Dune"));
    assert!(opf.contains("Frank Herbert"));

    // 4. add_format + --dont-replace failure + embed_metadata + remove_format
    let attached: Value = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["add_format", "1", epub_path.to_str().unwrap(), "--for-machine"]),
    ))
    .unwrap();
    assert_eq!(attached["format"], "EPUB");

    let dup_status = Command::new(&calibredb)
        .args(["--with-library", lib.to_str().unwrap()])
        .args([
            "add-format",
            "1",
            epub_path.to_str().unwrap(),
            "--dont-replace",
        ])
        .output()
        .unwrap();
    assert!(!dup_status.status.success(), "--dont-replace should fail");

    run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["add_format", "1", extra_txt.to_str().unwrap()]),
    );

    // embed_metadata should update the EPUB's embedded title to "Dune"
    let embedded: Vec<Value> = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["embed_metadata", "1", "--for-machine"]),
    ))
    .unwrap();
    assert_eq!(embedded[0]["embedded_formats"], serde_json::json!(["EPUB"]));
    let updated_meta: Value = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["show_metadata", "1", "--for-machine"]),
    ))
    .unwrap();
    let stored_epub = updated_meta["formats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["format"] == "EPUB")
        .unwrap()["path"]
        .as_str()
        .unwrap();
    let reparsed_epub = parse_file(stored_epub.as_ref(), None).unwrap();
    assert_eq!(reparsed_epub.title, "Dune");

    // remove_format
    let removed: Value = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["remove_format", "1", "TXT", "--for-machine"]),
    ))
    .unwrap();
    assert_eq!(removed["removed"], true);
    assert_eq!(removed["deleted_file"], true);

    // 5. list_categories
    let cats: Vec<Value> = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args([
                "list_categories",
                "--categories",
                "authors,tags",
                "--item-count",
                "--for-machine",
            ]),
    ))
    .unwrap();
    assert_eq!(cats.len(), 2);

    // 6. fts_search & annotations (clean empty results on fresh library)
    let fts: Value = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args([
                "fts_search",
                "arrakis",
                "--include-annotations",
                "--for-machine",
            ]),
    ))
    .unwrap();
    assert_eq!(fts["hits"].as_array().unwrap().len(), 0);
    assert_eq!(fts["annotation_hits"].as_array().unwrap().len(), 0);

    let anns: Vec<Value> = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["annotations", "list", "--for-machine"]),
    ))
    .unwrap();
    assert!(anns.is_empty());

    let ann_search: Vec<Value> = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["annotations", "search", "spice", "--for-machine"]),
    ))
    .unwrap();
    assert!(ann_search.is_empty());

    // 7. saved_searches (verify existing command works with underscore alias)
    let saved: Value = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args([
                "saved_searches",
                "--save",
                "scifi",
                "--query",
                "tag:sci-fi",
                "--for-machine",
            ]),
    ))
    .unwrap();
    assert_eq!(saved["scifi"], "tag:sci-fi");

    // 8. virtual_libraries CRUD + search
    let vls: Value = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args([
                "virtual_libraries",
                "--save",
                "cyber",
                "--query",
                "tag:cyberpunk",
                "--for-machine",
            ]),
    ))
    .unwrap();
    assert_eq!(vls["cyber"], "tag:cyberpunk");

    let vl_hits: Vec<Value> = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["virtual-libraries", "--search", "cyber", "--for-machine"]),
    ))
    .unwrap();
    assert_eq!(vl_hits.len(), 1);
    assert_eq!(vl_hits[0]["title"], "Neuromancer");

    let vl_del: Value = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["virtual_libraries", "--delete", "cyber"]),
    ))
    .unwrap();
    assert_eq!(vl_del["deleted"], true);

    // 9. catalog (verify existing command)
    let csv = run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["catalog", "--format", "csv"]),
    );
    assert!(csv.contains("Dune"));
    assert!(csv.contains("Neuromancer"));
}

#[test]
fn ebook_convert_rs_writes_and_reads_tier3_formats() {
    let tmp = TempDir::new().unwrap();
    let input_txt = tmp.path().join("story.txt");
    fs::write(
        &input_txt,
        "Chapter One\n\nOnce upon a time in Rustland, the gears spun cleanly.\n",
    )
    .unwrap();

    let convert = bin_path("ebook-convert-rs");
    let out_pdf = tmp.path().join("story.pdf");
    let out_kepub = tmp.path().join("story.kepub");
    let out_kepub_epub = tmp.path().join("story.kepub.epub");
    let out_txtz = tmp.path().join("story.txtz");
    let out_rtf = tmp.path().join("story.rtf");
    let out_mobi = tmp.path().join("story.mobi");
    let out_azw3 = tmp.path().join("story.azw3");

    for target in [
        &out_pdf,
        &out_kepub,
        &out_kepub_epub,
        &out_txtz,
        &out_rtf,
        &out_mobi,
        &out_azw3,
    ] {
        run_ok(
            Command::new(&convert)
                .arg(&input_txt)
                .arg(target)
                .args(["--title", "Rustland Tales", "--author", "Ada Lovelace"]),
        );
    }

    let pdf_doc = parse_file(&out_pdf, None).unwrap();
    assert_eq!(pdf_doc.format, "PDF");
    assert_eq!(pdf_doc.title, "Rustland Tales");
    assert!(pdf_doc.chapters.iter().any(|c| c.text.contains("gears spun cleanly")));

    let kepub_doc = parse_file(&out_kepub, None).unwrap();
    assert_eq!(kepub_doc.title, "Rustland Tales");
    assert_eq!(kepub_doc.authors, vec!["Ada Lovelace"]);

    let kepub_epub_bytes = fs::read(&out_kepub_epub).unwrap();
    assert!(
        kepub_epub_bytes
            .windows(b"OEBPS/kobo.css".len())
            .any(|w| w == b"OEBPS/kobo.css"),
        "expected kobo.css entry in .kepub.epub"
    );

    let txtz_bytes = fs::read(&out_txtz).unwrap();
    let txtz_doc = parse_txtz_bytes(&txtz_bytes, "story.txtz").unwrap();
    assert_eq!(txtz_doc.title, "Rustland Tales");
    assert_eq!(txtz_doc.authors, vec!["Ada Lovelace"]);

    let rtf_bytes = fs::read(&out_rtf).unwrap();
    let rtf_doc = parse_rtf_bytes(&rtf_bytes, "story.rtf").unwrap();
    assert!(rtf_doc.chapters[0].text.contains("gears spun cleanly"));

    let mobi_doc = parse_file(&out_mobi, None).unwrap();
    assert_eq!(mobi_doc.format, "MOBI");
    assert_eq!(mobi_doc.title, "Rustland Tales");
    assert_eq!(mobi_doc.authors, vec!["Ada Lovelace"]);

    let azw3_doc = parse_file(&out_azw3, None).unwrap();
    assert_eq!(azw3_doc.format, "AZW3");
    assert_eq!(azw3_doc.title, "Rustland Tales");
}

#[test]
fn calibredb_rs_embed_metadata_multi_format() {
    let tmp = TempDir::new().unwrap();
    let lib = tmp.path().join("lib");
    let calibredb = bin_path("calibredb-rs");

    let mut doc = Document::new(
        "Old Title",
        "EPUB",
        vec![Chapter::from_blocks(
            "One",
            vec![Block::new("b1", BlockKind::Paragraph, "c1#p1", "Sample body.")],
        )],
    );
    doc.authors = vec!["Old Author".to_string()];

    let htmlz_path = tmp.path().join("seed.htmlz");
    let fb2_path = tmp.path().join("seed.fb2");
    let docx_path = tmp.path().join("seed.docx");
    let kepub_path = tmp.path().join("seed.kepub");
    let txtz_path = tmp.path().join("seed.txtz");
    write_htmlz_file(&doc, &htmlz_path).unwrap();
    write_fb2_file(&doc, &fb2_path).unwrap();
    write_docx_file(&doc, &docx_path).unwrap();
    write_kepub_file(&doc, &kepub_path).unwrap();
    write_txtz_file(&doc, &txtz_path).unwrap();

    run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args([
                "add",
                "--empty",
                "--title",
                "Hyperion",
                "--authors",
                "Dan Simmons",
                "--tags",
                "sci-fi",
            ]),
    );

    for path in [&htmlz_path, &fb2_path, &docx_path, &kepub_path, &txtz_path] {
        run_ok(
            Command::new(&calibredb)
                .args(["--with-library", lib.to_str().unwrap()])
                .args(["add_format", "1", path.to_str().unwrap()]),
        );
    }

    // Verify --only-formats restricts embedding cleanly
    let filtered: Vec<Value> = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args([
                "embed_metadata",
                "1",
                "--only-formats",
                "htmlz,fb2",
                "--for-machine",
            ]),
    ))
    .unwrap();
    let filt_list: Vec<&str> = filtered[0]["embedded_formats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(filt_list.contains(&"HTMLZ"));
    assert!(filt_list.contains(&"FB2"));
    assert_eq!(filt_list.len(), 2);

    // Embed all supported formats
    let embedded: Vec<Value> = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["embed_metadata", "1", "--for-machine"]),
    ))
    .unwrap();
    let list: Vec<&str> = embedded[0]["embedded_formats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for expected in ["HTMLZ", "FB2", "DOCX", "KEPUB", "TXTZ"] {
        assert!(list.contains(&expected), "missing {expected} in {list:?}");
    }

    let meta: Value = serde_json::from_str(&run_ok(
        Command::new(&calibredb)
            .args(["--with-library", lib.to_str().unwrap()])
            .args(["show_metadata", "1", "--for-machine"]),
    ))
    .unwrap();
    let find_fmt = |name: &str| -> String {
        meta["formats"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["format"] == name)
            .unwrap()["path"]
            .as_str()
            .unwrap()
            .to_string()
    };

    let h = parse_htmlz_bytes(&fs::read(find_fmt("HTMLZ")).unwrap(), "b.htmlz").unwrap();
    assert_eq!(h.title, "Hyperion");
    assert_eq!(h.authors, vec!["Dan Simmons"]);

    let f = parse_file(find_fmt("FB2").as_ref(), None).unwrap();
    assert_eq!(f.title, "Hyperion");
    assert_eq!(f.authors, vec!["Dan Simmons"]);

    let d = parse_file(find_fmt("DOCX").as_ref(), None).unwrap();
    assert_eq!(d.title, "Hyperion");
    assert_eq!(d.authors, vec!["Dan Simmons"]);

    let k_bytes = fs::read(find_fmt("KEPUB")).unwrap();
    let k = parse_bytes(&k_bytes, BookFormat::Epub, "b.kepub", None).unwrap();
    assert_eq!(k.title, "Hyperion");
    assert_eq!(k.authors, vec!["Dan Simmons"]);

    let t = parse_txtz_bytes(&fs::read(find_fmt("TXTZ")).unwrap(), "b.txtz").unwrap();
    assert_eq!(t.title, "Hyperion");
    assert_eq!(t.authors, vec!["Dan Simmons"]);
}
