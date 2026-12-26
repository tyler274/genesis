#![deny(warnings)]

use std::sync::Mutex;

use genesis_formats::ReadAlongBundle;
use genesis_studio::{
    AccompanimentSpec, BackendKind, CueKind, CueSpec, EditCommand, LIMITER_CEILING,
    MASTER_SAMPLE_RATE, Mood, MusicalScore, NonVerbalTag, Pace, StemTrack, StudioMixer,
    TakeVersion, encode_stereo_wav_pcm16, equal_power_gains, parse_libretto, render_musical_score,
};
use chrono::Utc;
use voicebox_core::{AudioBuffer, SpeechRequest, TtsEngine, async_trait};

/// Genuine public-domain excerpt from Gilbert & Sullivan's *The Pirates of Penzance* (1879).
const PIRATES_EXCERPT: &str = r#"ACT I
SCENE.—A rocky seashore on the coast of Cornwall.
[Pirates are seated around a rocky table celebrating Frederic's twenty-first birthday.]

CHORUS OF PIRATES.
Pour, oh, pour the pirate sherry;
Fill, oh, fill the pirate glass;
And, to make us more than merry,
Let the pirate bumper pass.

SONG — PIRATE KING
PIRATE KING. Oh, better far to live and die
Under the brave black flag I fly,
Than play a sanctimonious part,
With a pirate head and a pirate heart.

[laughter] Hurrah for our Pirate King!

ALL. For I am a Pirate King! And it is, it is a glorious thing to be a Pirate King!

(Enter Mabel and Frederic.)

MABEL. [surprise-oh] Oh, is there not one maiden breast
Which does not feel the moral beauty
Of making worldly interest
Subordinate to sense of duty?

FREDERIC. [sigh] Alas, my sense of duty binds me to the pirates still!

DUET — MABEL and FREDERIC
MABEL. Ah, leave me not to pine
Alone and desolate;
No fate seemed fair as mine,
No happiness so great!

FREDERIC. And I must leave thee here to weep,
While honour bids me climb the steep.

MABEL & FREDERIC. Farewell, farewell, my love!

SONG — MAJOR-GENERAL
MAJOR-GENERAL. I am the very model of a modern Major-General,
I've information vegetable, animal, and mineral,
I know the kings of England, and I quote the fights historical,
From Marathon to Waterloo, in order categorical!

ACT II
SCENE.—A ruined chapel by moonlight.
[Enter the Pirates softly.]

CHORUS OF PIRATES.
With cat-like tread,
Upon our prey we steal;
In silence dread,
Our cautious way we feel!
"#;

/// Deterministic offline TTS fixture producing distinct pitched sine waves per voice/seed.
struct FixtureMusicalEngine {
    id: &'static str,
    requests: Mutex<Vec<SpeechRequest>>,
}

impl FixtureMusicalEngine {
    fn new(id: &'static str) -> Self {
        Self {
            id,
            requests: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl TtsEngine for FixtureMusicalEngine {
    fn id(&self) -> &'static str {
        self.id
    }

    fn supported_backends(&self) -> &[BackendKind] {
        &[BackendKind::Cpu]
    }

    async fn synthesize_batch(
        &self,
        reqs: &[SpeechRequest],
    ) -> voicebox_core::Result<Vec<AudioBuffer>> {
        let mut out = Vec::with_capacity(reqs.len());
        let sr = 24_000u32;
        for req in reqs {
            self.requests.lock().unwrap().push(req.clone());
            let frames = 2_400usize; // 100 ms per cue for fast deterministic tests
            let seed = req.seed.unwrap_or(1) as f32;
            let freq = 220.0 + (seed % 9.0) * 55.0;
            let samples: Vec<f32> = (0..frames)
                .map(|i| {
                    let t = i as f32 / sr as f32;
                    let env = (i as f32 / 120.0).min(1.0)
                        * ((frames - 1 - i) as f32 / 120.0).min(1.0);
                    0.35 * env * (freq * t * std::f32::consts::TAU).sin()
                })
                .collect();
            out.push(AudioBuffer::new(samples, sr));
        }
        Ok(out)
    }
}

#[test]
fn non_verbal_tags_cover_all_13_omnivoice_tokens() {
    let expected = [
        "[laughter]",
        "[sigh]",
        "[confirmation-en]",
        "[question-en]",
        "[question-ah]",
        "[question-oh]",
        "[question-ei]",
        "[question-yi]",
        "[surprise-ah]",
        "[surprise-oh]",
        "[surprise-wa]",
        "[surprise-yo]",
        "[dissatisfaction-hnn]",
    ];
    assert_eq!(NonVerbalTag::ALL.len(), 13);
    for (tag, token) in NonVerbalTag::ALL.iter().zip(expected.iter()) {
        assert_eq!(tag.as_tag(), *token);
        assert_eq!(NonVerbalTag::parse_tag(token), Some(*tag));
    }

    let sample = "[laughter] Indeed [confirmation-en], how strange [surprise-wa]! [unknown-tag] [dissatisfaction-hnn]";
    let extracted = NonVerbalTag::extract_from_text(sample);
    assert_eq!(
        extracted,
        vec![
            NonVerbalTag::Laughter,
            NonVerbalTag::ConfirmationEn,
            NonVerbalTag::SurpriseWa,
            NonVerbalTag::DissatisfactionHnn,
        ]
    );
    assert_eq!(
        NonVerbalTag::strip_for_fallback(sample),
        "Indeed, how strange! [unknown-tag]"
    );
}

#[test]
fn parse_pirates_of_penzance_libretto_extracts_structure_and_cast() {
    let score = parse_libretto("The Pirates of Penzance", PIRATES_EXCERPT);
    assert_eq!(score.title, "The Pirates of Penzance");
    assert_eq!(score.acts.len(), 2, "expected Act I and Act II");
    assert!(score.acts[0].title.starts_with("ACT I"));
    assert!(score.acts[1].title.starts_with("ACT II"));

    let cues = score.all_cues();
    assert!(cues.len() >= 10, "expected rich cue list, got {}", cues.len());

    let has_kind = |k: CueKind| cues.iter().any(|c| c.meta.kind == k);
    assert!(has_kind(CueKind::StageDirection), "missing stage directions");
    assert!(has_kind(CueKind::Chorus), "missing chorus cue");
    assert!(has_kind(CueKind::SongSolo), "missing solo song cue");
    assert!(has_kind(CueKind::Duet), "missing duet cue");

    // Verify cast discovery.
    for speaker in ["Pirate King", "Major-General", "Mabel", "Frederic", "Pirates"] {
        assert!(
            score.cast.contains_key(speaker),
            "missing cast member '{speaker}', found: {:?}",
            score.cast.keys().collect::<Vec<_>>()
        );
    }

    // Verify Major-General patter solo tempo & pitch contour metadata.
    let mg_cue = cues
        .iter()
        .find(|c| c.speaker == "Major-General")
        .expect("Major-General cue");
    assert_eq!(mg_cue.meta.kind, CueKind::SongSolo);
    assert_eq!(mg_cue.meta.tempo_bpm, Some(142));
    assert_eq!(mg_cue.meta.key_signature.as_deref(), Some("D major"));
    assert!(!mg_cue.meta.pitch_contour.is_empty());

    // Verify chorus harmony voices.
    let chorus_cue = cues
        .iter()
        .find(|c| c.meta.kind == CueKind::Chorus && c.speaker == "Pirates")
        .expect("Pirates chorus cue");
    assert!(chorus_cue.meta.harmony_voices.len() >= 2);

    // Verify duet harmony voices.
    let duet_cue = cues
        .iter()
        .find(|c| c.meta.kind == CueKind::Duet && c.text.contains("Farewell"))
        .expect("Mabel & Frederic duet cue");
    assert_eq!(duet_cue.meta.harmony_voices, vec!["Mabel", "Frederic"]);

    // Verify OmniVoice non-verbal tag extraction.
    let sigh_cue = cues
        .iter()
        .find(|c| c.text.contains("[sigh]"))
        .expect("Frederic sigh cue");
    assert!(sigh_cue.meta.non_verbal_tags.contains(&NonVerbalTag::Sigh));

    // Verify JSON round-trip.
    let json = serde_json::to_string(&score).expect("serialize MusicalScore");
    let decoded: MusicalScore = serde_json::from_str(&json).expect("deserialize MusicalScore");
    assert_eq!(decoded, score);
}

#[test]
fn score_to_studio_session_supports_ab_takes_and_undo_redo() {
    let score = parse_libretto("The Pirates of Penzance", PIRATES_EXCERPT);
    let mut session = score
        .to_studio_session()
        .expect("score converts to valid StudioSession");
    session.validate_invariants().unwrap();
    assert_eq!(session.cues.len(), score.cue_count());

    let target_id = session
        .cues
        .iter()
        .find(|c| c.cue.speaker == "Frederic")
        .expect("Frederic cue")
        .chunk_id
        .clone();

    let take_a = TakeVersion {
        take_number: 1,
        created_at: Utc::now(),
        audio_ref: "mem://frederic-take-1.wav".to_string(),
        duration_ms: 1400,
        sample_rate: 24_000,
        seed: Some(1),
        cue: session.cue(&target_id).unwrap().cue.clone(),
        spoken_text: "Alas, my sense of duty binds me.".to_string(),
        reason: "initial".to_string(),
        is_verified: true,
    };

    let mut revised_cue = session.cue(&target_id).unwrap().cue.clone();
    revised_cue.mood = Mood::Sadness;
    revised_cue.intensity = 2;
    revised_cue.pace = Pace::Slow;
    session
        .apply_edit(EditCommand::UpdateCue {
            chunk_id: target_id.clone(),
            cue: revised_cue.clone(),
        })
        .unwrap();

    let take_b = TakeVersion {
        take_number: 2,
        created_at: Utc::now(),
        audio_ref: "mem://frederic-take-2.wav".to_string(),
        duration_ms: 1620,
        sample_rate: 24_000,
        seed: Some(2),
        cue: revised_cue,
        spoken_text: "Alas, my sense of duty binds me.".to_string(),
        reason: "more dramatic".to_string(),
        is_verified: true,
    };

    session.record_take(&target_id, take_a).unwrap();
    session.record_take(&target_id, take_b).unwrap();
    assert_eq!(session.active_take(&target_id).unwrap().take_number, 2);

    // Switch back to Take A and test undo/redo.
    session.select_take(&target_id, 0).unwrap();
    assert_eq!(session.active_take(&target_id).unwrap().take_number, 1);
    session.undo().unwrap();
    assert_eq!(session.active_take(&target_id).unwrap().take_number, 2);
    session.redo().unwrap();
    assert_eq!(session.active_take(&target_id).unwrap().take_number, 1);

    // Undo select_take + UpdateCue returns original cue cleanly.
    session.undo().unwrap();
    session.undo().unwrap();
    assert!(!session.cue(&target_id).unwrap().user_override);

    let _: CueSpec = session.cue(&target_id).unwrap().cue.clone();
    session.validate_invariants().unwrap();
}

#[test]
fn studio_mixer_equal_power_panning_and_soft_knee_limiter() {
    let (gl, gr) = equal_power_gains(0.0);
    assert!((gl * gl + gr * gr - 1.0).abs() < 1e-5, "center equal power");
    assert!((gl - gr).abs() < 1e-5);

    let tone: Vec<f32> = (0..2400)
        .map(|i| 0.5 * (440.0 * (i as f32 / 24_000.0) * std::f32::consts::TAU).sin())
        .collect();

    let left_only = StemTrack::new("L", tone.clone(), 24_000, 0, 0.0, -1.0);
    let buf_l = StudioMixer::mix_stereo(&[left_only], 24_000);
    assert!(buf_l.rms_left() > 0.25);
    assert!(buf_l.rms_right() < 1e-5);

    let right_only = StemTrack::new("R", tone.clone(), 24_000, 0, 0.0, 1.0);
    let buf_r = StudioMixer::mix_stereo(&[right_only], 24_000);
    assert!(buf_r.rms_right() > 0.25);
    assert!(buf_r.rms_left() < 1e-5);

    // Hot multi-track sum must be smoothly limited below LIMITER_CEILING (0.95).
    let hot_tracks: Vec<StemTrack> = (0..6)
        .map(|idx| StemTrack::new(format!("hot-{idx}"), tone.clone(), 24_000, 0, 6.0, 0.0))
        .collect();
    let hot_buf = StudioMixer::mix_stereo(&hot_tracks, 24_000);
    assert!(hot_buf.peak() <= LIMITER_CEILING);
    assert!(hot_buf.peak() > 0.85);
    assert!(hot_buf.rms() > 0.5);

    // Accompaniment bed synthesis in major & minor keys.
    let bed_maj = AccompanimentSpec::new("D major", 120, 12_000, 24_000, -12.0).synthesize_bed();
    let bed_min = AccompanimentSpec::new("G minor", 96, 12_000, 24_000, -12.0).synthesize_bed();
    assert_eq!(bed_maj.len(), 12_000);
    assert_eq!(bed_min.len(), 12_000);
    assert!(bed_maj.iter().all(|s| s.is_finite() && s.abs() <= LIMITER_CEILING));
    assert!(bed_min.iter().all(|s| s.is_finite() && s.abs() <= LIMITER_CEILING));

    // Stereo WAV header verification.
    let wav = encode_stereo_wav_pcm16(&hot_buf).expect("encode stereo WAV");
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(u16::from_le_bytes([wav[20], wav[21]]), 1); // PCM
    assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 2); // Stereo
    assert_eq!(
        u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]),
        24_000
    );
    assert_eq!(u16::from_le_bytes([wav[34], wav[35]]), 16); // 16-bit
    let expected_data_bytes = (hot_buf.frame_count() * 4) as u32;
    assert_eq!(
        u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]),
        expected_data_bytes
    );
    assert_eq!(wav.len(), 44 + expected_data_bytes as usize);
}

#[tokio::test]
async fn render_musical_score_produces_stereo_wav_ffmetadata_and_readalong() {
    let score = parse_libretto("The Pirates of Penzance", PIRATES_EXCERPT);
    let engine = FixtureMusicalEngine::new("qwen3-tts-fixture");
    let rendered = render_musical_score(&score, &engine, BackendKind::Cpu)
        .await
        .expect("render musical score");

    assert_eq!(rendered.sample_rate, MASTER_SAMPLE_RATE);
    assert!(rendered.duration_ms > 0);
    assert!(rendered.peak > 0.0 && rendered.peak <= LIMITER_CEILING);

    // Non-OmniVoice engine must have non-verbal tags stripped.
    let sent = engine.requests.lock().unwrap();
    assert!(
        sent.len() > score.cue_count(),
        "chorus/duet cues should layer multiple voice stems ({} vs {} cues)",
        sent.len(),
        score.cue_count()
    );
    assert!(
        sent.iter().all(|r| !r.text.contains("[sigh]") && !r.text.contains("[laughter]")),
        "fallback TTS engine should receive text with OmniVoice tags stripped"
    );

    // Valid stereo 24 kHz WAV bytes.
    let wav = &rendered.stereo_wav_bytes;
    assert!(wav.len() > 44);
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 2);
    assert_eq!(
        u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]),
        24_000
    );

    // Valid FFMETADATA1 chapter markers.
    assert!(rendered.ffmetadata.starts_with(";FFMETADATA1\n"));
    assert!(rendered.ffmetadata.contains("TIMEBASE=1/24000"));
    assert!(rendered.ffmetadata.contains("START=0"));
    assert!(rendered.ffmetadata.contains("PIRATE KING"));
    assert!(rendered.ffmetadata.contains("MAJOR-GENERAL"));
    assert!(rendered.ffmetadata.contains("ACT II"));
    assert_eq!(rendered.chapter_markers[0].start_frame, 0);
    for pair in rendered.chapter_markers.windows(2) {
        assert!(pair[1].start_frame >= pair[0].end_frame);
    }

    // Valid ReadAlongBundle JSON round-trip.
    let parsed_ra: ReadAlongBundle =
        serde_json::from_str(&rendered.read_along_json).expect("valid read-along JSON");
    assert_eq!(parsed_ra, rendered.read_along);
    assert_eq!(parsed_ra.intervals.len(), score.cue_count());
    assert_eq!(parsed_ra.edition, "musical");
    assert!(!parsed_ra.checksum.is_empty());
}

#[tokio::test]
async fn render_musical_score_preserves_omnivoice_nonverbal_tags() {
    let score = parse_libretto("The Pirates of Penzance", PIRATES_EXCERPT);
    let engine = FixtureMusicalEngine::new("omnivoice");
    let _rendered = render_musical_score(&score, &engine, BackendKind::Cpu)
        .await
        .expect("render with omnivoice engine");

    let sent = engine.requests.lock().unwrap();
    assert!(
        sent.iter().any(|r| r.text.contains("[sigh]")),
        "OmniVoice engine should keep [sigh] tag"
    );
    assert!(
        sent.iter().any(|r| r.text.contains("[laughter]")),
        "OmniVoice engine should keep [laughter] tag"
    );
}
