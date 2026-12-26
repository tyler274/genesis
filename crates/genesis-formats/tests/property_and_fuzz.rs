#![deny(warnings)]
//! Deterministic property-based and adversarial fuzz-corpus tests for `genesis-formats`.
//!
//! Uses an in-file `SplitMix64` PRNG so the suite has zero extra dependencies and works
//! cleanly under `--offline`.

use std::panic::{AssertUnwindSafe, catch_unwind};

use genesis_formats::extra_formats::parse_rtf_bytes;
use genesis_formats::formats::cbz::parse_cbz_bytes;
use genesis_formats::formats::epub::parse_epub_bytes;
use genesis_formats::formats::fb2::parse_fb2_bytes;
use genesis_formats::formats::mobi::parse_mobi_bytes;
use genesis_formats::formats::pdf::parse_pdf_bytes;
use genesis_formats::formats::text::{parse_html_bytes, parse_markdown_bytes, parse_txt_bytes};
use genesis_formats::ir::{Block, BlockKind, coalesce_reader_blocks};
use genesis_formats::tweak_book::validate_epub_entry_name;

#[derive(Clone, Copy)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn gen_range(&mut self, upper: usize) -> usize {
        if upper == 0 {
            0
        } else {
            (self.next_u64() as usize) % upper
        }
    }

    fn gen_bool(&mut self, num: usize, den: usize) -> bool {
        self.gen_range(den) < num
    }

    fn choose<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.gen_range(items.len())]
    }

    fn gen_bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push((self.next_u64() & 0xff) as u8);
        }
        out
    }
}

fn normalize_scheme(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn is_forbidden_scheme(raw: &str) -> bool {
    let norm = normalize_scheme(raw);
    norm.starts_with("javascript:")
        || norm.starts_with("vbscript:")
        || norm.starts_with("data:")
}

fn extract_href_values(html: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let needle = "href=\"";
    let mut rest = html;
    while let Some(pos) = rest.find(needle) {
        let after = &rest[pos + needle.len()..];
        let Some(end) = after.find('"') else {
            break;
        };
        out.push(&after[..end]);
        rest = &after[end + 1..];
    }
    out
}

const ALL_KINDS: &[BlockKind] = &[
    BlockKind::Paragraph,
    BlockKind::Heading,
    BlockKind::Equation,
    BlockKind::Proof,
    BlockKind::Table,
    BlockKind::Figure,
    BlockKind::Caption,
    BlockKind::Note,
    BlockKind::Reference,
    BlockKind::SceneBreak,
];

const TEXT_POOL: &[&str] = &[
    "",
    " ",
    "  ",
    "Alice",
    "wonderland",
    "hello ",
    " world",
    "alpha <beta> & \"gamma\"",
    ",",
    ".",
    ";",
    ":",
    "!",
    "?",
    ", and then",
    ". Next",
    "; wait",
    ": indeed",
    "! Wow",
    "? Really",
    "’s",
    "'s",
    "”",
    ")",
    "مرحبا بالعالم",
    "שלום עולם",
    "日本語テキスト",
    "🚀✨📚",
    "café naïve résumé",
    "text\twith\ttabs",
    "line1\u{202E}rtl\u{202C}",
];

const SEPARATORS: &[&str] = &["", " ", "  ", "\t", "\n", "\n\n", " \n "];

const SAFE_HREFS: &[&str] = &[
    "",
    "#note-1",
    "ch2.xhtml#sec-3",
    "https://example.com/book?a=1&b=2",
    "http://localhost:8080/page",
    "mailto:reader@example.com",
];

const UNSAFE_HREFS: &[&str] = &[
    "javascript:alert(1)",
    "JAVASCRIPT:alert(1)",
    "JaVaScRiPt:alert(document.cookie)",
    "  javascript:void(0)  ",
    "java\tscript:alert(1)",
    "java\nscript:alert(1)",
    "java\r\nscript:alert(1)",
    "vbscript:msgbox(1)",
    "VbScRiPt:Execute(\"x\")",
    "  \tvbscript:foo",
    "data:text/html,<script>alert(1)</script>",
    "DATA:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==",
    "da\tta:text/plain,evil",
    "da\nta:text/html,evil",
    "\x01javascript:alert(1)",
    "java\x00script:alert(1)",
];

#[test]
fn prop_coalesce_reader_blocks_invariants_and_xss_safety() {
    let mut rng = SplitMix64::new(0xC0A1_E5CE_0001_CAFE);
    let iterations = 600usize;
    let closing_punct = [',', '.', ';', ':', '!', '?'];

    for iter in 0..iterations {
        let len = rng.gen_range(24);
        let mut blocks = Vec::with_capacity(len);
        for i in 0..len {
            let kind = *rng.choose(ALL_KINDS);
            let text = *rng.choose(TEXT_POOL);
            let mut b = Block::new(format!("b{i}"), kind, format!("ch.xhtml#b{i}"), text);
            b.separator = (*rng.choose(SEPARATORS)).to_string();
            b.emphasis = rng.gen_bool(1, 3);
            b.strong = rng.gen_bool(1, 3);
            b.href = if rng.gen_bool(1, 3) {
                if rng.gen_bool(1, 2) {
                    (*rng.choose(UNSAFE_HREFS)).to_string()
                } else {
                    (*rng.choose(SAFE_HREFS)).to_string()
                }
            } else {
                String::new()
            };
            blocks.push(b);
        }

        let coalesced = coalesce_reader_blocks(&blocks);

        // Sequential valid indices.
        for (expected_idx, out) in coalesced.iter().enumerate() {
            assert_eq!(
                out.index, expected_idx,
                "iter {iter}: non-sequential index at {expected_idx}"
            );

            // Never emit forbidden schemes in href or rendered HTML.
            if let Some(ref href) = out.href {
                assert!(
                    !is_forbidden_scheme(href),
                    "iter {iter}, block {expected_idx}: unsafe href leaked: {href:?}"
                );
            }
            if let Some(ref html) = out.html {
                for href_val in extract_href_values(html) {
                    assert!(
                        !is_forbidden_scheme(href_val),
                        "iter {iter}, block {expected_idx}: unsafe href in html leaked: {href_val:?}"
                    );
                }
                let lower = normalize_scheme(html);
                assert!(
                    !lower.contains("href=\"javascript:")
                        && !lower.contains("href=\"vbscript:")
                        && !lower.contains("href=\"data:"),
                    "iter {iter}, block {expected_idx}: forbidden scheme in rendered html: {html:?}"
                );
            }
        }

        // Check closing-punctuation spacing specifically on clean non-whitespace-ending runs.
        for _ in 0..1 {
            let clean_prefix = match rng.gen_range(5) {
                0 => "Alice",
                1 => "wonderland",
                2 => "مرحبا",
                3 => "🚀",
                _ => "chapter",
            };
            let punc = *rng.choose(&closing_punct);
            let mut b0 = Block::new("p0", BlockKind::Paragraph, "ch#p0", clean_prefix);
            b0.separator = "\n\n".to_string();
            b0.emphasis = rng.gen_bool(1, 2);
            b0.strong = rng.gen_bool(1, 2);

            let mut b1 = Block::new("p1", BlockKind::Paragraph, "ch#p1", format!("{punc} rest"));
            b1.separator = " ".to_string();

            let merged = coalesce_reader_blocks(&[b0, b1]);
            assert_eq!(merged.len(), 1, "iter {iter}: expected inline merge");
            let expected_no_space = format!("{clean_prefix}{punc}");
            assert!(
                merged[0].text.starts_with(&expected_no_space),
                "iter {iter}: stray space before '{punc}' in text: {:?}",
                merged[0].text
            );
            assert!(
                !merged[0].text.contains(&format!("{clean_prefix} {punc}")),
                "iter {iter}: stray space before '{punc}': {:?}",
                merged[0].text
            );
        }

        // Check trailing-space prefix merged into closing punctuation.
        let punc = *rng.choose(&closing_punct);
        let mut t0 = Block::new("t0", BlockKind::Paragraph, "ch#t0", "hello ");
        t0.separator = "\n\n".to_string();
        t0.emphasis = rng.gen_bool(1, 2);
        t0.strong = rng.gen_bool(1, 2);
        let mut t1 = Block::new("t1", BlockKind::Paragraph, "ch#t1", format!("{punc} world"));
        t1.separator = " ".to_string();
        let merged_t = coalesce_reader_blocks(&[t0.clone(), t1]);
        assert_eq!(merged_t.len(), 1);
        assert!(
            !merged_t[0].text.contains(&format!(" {punc}")),
            "iter {iter} (em={}, strong={}): stray space before '{punc}' after trailing-space run: text={:?}, html={:?}",
            t0.emphasis,
            t0.strong,
            merged_t[0].text,
            merged_t[0].html
        );
    }
}

#[test]
fn prop_coalesce_preserves_strong_vs_emphasis_distinctly() {
    let mut rng = SplitMix64::new(0x5700_E3F4_0002_BEEF);

    for iter in 0..300usize {
        let word = *rng.choose(&["bold", "italic", "both", "plain", "مرحبا", "✨"]);
        let mode = rng.gen_range(4);
        let (em, strong) = match mode {
            0 => (false, false),
            1 => (true, false),
            2 => (false, true),
            _ => (true, true),
        };
        let mut b = Block::new("s0", BlockKind::Paragraph, "ch#s0", word);
        b.emphasis = em;
        b.strong = strong;
        b.separator = "\n\n".to_string();

        let out = coalesce_reader_blocks(&[b]);
        assert_eq!(out.len(), 1, "iter {iter}");
        match (em, strong) {
            (false, false) => {
                assert!(
                    out[0].html.is_none(),
                    "iter {iter}: plain block should not set html: {:?}",
                    out[0].html
                );
            }
            (true, false) => {
                let html = out[0].html.as_deref().expect("emphasis must produce html");
                assert!(html.contains("<em>"), "iter {iter}: missing <em> in {html:?}");
                assert!(html.contains("</em>"), "iter {iter}: missing </em> in {html:?}");
                assert!(!html.contains("<strong>"), "iter {iter}: unexpected <strong> in {html:?}");
            }
            (false, true) => {
                let html = out[0].html.as_deref().expect("strong must produce html");
                assert!(html.contains("<strong>"), "iter {iter}: missing <strong> in {html:?}");
                assert!(html.contains("</strong>"), "iter {iter}: missing </strong> in {html:?}");
                assert!(!html.contains("<em>"), "iter {iter}: unexpected <em> in {html:?}");
            }
            (true, true) => {
                let html = out[0].html.as_deref().expect("strong+em must produce html");
                assert!(html.contains("<em>"), "iter {iter}: missing <em> in {html:?}");
                assert!(html.contains("<strong>"), "iter {iter}: missing <strong> in {html:?}");
            }
        }
    }
}

#[test]
fn prop_validate_epub_entry_name_adversarial_corpus() {
    let mut rng = SplitMix64::new(0xE90B_DA7A_0003_1337);

    // Deterministic curated adversarial paths that MUST be rejected.
    let must_reject = [
        "",
        ".",
        "..",
        "./.",
        "./..",
        "../..",
        "../etc/passwd",
        "a/../b",
        "OEBPS/../../secret.txt",
        "a/b/c/../../../d",
        "/etc/passwd",
        "/OEBPS/content.opf",
        "/",
        "//server/share/file",
        "\\",
        "OEBPS\\content.opf",
        "a\\..\\b",
        "C:\\Windows\\System32\\cmd.exe",
        "c:\\secret.txt",
        "\\\\server\\share\\x",
        "OEBPS/ch1.xhtml\0.txt",
        "\0",
        "a/\0/b",
        "../\0",
        "OEBPS/./.",
        "./././",
    ];

    for bad in must_reject {
        assert!(
            validate_epub_entry_name(bad).is_err(),
            "expected validate_epub_entry_name({bad:?}) to reject"
        );
    }

    // Additional adversarial paths (control chars, percent-encoding, homoglyphs, a/./b)
    // tested for panic-freedom and contract observation.
    let extra_adversarial = [
        "a/./b",
        "./OEBPS/ch1.xhtml",
        "OEBPS/%2e%2e/secret.txt",
        "%2e%2e/%2e%2e/etc/passwd",
        "..%2f..%2fetc/passwd",
        "%2fetc%2fpasswd",
        "OEBPS/file\nname.xhtml",
        "OEBPS/file\rname.xhtml",
        "OEBPS/file\tname.xhtml",
        "OEBPS/file\x07.xhtml",
        "OEBPS/file\x1f.xhtml",
        "OEBPS/file\x7f.xhtml",
        "OEBPS/\u{FF0E}\u{FF0E}/secret", // fullwidth dots
        "OEBPS/\u{2025}/secret",         // two-dot leader
        "\u{FF0F}etc/passwd",            // fullwidth solidus
        "OEBPS\u{FF3C}content.opf",      // fullwidth reverse solidus
        "C:/Windows/win.ini",
        "OEBPS/ch\u{202E}txt.xhtml",
    ];
    for p in extra_adversarial {
        let _ = validate_epub_entry_name(p);
    }

    // 1,200 randomized adversarial paths.
    let seg_tokens = [
        "..",
        ".",
        "OEBPS",
        "text",
        "ch1.xhtml",
        "meta.opf",
        "",
        "a\0b",
        "a\\b",
        "%2e%2e",
        "%2f",
        "\u{FF0E}\u{FF0E}",
        "\u{2025}",
        "\u{FF0F}",
        "\u{FF3C}",
        "C:",
        "x\ny",
        "x\ry",
        "x\x01y",
        "dir",
        "café",
        "📚",
        "مرحبا",
    ];
    let seps = ["/", "/", "/", "\\", "//", "/./", "/../"];

    for iter in 0..1_200usize {
        let depth = 1 + rng.gen_range(5);
        let mut candidate = String::new();
        if rng.gen_bool(1, 5) {
            candidate.push(*rng.choose(&['/', '\\']));
        }
        for d in 0..depth {
            if d > 0 {
                candidate.push_str(rng.choose(&seps));
            }
            candidate.push_str(rng.choose(&seg_tokens));
        }

        let res = validate_epub_entry_name(&candidate);
        let has_traversal_or_forbidden = candidate.is_empty()
            || candidate.contains('\0')
            || candidate.contains('\\')
            || candidate.starts_with('/')
            || candidate.split('/').any(|s| s == "..")
            || candidate
                .split('/')
                .all(|s| s.is_empty() || s == ".");

        if has_traversal_or_forbidden {
            assert!(
                res.is_err(),
                "iter {iter}: traversal/absolute/NUL/backslash path MUST be rejected: {candidate:?}"
            );
        }
    }
}

fn build_fuzz_corpus() -> Vec<(&'static str, Vec<u8>)> {
    let mut rng = SplitMix64::new(0xF022_C029_0004_ABCD);
    let mut corpus: Vec<(&'static str, Vec<u8>)> = Vec::new();

    // Structural edge cases.
    corpus.push(("empty", Vec::new()));
    corpus.push(("single_nul", vec![0]));
    corpus.push(("nul_256", vec![0; 256]));
    corpus.push(("nul_4096", vec![0; 4096]));
    corpus.push(("ff_256", vec![0xff; 256]));

    // Magic headers & truncated skeletons.
    corpus.push(("pdf_magic_only", b"%PDF-".to_vec()));
    corpus.push(("pdf_header_no_eof", b"%PDF-1.7\n1 0 obj\n<< /Length 999999999 >>\nstream\n".to_vec()));
    corpus.push(("pdf_giant_obj", b"%PDF-1.4\n999999999999 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\ntrailer\n<< /Root 1 0 R >>\nstartxref\n9999999999\n%%EOF".to_vec()));
    corpus.push(("zip_magic_only", b"PK\x03\x04".to_vec()));
    corpus.push(("zip_giant_sizes", {
        let mut v = b"PK\x03\x04".to_vec();
        v.extend_from_slice(&[0xff; 40]);
        v
    }));
    corpus.push(("mobi_magic_only", {
        let mut v = vec![0u8; 78];
        v[60..68].copy_from_slice(b"BOOKMOBI");
        v[76..78].copy_from_slice(&[0xff, 0xff]); // giant record count
        v
    }));
    corpus.push(("mobi_textread_giant", {
        let mut v = vec![0u8; 128];
        v[60..68].copy_from_slice(b"TEXTREAD");
        v[76..78].copy_from_slice(&[0x00, 0x10]);
        for i in 0..16usize {
            let off = 78 + i * 8;
            if off + 4 <= v.len() {
                v[off..off + 4].copy_from_slice(&0xffff_ff00u32.to_be_bytes());
            }
        }
        v
    }));
    corpus.push(("rtf_magic_only", b"{\\rtf".to_vec()));
    corpus.push(("rtf_deep_nest", {
        let mut v = b"{\\rtf1\\ansi ".to_vec();
        v.extend(std::iter::repeat_n(b'{', 400));
        v.extend_from_slice(b"\\u999999?\\'ZZ\\*\\foo999999999999");
        v.extend(std::iter::repeat_n(b'}', 200));
        v
    }));
    corpus.push(("rtf_giant_uc", b"{\\rtf1\\uc2147483647 hello \\u-999999999? world}".to_vec()));
    corpus.push(("html_deep_nest", {
        let mut s = String::from("<!DOCTYPE html><html><body>");
        for _ in 0..250 {
            s.push_str("<div><span>");
        }
        s.push_str("<script>alert(1)</script><p>hi</p>");
        for _ in 0..250 {
            s.push_str("</span></div>");
        }
        s.push_str("</body></html>");
        s.into_bytes()
    }));
    corpus.push(("fb2_deep_nest", {
        let mut s = String::from("<FictionBook><body>");
        for _ in 0..150 {
            s.push_str("<section>");
        }
        s.push_str("<p>deep</p>");
        for _ in 0..150 {
            s.push_str("</section>");
        }
        s.push_str("</body></FictionBook>");
        s.into_bytes()
    }));
    corpus.push(("fb2_bad_encoding", b"<?xml version=\"1.0\" encoding=\"windows-1251\"?><FictionBook><body><p>\x80\xff\xfe</p></body></FictionBook>".to_vec()));
    corpus.push(("md_deep_quotes", {
        let mut s = String::new();
        for _ in 0..200 {
            s.push_str("> ");
        }
        s.push_str("# Heading\n\n");
        for _ in 0..100 {
            s.push_str("[a](");
        }
        s.push_str("javascript:alert(1)");
        s.into_bytes()
    }));
    corpus.push(("invalid_utf8_bom", b"\xEF\xBB\xBF\xFF\xFE\x00\x80\xC0\xAF\xED\xA0\x80".to_vec()));
    corpus.push(("utf16_le_odd", b"\xFF\xFE\x41\x00\x42".to_vec()));
    corpus.push(("utf16_be_odd", b"\xFE\xFF\x00\x41\x00".to_vec()));

    // Bit-flipped copies of skeleton headers.
    let seeds: &[&[u8]] = &[
        b"%PDF-1.7\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Count 1/Kids[]>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF",
        b"<?xml version=\"1.0\"?><FictionBook><description><title-info><book-title>T</book-title></title-info></description><body><section><title><p>Ch</p></title><p>Hello</p></section></body></FictionBook>",
        b"<html><head><title>T</title></head><body><h1>Ch</h1><p>Hello <b>world</b></p></body></html>",
        b"{\\rtf1\\ansi\\deff0 {\\fonttbl {\\f0 Courier;}} Hello \\par world}",
    ];
    for base in seeds {
        for _ in 0..10 {
            let mut mutated = base.to_vec();
            let flips = 1 + rng.gen_range(5);
            for _ in 0..flips {
                let idx = rng.gen_range(mutated.len());
                mutated[idx] ^= 1u8 << rng.gen_range(8);
            }
            corpus.push(("bitflip", mutated));
        }
        // Truncated prefixes.
        let cut = rng.gen_range(base.len());
        corpus.push(("truncated", base[..cut].to_vec()));
    }

    // 100 pseudo-random byte slices.
    for _ in 0..100 {
        let len = rng.gen_range(512);
        corpus.push(("random", rng.gen_bytes(len)));
    }

    corpus
}

#[test]
fn fuzz_all_format_parsers_panic_free() {
    let corpus = build_fuzz_corpus();

    type FuzzParser = (&'static str, fn(&[u8]));
    for (idx, (label, bytes)) in corpus.iter().enumerate() {
        let parsers: [FuzzParser; 9] = [
            ("parse_html_bytes", |b| {
                let _ = parse_html_bytes(b, "fuzz.html");
            }),
            ("parse_markdown_bytes", |b| {
                let _ = parse_markdown_bytes(b, "fuzz.md");
            }),
            ("parse_epub_bytes", |b| {
                let _ = parse_epub_bytes(b, "fuzz.epub");
            }),
            ("parse_pdf_bytes", |b| {
                let _ = parse_pdf_bytes(b, "fuzz.pdf", None);
            }),
            ("parse_mobi_bytes", |b| {
                let _ = parse_mobi_bytes(b, "fuzz.mobi");
            }),
            ("parse_fb2_bytes", |b| {
                let _ = parse_fb2_bytes(b, "fuzz.fb2");
            }),
            ("parse_rtf_bytes", |b| {
                let _ = parse_rtf_bytes(b, "fuzz.rtf");
            }),
            ("parse_cbz_bytes", |b| {
                let _ = parse_cbz_bytes(b, "fuzz.cbz", None);
            }),
            ("parse_txt_bytes", |b| {
                let _ = parse_txt_bytes(b, "fuzz.txt");
            }),
        ];

        for (parser_name, run) in parsers {
            let result = catch_unwind(AssertUnwindSafe(|| run(bytes)));
            assert!(
                result.is_ok(),
                "{parser_name} panicked on corpus[{idx}] ({label}, len={})",
                bytes.len()
            );
        }
    }
}
