use std::collections::{BTreeMap, HashSet};

use calibre_i18n::{
    DiacriticDisplayMode, RubyDisplayMode, TextDirection, WORLD_LANGUAGES, analyze_script,
    builtin_locale_bundle, builtin_locale_codes, filter_diacritics, filter_languages,
    flatten_ruby_for_tts, global_population_coverage_pct, lookup_language, lookup_ui_string,
    lookup_with_override, normalize_for_multilingual_search, parse_ruby_text, render_ruby_html,
};

#[test]
fn language_catalog_coverage_and_uniqueness() {
    assert!(
        WORLD_LANGUAGES.len() >= 125,
        "expected >= 125 languages, got {}",
        WORLD_LANGUAGES.len()
    );

    let mut seen = HashSet::new();
    for spec in WORLD_LANGUAGES {
        assert!(
            seen.insert(spec.code),
            "duplicate language code detected: {}",
            spec.code
        );
        assert!(!spec.english_name.is_empty());
        assert!(!spec.native_name.is_empty());
        assert!(!spec.font_stack.is_empty());
    }

    let pct = global_population_coverage_pct();
    assert!(
        (99.0..100.0).contains(&pct),
        "expected population coverage in [99.0, 100.0), got {pct}"
    );
}

#[test]
fn required_semitic_tonal_cjk_and_classical_languages_present() {
    let semitic = ["ar", "he", "arc", "syr", "am", "ti", "mt"];
    for code in semitic {
        let lang = lookup_language(code).unwrap_or_else(|| panic!("missing semitic {code}"));
        assert!(lang.is_semitic, "{code} must be flagged is_semitic");
    }

    let tonal = [
        "zh-Hans", "zh-Hant", "yue", "vi", "th", "lo", "my", "yo", "ig", "tw", "ha", "zu", "xh",
        "pa", "bo", "nv", "hmn", "sn", "st", "ln",
    ];
    for code in tonal {
        let lang = lookup_language(code).unwrap_or_else(|| panic!("missing tonal {code}"));
        assert!(lang.is_tonal, "{code} must be flagged is_tonal");
    }

    let cjk_ruby = ["ja", "zh-Hans", "zh-Hant", "yue", "ko"];
    for code in cjk_ruby {
        let lang = lookup_language(code).unwrap_or_else(|| panic!("missing cjk {code}"));
        assert!(lang.supports_ruby_annotations, "{code} must support ruby");
        assert!(lang.supports_vertical_rl, "{code} must support vertical_rl");
    }

    for code in ["la", "grc", "sa", "pi", "yi"] {
        assert!(lookup_language(code).is_some(), "missing classical/heritage {code}");
    }
    assert_eq!(lookup_language("la").unwrap().estimated_speakers_millions, 0.0);
    assert_eq!(lookup_language("he_IL").unwrap().code, "he");

    let rtl_semitic = filter_languages("", true, true, false, false);
    assert!(rtl_semitic.iter().any(|l| l.code == "he"));
    assert!(rtl_semitic.iter().any(|l| l.code == "ar"));
    assert!(rtl_semitic.iter().any(|l| l.code == "syr"));
    assert!(!rtl_semitic.iter().any(|l| l.code == "am"));

    let ruby_langs = filter_languages("", false, false, false, true);
    assert!(ruby_langs.len() >= 5);
    assert!(filter_languages("japanese", false, false, false, false).iter().any(|l| l.code == "ja"));
}

#[test]
fn hebrew_genesis_cantillation_and_niqqud_modes() {
    let genesis = "בְּרֵאשִׁ֖ית בָּרָ֣א אֱלֹהִ֑ים";

    let full = filter_diacritics(genesis, DiacriticDisplayMode::Full);
    assert_eq!(full, genesis);

    let vowels = filter_diacritics(genesis, DiacriticDisplayMode::VowelsOnly);
    assert_ne!(vowels, genesis);
    // Te'amim (U+0596, U+05A3, U+0591) must be stripped:
    assert!(!vowels.contains('\u{0596}'));
    assert!(!vowels.contains('\u{05A3}'));
    assert!(!vowels.contains('\u{0591}'));
    // Niqqud (sheva U+05B0, tsere U+05B5, qamats U+05B8, etc.) must remain:
    assert!(vowels.contains('\u{05B0}'));
    assert!(vowels.contains('\u{05B5}'));
    assert!(vowels.contains('\u{05B8}'));

    let plain = filter_diacritics(genesis, DiacriticDisplayMode::ConsonantalPlain);
    assert_eq!(plain, "בראשית ברא אלהים");
    assert_eq!(normalize_for_multilingual_search(genesis), "בראשית ברא אלהים");

    let analysis = analyze_script(genesis);
    assert!(analysis.has_rtl);
    assert!(analysis.has_hebrew);
    assert_eq!(analysis.recommended_direction, TextDirection::Rtl);
    assert_eq!(analysis.cantillation_mark_count, 3);
    assert!(analysis.vocalization_mark_count >= 10);
}

#[test]
fn arabic_syriac_vedic_and_vietnamese_scripts() {
    let basmala = "بِسْمِ ٱللَّٰهِ ٱلرَّحْمَٰنِ ٱلرَّحِيمِ";
    let with_waqf = format!("{basmala}\u{06D6}");

    let vowels = filter_diacritics(&with_waqf, DiacriticDisplayMode::VowelsOnly);
    assert!(!vowels.contains('\u{06D6}'), "Qur'anic waqf should be stripped");
    assert!(vowels.contains('\u{0650}'), "Arabic kasra should be kept");
    assert!(vowels.contains('\u{0670}'), "Superscript alef should be kept");

    let plain = filter_diacritics(&with_waqf, DiacriticDisplayMode::ConsonantalPlain);
    assert!(!plain.contains('\u{0650}'));
    assert!(!plain.contains('\u{0670}'));
    assert!(plain.contains('ب'));

    let ar_analysis = analyze_script(&with_waqf);
    assert!(ar_analysis.has_arabic);
    assert!(ar_analysis.has_rtl);
    assert_eq!(ar_analysis.cantillation_mark_count, 1);
    assert!(ar_analysis.vocalization_mark_count > 5);

    // Search folds alef wasla and strips diacritics
    assert!(normalize_for_multilingual_search(basmala).contains("بسم الله"));

    // Syriac vocalization points
    let syriac = "ܫܠܳܡܳܐ"; // U+0733 (pethaha) / U+0738 etc.
    let syr_plain = filter_diacritics(syriac, DiacriticDisplayMode::ConsonantalPlain);
    assert_eq!(syr_plain, "ܫܠܡܐ");
    assert!(analyze_script(syriac).has_syriac);

    // Vedic svara stripped in VowelsOnly
    let vedic = "अ॒ग्निमी॑ळे"; // U+0952, U+0951
    let vedic_v = filter_diacritics(vedic, DiacriticDisplayMode::VowelsOnly);
    assert!(!vedic_v.contains('\u{0951}'));
    assert!(!vedic_v.contains('\u{0952}'));

    // Vietnamese tonal analysis
    let vn = "Tiếng Việt có dấu thanh";
    let vn_analysis = analyze_script(vn);
    assert!(vn_analysis.has_tonal_marks);
    assert_eq!(vn_analysis.recommended_direction, TextDirection::Ltr);

    // Case-folding across Latin/Greek/Cyrillic
    assert_eq!(normalize_for_multilingual_search("ПРИВЕТ ΕΛΛΑΔΑ Hello"), "привет ελλαδα hello");
}

#[test]
fn japanese_furigana_ruby_modes_xss_and_tts() {
    let sample = "｜日本語《にほんご》の<ruby>本<rt>ほん</rt></ruby>";
    let segs = parse_ruby_text(sample);
    assert_eq!(segs.len(), 3);
    assert_eq!(segs[0].base, "日本語");
    assert_eq!(segs[0].reading.as_deref(), Some("にほんご"));
    assert_eq!(segs[1].base, "の");
    assert_eq!(segs[1].reading, None);
    assert_eq!(segs[2].base, "本");
    assert_eq!(segs[2].reading.as_deref(), Some("ほん"));

    assert_eq!(
        render_ruby_html(&segs, RubyDisplayMode::ShowAbove),
        "<ruby>日本語<rp>(</rp><rt>にほんご</rt><rp>)</rp></ruby>の<ruby>本<rp>(</rp><rt>ほん</rt><rp>)</rp></ruby>"
    );
    assert_eq!(
        render_ruby_html(&segs, RubyDisplayMode::InlineParentheses),
        "日本語(にほんご)の本(ほん)"
    );
    assert_eq!(
        render_ruby_html(&segs, RubyDisplayMode::Hidden),
        "日本語の本"
    );
    assert_eq!(flatten_ruby_for_tts(sample), "にほんごのほん");

    // Un-piped CJK 《reading》, bracket [reading], and <rp> stripping
    assert_eq!(flatten_ruby_for_tts("漢字《かんじ》と東京[とうきょう]"), "かんじととうきょう");
    assert_eq!(
        flatten_ruby_for_tts("<ruby>漢<rp>(</rp><rt>かん</rt><rp>)</rp></ruby>"),
        "かん"
    );

    // XSS escaping
    let xss = parse_ruby_text("｜<script>《alert(\"x\")》");
    let html = render_ruby_html(&xss, RubyDisplayMode::ShowAbove);
    assert!(!html.contains("<script>"));
    assert!(html.contains("&lt;script&gt;"));
    assert!(html.contains("&quot;x&quot;"));

    let jp_analysis = analyze_script(sample);
    assert!(jp_analysis.has_cjk);
    assert!(jp_analysis.has_kana);
    assert!(jp_analysis.has_ruby_markup);
}

#[test]
fn builtin_locales_rtl_and_fallbacks() {
    let codes = builtin_locale_codes();
    assert!(codes.len() >= 30, "expected >= 30 locales, got {}", codes.len());

    let en = builtin_locale_bundle("en").expect("en bundle");
    assert!(en.strings.len() >= 30);

    for code in codes {
        let bundle = builtin_locale_bundle(code).unwrap_or_else(|| panic!("missing bundle {code}"));
        assert_eq!(
            bundle.strings.len(),
            en.strings.len(),
            "locale {code} should match English key count"
        );
        for key in en.strings.keys() {
            let val = bundle.strings.get(key).expect("key exists");
            assert!(!val.trim().is_empty(), "empty value for {code}:{key}");
            if en.strings[key].contains("{count}") {
                assert!(
                    val.contains("{count}"),
                    "locale {code} key {key} lost {{count}} placeholder: {val}"
                );
            }
        }
    }

    for rtl in ["ar", "he", "fa", "ur", "syr"] {
        assert_eq!(
            builtin_locale_bundle(rtl).unwrap().direction,
            TextDirection::Rtl,
            "{rtl} must be RTL"
        );
    }

    // Exact -> base subtag -> English fallback
    assert_eq!(lookup_ui_string("he-IL", "nav.library"), "ספרייה");
    assert_eq!(lookup_ui_string("xx-UNKNOWN", "nav.library"), "Library");
    assert_eq!(lookup_ui_string("en", "missing.key"), "");

    let mut overrides = BTreeMap::new();
    overrides.insert("nav.library".to_string(), "Custom Library".to_string());
    assert_eq!(lookup_with_override("es", "nav.library", Some(&overrides)), "Custom Library");
    assert_eq!(lookup_with_override("es", "nav.studio", Some(&overrides)), "Estudio");
}

#[cfg(feature = "native")]
mod native_tests {
    use std::collections::BTreeMap;

    use calibre_i18n::{
        DEFAULT_GEMINI_MODEL, GeminiTranslator, LocaleBundle, LocaleBundleCache,
        RECOMMENDED_GEMINI_TRANSLATION_MODELS, TextDirection, TranslationBackend,
        TranslationRequest,
    };
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> (String, String, String) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end;
        loop {
            let n = stream.read(&mut chunk).await.expect("read request");
            assert!(n > 0, "unexpected EOF reading request");
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = pos + 4;
                break;
            }
        }
        let headers_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let content_length = headers_str
            .lines()
            .find_map(|line| {
                let (name, val) = line.split_once(':')?;
                if name.eq_ignore_ascii_case("content-length") {
                    val.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);

        while buf.len() < header_end + content_length {
            let n = stream.read(&mut chunk).await.expect("read body");
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }

        let first_line = headers_str.lines().next().unwrap_or("").to_string();
        let body = String::from_utf8_lossy(&buf[header_end..header_end + content_length]).to_string();
        (first_line, headers_str, body)
    }

    #[tokio::test]
    async fn gemini_translator_mock_interactions_api() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let (request_line, headers, body) = read_http_request(&mut stream).await;

            assert!(
                request_line.starts_with("POST /v1beta/interactions "),
                "unexpected request line: {request_line}"
            );
            assert!(
                headers.to_ascii_lowercase().contains("x-goog-api-key: test-gemini-key"),
                "missing x-goog-api-key header: {headers}"
            );

            let parsed: Value = serde_json::from_str(&body).expect("request JSON");
            assert_eq!(parsed["model"], DEFAULT_GEMINI_MODEL);
            assert_eq!(parsed["model"], "gemini-4-neon");
            assert_eq!(
                RECOMMENDED_GEMINI_TRANSLATION_MODELS,
                &["gemini-4-neon", "gemini-4-helium"]
            );

            let inner = json!({
                "translated_text": "日本語の本",
                "ruby_html": "<ruby>日本語<rp>(</rp><rt>にほんご</rt><rp>)</rp></ruby>の<ruby>本<rp>(</rp><rt>ほん</rt><rp>)</rp></ruby>",
                "tts_phonetic_text": "にほんごのほん",
                "detected_source_lang": "en",
                "linguistic_notes": ["Added furigana for JLPT N5-N4 kanji."]
            });
            let envelope = json!({
                "steps": [
                    {
                        "type": "model_output",
                        "content": [
                            {
                                "type": "text",
                                "text": serde_json::to_string(&inner).unwrap()
                            }
                        ]
                    }
                ]
            });
            let resp_body = serde_json::to_string(&envelope).unwrap();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            stream.write_all(response.as_bytes()).await.expect("write resp");
        });

        let client = GeminiTranslator::new("test-gemini-key")
            .with_base_url(format!("http://{addr}"));
        let req = TranslationRequest {
            text: "A Japanese book".to_string(),
            source_lang: Some("en".to_string()),
            target_lang: "ja".to_string(),
            include_furigana: true,
            include_vocalization: false,
            preserve_cantillation: false,
            preserve_tones: false,
            context: Some("UI demo".to_string()),
        };

        let resp = client.translate(&req).await.expect("translate ok");
        assert_eq!(resp.translated_text, "日本語の本");
        assert_eq!(resp.tts_phonetic_text, "にほんごのほん");
        assert_eq!(resp.provider_used, "gemini");
        assert_eq!(resp.model_used, "gemini-4-neon");
        assert_eq!(resp.direction, TextDirection::Ltr);
        assert!(resp.ruby_html.as_deref().unwrap().contains("<rt>にほんご</rt>"));

        server.await.expect("server task");
    }

    #[test]
    fn locale_bundle_cache_roundtrip_and_merge() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = LocaleBundleCache::new(dir.path());

        assert!(cache.load("he").expect("load empty").is_none());
        assert!(cache.bundle_path("../etc/passwd").is_err());

        let mut strings = BTreeMap::new();
        strings.insert("nav.library".to_string(), "ספרייה מותאמת".to_string());
        strings.insert("custom.greeting".to_string(), "שלום".to_string());
        let bundle = LocaleBundle {
            lang: "he".to_string(),
            direction: TextDirection::Rtl,
            strings,
        };

        let saved_path = cache.save(&bundle).expect("save");
        assert!(saved_path.exists());

        let loaded = cache.load("he").expect("load").expect("present");
        assert_eq!(loaded, bundle);

        let merged = cache
            .merge_with_builtin("he")
            .expect("merge")
            .expect("merged present");
        assert_eq!(merged.strings["nav.library"], "ספרייה מותאמת");
        assert_eq!(merged.strings["custom.greeting"], "שלום");
        assert_eq!(merged.strings["nav.studio"], "אולפן");
    }
}
