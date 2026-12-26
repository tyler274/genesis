#![deny(warnings)]
//! Deterministic property-based and adversarial fuzz-corpus tests for `genesis-studio`.
//!
//! Uses an in-file `SplitMix64` PRNG so the suite has zero extra dependencies and works
//! cleanly under `--offline`.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

use genesis_formats::{Passage, PassageKind};
use genesis_studio::{
    ALLOWED_INTENSITIES, ALLOWED_PAUSES_MS, Baseline, CastMember, ChatMessage, ChunkStatus,
    CueNode, CueSpec, DirectionConfig, EditCommand, Mood, Pace, RawCharacter, RawCue,
    RevisionRequest, StudioSession, TakeVersion, adaptive_num_ctx, apply_pronunciations, check_cues,
    merge_cast, parse_libretto, validate_pronunciation_token,
};
use chrono::Utc;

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
}

fn make_take(take_number: u32, cue: &CueSpec) -> TakeVersion {
    TakeVersion {
        take_number,
        created_at: Utc::now(),
        audio_ref: format!("take_{take_number}.wav"),
        duration_ms: 1000 + take_number as u64 * 100,
        sample_rate: 24_000,
        seed: Some(take_number as u64),
        cue: cue.clone(),
        spoken_text: "sample".to_string(),
        reason: "prop-test".to_string(),
        is_verified: take_number.is_multiple_of(2),
    }
}

fn make_session(rng: &mut SplitMix64) -> StudioSession {
    let cue_count = 3 + rng.gen_range(4);
    let mut cues = Vec::with_capacity(cue_count);
    let mut cursor = 0usize;
    for i in 0..cue_count {
        let text = format!("Line {i}");
        let start = cursor;
        let end = start + text.len();
        cursor = end + 1;
        let scene = if i < cue_count / 2 { "s1" } else { "s2" };
        let chunk_id = format!("c{i}");
        let cue = CueSpec::neutral(&chunk_id, scene);
        let mut node = CueNode {
            chunk_id,
            chapter_index: 0,
            chapter_title: "Chapter 1".to_string(),
            scene: scene.to_string(),
            index: i,
            is_dialogue: i % 2 == 1,
            turn: String::new(),
            text,
            source_start: start,
            source_end: end,
            source_utf16_start: start,
            source_utf16_end: end,
            cue,
            status: ChunkStatus::Pending,
            reason: String::new(),
            takes: Vec::new(),
            active_take: 0,
            user_override: false,
        };
        let take_count = rng.gen_range(4);
        for t in 0..take_count {
            node.takes.push(make_take(t as u32 + 1, &node.cue));
        }
        if take_count > 0 {
            node.active_take = rng.gen_range(take_count);
        }
        cues.push(node);
    }

    let mut session = StudioSession::with_cues("Prop Book", DirectionConfig::default(), cues)
        .expect("initial session invariants");
    session
        .apply_edit(EditCommand::UpsertCast {
            member: CastMember::new("Alice", Baseline::Bright),
        })
        .expect("seed cast");
    session
        .apply_edit(EditCommand::UpsertCast {
            member: CastMember::new("Bob", Baseline::Low),
        })
        .expect("seed cast");
    session
}

#[test]
fn prop_studio_session_stateful_undo_redo_invariants() {
    let mut rng = SplitMix64::new(0x57AD_105E_5510_0001);
    let speakers = ["narrator", "Alice", "Bob", "GhostSpeaker"];
    let valid_terms = ["Alice", "café", "O'Brien", "re-enter", "naïve"];
    let bad_terms = ["", "123", "bad!", "two words", "-leading", "trailing-"];

    for seq in 0..600usize {
        let mut session = make_session(&mut rng);
        let chunk_ids: Vec<String> = session.cues.iter().map(|c| c.chunk_id.clone()).collect();
        let steps = 10 + rng.gen_range(25);

        for step in 0..steps {
            let before_snap = session.snapshot();
            let before_undo = session.undo_depth();
            let before_redo = session.redo_depth();

            let action = rng.gen_range(10);
            match action {
                0..=2 => {
                    // select_take (valid or invalid chunk / index)
                    let cid = if rng.gen_bool(1, 5) {
                        "nonexistent"
                    } else {
                        rng.choose(&chunk_ids).as_str()
                    };
                    let idx = if rng.gen_bool(1, 3) {
                        rng.gen_range(20)
                    } else {
                        rng.gen_range(4)
                    };
                    match session.select_take(cid, idx) {
                        Ok(_) => {
                            assert_eq!(session.undo_depth(), before_undo + 1, "seq {seq} step {step}");
                            assert_eq!(session.redo_depth(), 0, "seq {seq} step {step}");
                        }
                        Err(_) => {
                            assert_eq!(session.undo_depth(), before_undo);
                            assert_eq!(session.redo_depth(), before_redo);
                        }
                    }
                }
                3..=5 => {
                    // apply_revision_cue (valid or invalid chunk / controls / speaker)
                    let cid = if rng.gen_bool(1, 5) {
                        "missing-chunk".to_string()
                    } else {
                        rng.choose(&chunk_ids).clone()
                    };
                    let mut req = RevisionRequest::new(cid);
                    if rng.gen_bool(1, 2) {
                        req.speaker = Some((*rng.choose(&speakers)).to_string());
                    }
                    if rng.gen_bool(1, 2) {
                        req.mood = Some(*rng.choose(Mood::ALL));
                    }
                    if rng.gen_bool(1, 2) {
                        req.intensity = Some(if rng.gen_bool(1, 5) {
                            9
                        } else {
                            *rng.choose(ALLOWED_INTENSITIES)
                        });
                    }
                    if rng.gen_bool(1, 2) {
                        req.pace = Some(*rng.choose(Pace::ALL));
                    }
                    if rng.gen_bool(1, 2) {
                        req.pause_ms = Some(if rng.gen_bool(1, 5) {
                            777
                        } else {
                            *rng.choose(ALLOWED_PAUSES_MS)
                        });
                    }
                    if rng.gen_bool(1, 4) {
                        req.text_override = Some("revised text".to_string());
                    } else if rng.gen_bool(1, 4) {
                        req.clear_text_override = true;
                    }

                    match session.apply_revision_cue(&req) {
                        Ok(_) => {
                            assert_eq!(session.undo_depth(), before_undo + 1);
                            assert_eq!(session.redo_depth(), 0);
                            // Exact undo -> redo round-trip restoration (compare state fields;
                            // redo_depth intentionally increments on undo after a redo-clearing edit).
                            let after_snap = session.snapshot();
                            assert!(session.undo().is_some());
                            let mut undone_snap = session.snapshot();
                            undone_snap.redo_depth = before_snap.redo_depth;
                            assert_eq!(undone_snap, before_snap, "seq {seq} step {step}: undo mismatch");
                            assert!(session.redo().is_some());
                            assert_eq!(session.snapshot(), after_snap, "seq {seq} step {step}: redo mismatch");
                        }
                        Err(_) => {
                            assert_eq!(session.undo_depth(), before_undo);
                            assert_eq!(session.redo_depth(), before_redo);
                        }
                    }
                }
                6 => {
                    // SetPronunciation (valid or invalid)
                    let term = if rng.gen_bool(1, 3) {
                        *rng.choose(&bad_terms)
                    } else {
                        *rng.choose(&valid_terms)
                    };
                    let reading = if rng.gen_bool(1, 3) {
                        *rng.choose(&bad_terms)
                    } else {
                        *rng.choose(&valid_terms)
                    };
                    let res = session.apply_edit(EditCommand::SetPronunciation {
                        term: term.to_string(),
                        reading: reading.to_string(),
                    });
                    if res.is_ok() {
                        assert_eq!(session.undo_depth(), before_undo + 1);
                        assert_eq!(session.redo_depth(), 0);
                    } else {
                        assert_eq!(session.undo_depth(), before_undo);
                        assert_eq!(session.redo_depth(), before_redo);
                    }
                }
                7 => {
                    // undo
                    let undone = session.undo();
                    if before_undo > 0 {
                        assert!(undone.is_some());
                        assert_eq!(session.undo_depth(), before_undo - 1);
                        assert_eq!(session.redo_depth(), before_redo + 1);
                    } else {
                        assert!(undone.is_none());
                        assert_eq!(session.undo_depth(), 0);
                        assert_eq!(session.redo_depth(), before_redo);
                    }
                }
                8 => {
                    // redo
                    let redone = session.redo();
                    if before_redo > 0 {
                        assert!(redone.is_some());
                        assert_eq!(session.undo_depth(), before_undo + 1);
                        assert_eq!(session.redo_depth(), before_redo - 1);
                    } else {
                        assert!(redone.is_none());
                        assert_eq!(session.redo_depth(), 0);
                    }
                }
                _ => {
                    // Drain undo, redo back `u` steps to exact `snap_now`, then confirm remaining `r` redos.
                    let snap_now = session.snapshot();
                    let u = session.undo_depth();
                    let r = session.redo_depth();
                    let mut undone_count = 0usize;
                    while session.undo().is_some() {
                        undone_count += 1;
                    }
                    assert_eq!(undone_count, u);
                    assert_eq!(session.redo_depth(), u + r);
                    for _ in 0..u {
                        assert!(session.redo().is_some());
                    }
                    assert_eq!(session.snapshot(), snap_now, "seq {seq} step {step}: full undo/redo drift");
                }
            }

            // Global invariants after every single command.
            assert_eq!(session.can_undo(), session.undo_depth() > 0);
            assert_eq!(session.can_redo(), session.redo_depth() > 0);
            for node in &session.cues {
                if !node.takes.is_empty() {
                    assert!(
                        node.active_take < node.takes.len(),
                        "seq {seq} step {step}: active_take out of bounds on {}",
                        node.chunk_id
                    );
                }
            }
            session
                .validate_invariants()
                .unwrap_or_else(|e| panic!("seq {seq} step {step}: invariant violation: {e}"));
        }
    }
}

#[test]
fn prop_adaptive_num_ctx_always_bucketed() {
    let mut rng = SplitMix64::new(0xC740_B0C4_0002_4096);
    let chunks = ["a", "hello world ", "日本語", "🚀", "\n", "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"];

    for iter in 0..350usize {
        let msg_count = rng.gen_range(8);
        let mut msgs = Vec::with_capacity(msg_count);
        for _ in 0..msg_count {
            let reps = match rng.gen_range(5) {
                0 => 0,
                1 => rng.gen_range(20),
                2 => 50 + rng.gen_range(200),
                3 => 200 + rng.gen_range(400),
                _ => rng.gen_range(10),
            };
            let mut content = String::new();
            for _ in 0..reps {
                content.push_str(rng.choose(&chunks));
            }
            if rng.gen_bool(1, 2) {
                msgs.push(ChatMessage::system(content));
            } else {
                msgs.push(ChatMessage::user(content));
            }
        }
        let predict = match rng.gen_range(6) {
            0 => 0,
            1 => 256,
            2 => 4096,
            3 => 8192,
            4 => 16_384,
            _ => u32::MAX,
        };
        let ctx = adaptive_num_ctx(&msgs, predict);
        assert!(
            matches!(ctx, 4096 | 8192 | 16_384),
            "iter {iter}: adaptive_num_ctx returned unexpected bucket {ctx}"
        );
    }
}

#[test]
fn fuzz_parse_libretto_panic_free() {
    let mut rng = SplitMix64::new(0x11B2_E770_0003_C0DE);
    let lines = [
        "",
        "ACT I",
        "ACT II: The Return",
        "# Number 1 - Overture",
        "## Scene 2",
        "ALICE: [laughs] Hello there! [sighs]",
        "BOB (whispering): [gasp] Did you hear that?",
        "CHORUS [sings]: La la la",
        "[Stage direction: curtain rises]",
        "((((nested)))) [[[[deep]]]]",
        "مرحبا: السلام عليكم",
        "🚀: ✨🎵🎶",
        "UNKNOWN: \x00\x01\x02",
        "---",
        "***",
        "   :   ",
    ];

    let mut inputs: Vec<String> = vec![
        String::new(),
        "[[[[[".repeat(80),
        "(".repeat(200) + &")".repeat(200),
        "ACT I\n".repeat(100),
        "ALICE: hello\n".repeat(100),
    ];

    for _ in 0..300 {
        let count = rng.gen_range(24);
        let mut text = String::new();
        for _ in 0..count {
            text.push_str(rng.choose(&lines));
            text.push('\n');
        }
        inputs.push(text);
    }

    for (idx, text) in inputs.iter().enumerate() {
        let score = catch_unwind(AssertUnwindSafe(|| parse_libretto(format!("Show {idx}"), text)))
            .unwrap_or_else(|_| panic!("parse_libretto panicked on input[{idx}]"));
        assert_eq!(score.all_cues().len(), score.cue_count());
        let sess_res = catch_unwind(AssertUnwindSafe(|| score.to_studio_session()));
        assert!(sess_res.is_ok(), "to_studio_session panicked on input[{idx}]");
    }
}

#[test]
fn prop_check_cues_and_merge_cast() {
    let mut rng = SplitMix64::new(0xCA57_C0E5_0004_7777);
    let names = ["Alice", "Bob", "Carol", "Dave", "narrator", "", "Bad\nName", "  "];

    for iter in 0..300usize {
        let mut cast: BTreeMap<String, CastMember> = BTreeMap::new();
        let raw_count = rng.gen_range(6);
        let mut raw_chars = Vec::with_capacity(raw_count);
        for i in 0..raw_count {
            let id = (*rng.choose(&names)).to_string();
            let alias_count = rng.gen_range(4);
            let aliases = (0..alias_count)
                .map(|a| format!("{}_{i}_{a}", rng.choose(&["Al", "Bo", "Ca", ""])))
                .collect();
            raw_chars.push(RawCharacter {
                id,
                aliases,
                baseline: *rng.choose(Baseline::ALL),
            });
        }
        if let Ok(updated) = merge_cast(&cast, &raw_chars) {
            cast = updated;
        }

        // Verify existing voice/style preservation on valid re-merge.
        let mut seeded = BTreeMap::new();
        let mut alice = CastMember::new("Alice", Baseline::Bright);
        alice.voice_id = Some("voice-alice".to_string());
        alice.style = Some("warm".to_string());
        seeded.insert("Alice".to_string(), alice);
        if let Ok(remerged) = merge_cast(
            &seeded,
            &[RawCharacter {
                id: "Alice".to_string(),
                aliases: vec!["Ali".to_string()],
                baseline: Baseline::Low,
            }],
        ) {
            let a = remerged.get("Alice").expect("Alice preserved");
            assert_eq!(a.baseline, Baseline::Bright);
            assert_eq!(a.voice_id.as_deref(), Some("voice-alice"));
            assert_eq!(a.style.as_deref(), Some("warm"));
        }

        // check_cues property check.
        let p_count = rng.gen_range(6);
        let mut group = Vec::with_capacity(p_count);
        let mut raw_cues = Vec::with_capacity(p_count);
        for i in 0..p_count {
            let is_dialogue = rng.gen_bool(1, 2);
            let id = format!("p{i}");
            group.push(Passage {
                id: id.clone(),
                scene: "s0".to_string(),
                kind: if is_dialogue {
                    PassageKind::Dialogue
                } else {
                    PassageKind::Narration
                },
                turn: if is_dialogue {
                    format!("t{i}")
                } else {
                    String::new()
                },
                text: format!("Passage {i}"),
                source_start: i * 10,
                source_end: i * 10 + 9,
                source_utf16_start: i * 10,
                source_utf16_end: i * 10 + 9,
                paragraph_end: i % 2 == 1,
            });
            let speaker = if rng.gen_bool(1, 2) {
                "narrator".to_string()
            } else {
                (*rng.choose(&names)).to_string()
            };
            let intensity = if rng.gen_bool(1, 5) {
                5
            } else {
                *rng.choose(ALLOWED_INTENSITIES)
            };
            let pause = if rng.gen_bool(1, 5) {
                999
            } else {
                *rng.choose(ALLOWED_PAUSES_MS)
            };
            raw_cues.push(RawCue {
                id: if rng.gen_bool(1, 10) {
                    "wrong-id".to_string()
                } else {
                    id
                },
                speaker,
                mood: *rng.choose(Mood::ALL),
                intensity,
                pace: *rng.choose(Pace::ALL),
                pause,
                uncertain: rng.gen_bool(1, 3),
            });
        }

        match check_cues(&cast, &group, &raw_cues) {
            Ok(checked) => {
                assert_eq!(checked.len(), group.len(), "iter {iter}");
                for (p, c) in group.iter().zip(checked.iter()) {
                    assert_eq!(c.id, p.id);
                    assert!(ALLOWED_INTENSITIES.contains(&c.intensity));
                    assert!(ALLOWED_PAUSES_MS.contains(&c.pause_ms));
                    if p.kind != PassageKind::Dialogue {
                        assert_eq!(c.speaker, "narrator");
                    }
                }
            }
            Err(_) => {
                // Invalid cues must fail cleanly without panic.
            }
        }
    }
}

#[test]
fn prop_pronunciation_validation_and_apply() {
    let mut rng = SplitMix64::new(0x9204_04C1_0005_AAAA);
    let chars = [
        'a', 'Z', 'é', 'α', '日', ' ', '-', '\'', '’', '‐', '0', '9', '_', '!', '/', '\n', '\0',
    ];

    for iter in 0..500usize {
        let len = rng.gen_range(72);
        let token: String = (0..len).map(|_| *rng.choose(&chars)).collect();
        let valid = validate_pronunciation_token(&token);
        if valid {
            let count = token.chars().count();
            assert!((1..=64).contains(&count), "iter {iter}: invalid length {count}");
            assert!(
                !token.chars().any(|c| c.is_ascii_digit() || c.is_control() || c == '_'),
                "iter {iter}: invalid char accepted in {token:?}"
            );
            let first = token.chars().next().unwrap();
            let last = token.chars().last().unwrap();
            assert!(first.is_alphabetic() && last.is_alphabetic(), "iter {iter}: boundary char in {token:?}");
        }
    }

    // apply_pronunciations identity when empty and safe execution on random rules.
    let mut valid_rules = BTreeMap::new();
    valid_rules.insert("Alice".to_string(), "Al-iss".to_string());
    valid_rules.insert("naïve".to_string(), "nigh-eev".to_string());
    assert_eq!(
        apply_pronunciations("Alice met Alice's friend.", &BTreeMap::new()).unwrap(),
        "Alice met Alice's friend."
    );
    let out = apply_pronunciations("Alice is naïve, Alice2 is not.", &valid_rules).unwrap();
    assert_eq!(out, "Al-iss is nigh-eev, Alice2 is not.");

    let mut invalid_rules = BTreeMap::new();
    invalid_rules.insert("bad123".to_string(), "reading".to_string());
    assert!(apply_pronunciations("bad123", &invalid_rules).is_err());
}
