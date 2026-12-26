//! Plain-language acronym & feature glossary for interactive `<HelpTip />` explanations.
//!
//! Pure data and lookup helpers compile on both host (for unit tests) and `wasm32`.

/// A single beginner-friendly glossary entry explaining a technical term or feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlossaryEntry {
    /// Canonical lookup key (e.g. `"GPU"`, `"Whispersync"`, `"cuTile"`).
    pub key: &'static str,
    /// Display term shown in tooltip titles.
    pub term: &'static str,
    /// Full acronym expansion or concise subtitle.
    pub expansion: &'static str,
    /// Short plain-English explanation written for non-technical readers.
    pub plain_explanation: &'static str,
    /// Practical tip helping beginners choose or use the feature confidently.
    pub beginner_tip: &'static str,
}

/// Comprehensive glossary covering every acronym and studio/reader feature in Genesis Web.
pub const GLOSSARY: &[GlossaryEntry] = &[
    GlossaryEntry {
        key: "GPU",
        term: "GPU",
        expansion: "Graphics Processing Unit",
        plain_explanation: "A specialized chip in your computer that runs thousands of small math steps at once, making AI speech and transcription much faster than a regular processor.",
        beginner_tip: "If you have an NVIDIA or modern graphics card, keep GPU acceleration turned on for the quickest audiobook creation.",
    },
    GlossaryEntry {
        key: "CUDA",
        term: "CUDA",
        expansion: "Compute Unified Device Architecture (NVIDIA)",
        plain_explanation: "NVIDIA's software layer that lets AI voice models run directly on GeForce and RTX graphics cards.",
        beginner_tip: "Choose CUDA if your computer has an NVIDIA graphics card with updated drivers.",
    },
    GlossaryEntry {
        key: "cuTile",
        term: "cuTile",
        expansion: "CUDA Tile Kernel Acceleration",
        plain_explanation: "An experimental, high-efficiency NVIDIA graphics mode that breaks AI math into fast tiled blocks for extra speed on newer GPUs.",
        beginner_tip: "Try cuTile on recent RTX cards; if anything fails to load, switch back to standard CUDA.",
    },
    GlossaryEntry {
        key: "WGPU",
        term: "WGPU",
        expansion: "WebGPU / Cross-Platform Graphics API",
        plain_explanation: "A portable graphics backend that runs AI work across AMD, Intel, Apple Silicon, and Windows/Linux GPUs without needing NVIDIA.",
        beginner_tip: "Pick WGPU if you are on a Mac, AMD GPU, or laptop with integrated graphics.",
    },
    GlossaryEntry {
        key: "CPU",
        term: "CPU",
        expansion: "Central Processing Unit",
        plain_explanation: "Your computer's main everyday processor. It can run every feature without a graphics card, though generating audio takes longer.",
        beginner_tip: "CPU mode works on any computer—great for testing small chapters when no GPU is available.",
    },
    GlossaryEntry {
        key: "VRAM",
        term: "VRAM",
        expansion: "Video Random-Access Memory",
        plain_explanation: "The built-in high-speed memory on your graphics card that holds AI models while they read, direct, or synthesize your audiobook.",
        beginner_tip: "Cards with 24 GB VRAM can keep large models loaded together; on 12 GB or less, pick 'Evict After Phase'.",
    },
    GlossaryEntry {
        key: "TTS",
        term: "TTS",
        expansion: "Text-to-Speech",
        plain_explanation: "AI technology that turns written sentences into natural-sounding spoken narration using chosen or cloned voices.",
        beginner_tip: "Use TTS in Voicebox Studio to turn any EPUB chapter into spoken audiobook audio.",
    },
    GlossaryEntry {
        key: "STT",
        term: "STT",
        expansion: "Speech-to-Text",
        plain_explanation: "AI technology that listens back to generated audio and transcribes it into words so Genesis can catch mispronounced or skipped lines.",
        beginner_tip: "Leave STT verification enabled to automatically flag audio clips that differ from the book text.",
    },
    GlossaryEntry {
        key: "LLM",
        term: "LLM",
        expansion: "Large Language Model",
        plain_explanation: "An AI director model that reads your book like a script—spotting who is speaking, the mood, pacing, and pauses before voice synthesis starts.",
        beginner_tip: "The LLM Director runs privately on your machine and helps make dialogue sound expressive instead of robotic.",
    },
    GlossaryEntry {
        key: "RTF",
        term: "RTF",
        expansion: "Real-Time Factor",
        plain_explanation: "A speed score comparing generation time to audio length. Lower is faster: 0.5× RTF means 1 minute of audio takes 30 seconds to create.",
        beginner_tip: "Aim for an RTF below 1.0 so chapters render faster than you can listen to them.",
    },
    GlossaryEntry {
        key: "WER",
        term: "WER",
        expansion: "Word Error Rate",
        plain_explanation: "A quality score showing the percentage of words the spoken audio missed or changed compared to the original text.",
        beginner_tip: "Lower WER is better—0% means a word-for-word match with the book.",
    },
    GlossaryEntry {
        key: "OPDS",
        term: "OPDS",
        expansion: "Open Publication Distribution System",
        plain_explanation: "A standard catalog feed that lets e-reader apps (like KOReader, Thorium, or Moon+ Reader) browse and download books directly from your server.",
        beginner_tip: "Copy the OPDS link from Settings into your favorite mobile e-reader app to sync your shelf.",
    },
    GlossaryEntry {
        key: "EPUB",
        term: "EPUB",
        expansion: "Electronic Publication",
        plain_explanation: "The most common open e-book format. Text reflows nicely to fit any screen size, font, and text zoom level.",
        beginner_tip: "EPUB gives the best reading experience, accessibility, and chapter splitting for audiobooks.",
    },
    GlossaryEntry {
        key: "M4B",
        term: "M4B",
        expansion: "MPEG-4 Audiobook File",
        plain_explanation: "A single audiobook container file that holds spoken audio, chapter markers, cover art, and remembers your listening position.",
        beginner_tip: "Upload or generate an M4B to unlock Whispersync read-along playback in the Reader.",
    },
    GlossaryEntry {
        key: "AZW3",
        term: "AZW3",
        expansion: "Amazon Kindle Format 8",
        plain_explanation: "A Kindle e-book format similar to EPUB with rich styling and chapter support.",
        beginner_tip: "Genesis stores AZW3 files cleanly and can serve them to compatible e-readers.",
    },
    GlossaryEntry {
        key: "CBZ",
        term: "CBZ",
        expansion: "Comic Book Zip Archive",
        plain_explanation: "A zipped folder of page images used for comics, manga, and graphic novels.",
        beginner_tip: "CBZ files preserve crisp illustrations and page order without recompressing artwork.",
    },
    GlossaryEntry {
        key: "FB2",
        term: "FB2",
        expansion: "FictionBook 2.0",
        plain_explanation: "An XML-based open e-book format popular for novels with clean structured metadata, chapters, and footnotes.",
        beginner_tip: "Like EPUB, FB2 works well for reflowable text and structured chapter extraction.",
    },
    GlossaryEntry {
        key: "Whispersync",
        term: "Whispersync",
        expansion: "Synced Text & Audio Playback",
        plain_explanation: "Keeps your written page and audiobook timestamp locked together—highlighting the current passage as it plays and remembering your place across devices.",
        beginner_tip: "Click any paragraph to jump the audio straight there, or press Alt+V to read any plain e-book aloud right away.",
    },
    GlossaryEntry {
        key: "Fictionary",
        term: "Fictionary",
        expansion: "Spoiler-Safe In-Book Dictionary",
        plain_explanation: "A built-in lookup for characters, places, and terms that only shows mentions up through the chapter you are currently reading.",
        beginner_tip: "Use Fictionary whenever you forget who someone is—it will never spoil future chapters.",
    },
    GlossaryEntry {
        key: "SSE",
        term: "SSE",
        expansion: "Server-Sent Events",
        plain_explanation: "A live one-way update stream from your server so progress bars, ETAs, and finished audio clips appear immediately without refreshing the page.",
        beginner_tip: "If the stream pauses briefly, your job keeps running safely in the background on the server.",
    },
    GlossaryEntry {
        key: "WASM",
        term: "WASM",
        expansion: "WebAssembly",
        plain_explanation: "Fast, sandboxed native-speed code compiled from Rust that runs right inside your browser—even while offline.",
        beginner_tip: "Features labeled WASM (like Undo/Redo and Libretto parsing) respond instantaneously without waiting on the server.",
    },
    GlossaryEntry {
        key: "Non-Commercial",
        term: "Non-Commercial",
        expansion: "Non-Commercial License Profile (CC-BY-NC)",
        plain_explanation: "A license setting that allows personal, hobby, or educational AI voice models that forbid selling the generated audio.",
        beginner_tip: "Keep 'Non-Commercial' for private listening; switch to 'Commercial' if you plan to publish or sell audiobooks.",
    },
    GlossaryEntry {
        key: "Local Diffusion",
        term: "Local Diffusion",
        expansion: "On-Device Generative Image Model",
        plain_explanation: "Creates custom book cover illustrations privately on your own computer without sending prompts or book titles to any cloud service.",
        beginner_tip: "Use Local Diffusion when you want illustrated covers offline; use SVG Cover Art for instant lightweight covers.",
    },
    GlossaryEntry {
        key: "SVG Cover Art",
        term: "SVG Cover Art",
        expansion: "Scalable Vector Graphics Cover",
        plain_explanation: "Crisp, tiny typographic book covers drawn with math shapes instead of pixels—sharp at any zoom level and generated instantly without a GPU.",
        beginner_tip: "Ideal for accessible, fast-loading bookshelves and books missing publisher artwork.",
    },
    GlossaryEntry {
        key: "Aha Narrator",
        term: "Aha Narrator",
        expansion: "Default Fallback Voice Clone Profile",
        plain_explanation: "The built-in warm narrator voice automatically used for story narration or any character who doesn't have a custom voice assigned yet.",
        beginner_tip: "You can start generating an audiobook right away using Aha Narrator, then customize individual characters later.",
    },
    GlossaryEntry {
        key: "A/B Take",
        term: "A/B Take",
        expansion: "Alternate Audio Take Comparison",
        plain_explanation: "Each revised line keeps earlier recordings as numbered takes (T1, T2, …) so you can listen to both and pick the best performance.",
        beginner_tip: "Click T1 / T2 to compare takes instantly, and use Undo (u) or Redo (r) if you change your mind.",
    },
    GlossaryEntry {
        key: "WPM",
        term: "WPM",
        expansion: "Words Per Minute",
        plain_explanation: "Your estimated silent reading speed. Genesis uses WPM to calculate how many minutes remain in the current chapter and the whole book.",
        beginner_tip: "Most readers land between 200 and 300 WPM—adjust it once and every chapter ETA updates live.",
    },
    GlossaryEntry {
        key: "Sleep Timer",
        term: "Sleep Timer",
        expansion: "Automatic Playback Pause Timer",
        plain_explanation: "Automatically pauses audiobook playback after 15 minutes, 30 minutes, or at the end of the current chapter so you don't lose your place if you fall asleep.",
        beginner_tip: "Try 'End of Chapter' for natural stopping points before bed.",
    },
    GlossaryEntry {
        key: "Read-Aloud",
        term: "Read-Aloud",
        expansion: "Instant Browser Speech Synthesis",
        plain_explanation: "Uses your device's built-in screen/browser voice to read chapters paragraph by paragraph immediately—no audiobook generation or server download required.",
        beginner_tip: "Press Alt+V anytime in the Reader to start or pause reading aloud, and adjust speed in Accessibility Controls.",
    },
    GlossaryEntry {
        key: "GGUF",
        term: "GGUF",
        expansion: "GPT-Generated Unified Format",
        plain_explanation: "A single-file format for running compressed local AI language models efficiently across CPUs and GPUs.",
        beginner_tip: "Pick Local GGUF if you prefer managing your own downloaded model files directly.",
    },
    GlossaryEntry {
        key: "Ollama",
        term: "Ollama",
        expansion: "Local LLM Runner",
        plain_explanation: "A lightweight desktop service that downloads, stores, and runs open-source AI director models locally on your computer.",
        beginner_tip: "Install Ollama once and Genesis can coordinate the Qwen director model automatically.",
    },
    GlossaryEntry {
        key: "SHA-256",
        term: "SHA-256",
        expansion: "Secure Hash Checksum",
        plain_explanation: "A digital fingerprint checked after downloading large AI models to confirm the file arrived completely intact and untampered.",
        beginner_tip: "You don't need to verify this manually—Genesis validates checksums automatically.",
    },
    GlossaryEntry {
        key: "Plex",
        term: "Plex",
        expansion: "Plex Media Server",
        plain_explanation: "A popular home media server that streams your movies, music, and audiobooks to phones, TVs, and web browsers.",
        beginner_tip: "Paste your Plex server URL and X-Plex-Token in Settings to sync audiobook listening progress automatically.",
    },
    GlossaryEntry {
        key: "Jellyfin",
        term: "Jellyfin",
        expansion: "Open-Source Media Server",
        plain_explanation: "A free, privacy-first home media server with zero subscriptions for streaming audiobooks and books across your devices.",
        beginner_tip: "Create an API key in Jellyfin Dashboard -> API Keys and connect it to enable two-way progress sync.",
    },
    GlossaryEntry {
        key: "Emby",
        term: "Emby",
        expansion: "Emby Media Server",
        plain_explanation: "A cross-platform home media server that organizes your personal audiobooks and keeps track of where you left off.",
        beginner_tip: "Genesis converts Emby playback ticks to exact milliseconds automatically during sync.",
    },
    GlossaryEntry {
        key: "ABS",
        term: "ABS",
        expansion: "Audiobookshelf",
        plain_explanation: "A dedicated self-hosted audiobook and podcast server designed for chapter playback, bookmarks, and cross-device progress sync.",
        beginner_tip: "Add your Audiobookshelf URL and Bearer API token to mirror listening progress and Whispersync anchors.",
    },
    GlossaryEntry {
        key: "Kavita",
        term: "Kavita",
        expansion: "Kavita Self-Hosted Reader Server",
        plain_explanation: "A fast self-hosted library for e-books, comics, and manga with built-in web reading and progress tracking.",
        beginner_tip: "Connect Kavita with its API key to keep your reading progress unified across both libraries.",
    },
    GlossaryEntry {
        key: "Komga",
        term: "Komga",
        expansion: "Komga Comic & E-Book Server",
        plain_explanation: "A clean media server built for CBZ/CBR comics, manga, and EPUB books with OPDS support.",
        beginner_tip: "Pair Komga with Genesis so page progress stays aligned when switching devices.",
    },
    GlossaryEntry {
        key: "NFO",
        term: "NFO",
        expansion: "Structured XML Metadata Sidecar File",
        plain_explanation: "A small companion text/XML file saved next to each book or audiobook containing its title, author, summary, and series for media servers.",
        beginner_tip: "Use 'Export NFO' in Settings so Plex, Jellyfin, Emby, and Audiobookshelf immediately recognize your covers and summaries.",
    },
    GlossaryEntry {
        key: "API Key",
        term: "API Key",
        expansion: "Application Programming Interface Secret Token",
        plain_explanation: "A private digital passcode that lets Genesis securely talk to another app or media server without sharing your main password.",
        beginner_tip: "Genesis masks saved API keys after creation so no one glancing at your screen can copy them.",
    },
    GlossaryEntry {
        key: "Design Voice",
        term: "Design Voice",
        expansion: "Personal Default OmniVoice Narrator Profile",
        plain_explanation: "The built-in default narrator voice (tyler274/omnivoice-design) supporting Composite, Aha, Remielle, and Furina expressive styles.",
        beginner_tip: "You can listen right away with Design Voice or create your own personal cloned voice in 3 easy steps.",
    },
    GlossaryEntry {
        key: "HF Token",
        term: "HF Token",
        expansion: "Hugging Face Access Token",
        plain_explanation: "An optional read-only token used to download private or gated AI model files from Hugging Face.",
        beginner_tip: "Public models download with no token; only add one if you access private repositories.",
    },
    GlossaryEntry {
        key: "Two-Way Sync",
        term: "Two-Way Sync",
        expansion: "Bidirectional Progress Synchronization",
        plain_explanation: "Compares timestamps between Genesis and your home media server so whichever device you used most recently always wins.",
        beginner_tip: "Switch to Pull Only or Push Only if you want one server to stay strictly read-only.",
    },
    GlossaryEntry {
        key: "Furigana",
        term: "Furigana",
        expansion: "Phonetic Ruby Reading Guides",
        plain_explanation: "Small kana characters placed above (or beside) Japanese Kanji to show how each word is pronounced.",
        beginner_tip: "Pick 'Inline (Screen-Reader)' mode for clean phonetic access, and Read-Aloud automatically speaks readings once without repeating.",
    },
    GlossaryEntry {
        key: "Niqqud",
        term: "Niqqud",
        expansion: "Hebrew Vowel Diacritical Points",
        plain_explanation: "Tiny dots and dashes placed beneath or inside Hebrew letters that show the exact vowel sounds for learners and clear narration.",
        beginner_tip: "Switch between Full, Vowels Only, and Plain Consonants in the Reader whenever you prefer unpointed text.",
    },
    GlossaryEntry {
        key: "Cantillation",
        term: "Cantillation",
        expansion: "Trope / Te'amim / Qur'anic Tajweed & Svara Marks",
        plain_explanation: "Traditional musical, phrasing, and stress marks found in Hebrew, Arabic, Syriac, and Vedic classical texts.",
        beginner_tip: "Keep 'Full' enabled to study traditional recitation marks, or pick 'Vowels Only' for relaxed everyday reading.",
    },
    GlossaryEntry {
        key: "RTL",
        term: "RTL",
        expansion: "Right-to-Left Text Direction",
        plain_explanation: "Scripts such as Arabic, Hebrew, Persian, Urdu, and Syriac are read and laid out starting from the right edge of the page.",
        beginner_tip: "Picking any RTL language automatically flips the entire interface and book reader cleanly right-to-left.",
    },
    GlossaryEntry {
        key: "Tonal Script",
        term: "Tonal Script",
        expansion: "Tone-Marked Writing System",
        plain_explanation: "Languages like Vietnamese, Yoruba, Mandarin, and Thai where pitch contour changes word meaning—shown via tone marks or ruby guides.",
        beginner_tip: "Genesis adds generous line height and crisp mark positioning so stacked tone marks never clip or collide.",
    },
    GlossaryEntry {
        key: "Gemini Translation",
        term: "Gemini Translation",
        expansion: "AI Parallel Translation (gemini-4-neon / gemini-4-helium)",
        plain_explanation: "Translates book passages alongside the original text with optional furigana, vowel points, cantillation marks, and cultural notes.",
        beginner_tip: "gemini-4-neon is the recommended default model; switch to gemini-4-helium if your endpoint prefers Helium.",
    },
    GlossaryEntry {
        key: "Voice Cloning",
        term: "Voice Cloning",
        expansion: "Custom Neural Narrator Creation",
        plain_explanation: "Learns the natural warmth, rhythm, and tone of your voice from short recordings—never robotic!—so your own voice can read any book aloud.",
        beginner_tip: "Use the guided 3-step wizard: read 1–3 short prompts in a quiet room, choose your engine, and audition your voice.",
    },
    GlossaryEntry {
        key: "Zero-Shot Cloning",
        term: "Zero-Shot Cloning",
        expansion: "Instant Voice Cloning Without Fine-Tuning",
        plain_explanation: "Recreates a speaker's vocal timbre from just 6–30 seconds of clean reference audio without hours of GPU training.",
        beginner_tip: "Adding 2–3 clips with different moods (narrative, dialogue, calm) produces much richer expression.",
    },
    GlossaryEntry {
        key: "Multi-Sample Composite",
        term: "Multi-Sample Composite",
        expansion: "Combined Reference Audio Prompt",
        plain_explanation: "Joins several short voice clips with tiny 200 ms silence gaps and balanced loudness into one high-quality voice reference.",
        beginner_tip: "Always normalize clips evenly and add transcripts when you can for the cleanest pronunciation.",
    },
    GlossaryEntry {
        key: "Neural Read-Aloud",
        term: "Neural Read-Aloud",
        expansion: "Cloned AI Voice Book Narration",
        plain_explanation: "Reads chapters aloud using your active cloned voice (Design or your own) on OmniVoice or Qwen3-TTS, falling back to browser speech offline.",
        beginner_tip: "Enjoy expressive human-like narration whenever genesis-server is reachable, even for books without an M4B file.",
    },
    GlossaryEntry {
        key: "Tag Browser",
        term: "Tag Browser",
        expansion: "9-Category Library Filter Tree",
        plain_explanation: "Shows clickable counts across authors, series, tags, languages, formats, publishers, ratings, news, and identifiers—just like desktop Calibre.",
        beginner_tip: "Click any item in the sidebar to filter your shelf instantly, or click again to broaden your search.",
    },
    GlossaryEntry {
        key: "Saved Search",
        term: "Saved Search",
        expansion: "Reusable One-Click Library Filter",
        plain_explanation: "Bookmarks a Calibre search query (such as unread sci-fi or 4-star audiobooks) as a quick chip above your library.",
        beginner_tip: "Type any filter, hit Save Search, and reuse it whenever your collection grows.",
    },
    GlossaryEntry {
        key: "Catalog",
        term: "Catalog",
        expansion: "Exportable Library Index (CSV / BibTeX / XML / EPUB)",
        plain_explanation: "Downloads a portable snapshot of your library metadata for spreadsheets, academic citations, backups, or reading offline.",
        beginner_tip: "Pick CSV for Excel/Sheets, BibTeX for papers, XML for archiving, or EPUB to browse your catalog on an e-reader.",
    },
    GlossaryEntry {
        key: "EPUB Editor",
        term: "EPUB Editor",
        expansion: "Built-In Tweak Book File Inspector & Validator",
        plain_explanation: "Lets you inspect and edit HTML/CSS files inside an EPUB book and run a health check for broken links or XML issues.",
        beginner_tip: "Run 'Check Book' after making edits to catch typos or missing manifest entries early.",
    },
    GlossaryEntry {
        key: "Full-DB Backup",
        term: "Full-DB Backup",
        expansion: "Single-File `.genesis-backup.db` Archive",
        plain_explanation: "Packs your entire library catalog, book files, covers, optional Whispersync reading progress, and cloned voices into one portable SQLite file.",
        beginner_tip: "Download a full backup before big upgrades or when moving Genesis to a new computer—one file holds everything safely.",
    },
    GlossaryEntry {
        key: "Python Calibre Migration",
        term: "Python Calibre Migration",
        expansion: "Zero-Loss Desktop Calibre Library Switchover",
        plain_explanation: "Reads an existing desktop Calibre library (books, metadata, custom columns, saved searches, and virtual libraries) and prepares it for Genesis.",
        beginner_tip: "Start with 'Scan for Python Calibre Libraries' and preview the migration plan before running switchover.",
    },
    GlossaryEntry {
        key: "Deduplication",
        term: "Deduplication",
        expansion: "Content-Addressed Duplicate Storage Savings",
        plain_explanation: "Detects identical file contents inside a backup so the exact same bytes are only stored once, shrinking backup file size without losing anything.",
        beginner_tip: "Check 'Saved by dedup' after creating a backup to see how much disk space was automatically saved.",
    },
    GlossaryEntry {
        key: "SHA-256 Verification",
        term: "SHA-256 Verification",
        expansion: "Cryptographic File Fingerprint Integrity Check",
        plain_explanation: "Recomputes a unique mathematical fingerprint for every file and manifest inside a backup to prove nothing was corrupted or altered.",
        beginner_tip: "Run 'Verify Backup Integrity' after copying a backup to a USB drive or cloud folder to confirm it restores cleanly.",
    },
    GlossaryEntry {
        key: "Safe Copy Migrate",
        term: "Safe Copy Migrate",
        expansion: "Non-Destructive Copy-and-Verify Migration Mode",
        plain_explanation: "Copies your desktop Calibre library into a brand-new target folder and verifies every file, leaving your original Python Calibre folder completely untouched.",
        beginner_tip: "Keep Safe Copy Migrate selected unless you specifically want an in-place switchover with a pre-migration backup.",
    },
];

fn normalize_key(input: &str) -> String {
    input
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Case-insensitive, punctuation-tolerant lookup into [`GLOSSARY`].
///
/// Accepts variants like `"a/b take"`, `"ab_take"`, `"Read-Aloud"`, `"read aloud"`, or `"CUDA"`.
pub fn lookup_glossary(key: &str) -> Option<&'static GlossaryEntry> {
    let target = normalize_key(key);
    if target.is_empty() {
        return None;
    }
    GLOSSARY.iter().find(|entry| {
        normalize_key(entry.key) == target || normalize_key(entry.term) == target
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUIRED_KEYS: &[&str] = &[
        "GPU",
        "CUDA",
        "cuTile",
        "WGPU",
        "CPU",
        "VRAM",
        "TTS",
        "STT",
        "LLM",
        "RTF",
        "WER",
        "OPDS",
        "EPUB",
        "M4B",
        "AZW3",
        "CBZ",
        "FB2",
        "Whispersync",
        "Fictionary",
        "SSE",
        "WASM",
        "Non-Commercial",
        "Local Diffusion",
        "SVG Cover Art",
        "Aha Narrator",
        "A/B Take",
        "WPM",
        "Sleep Timer",
        "Read-Aloud",
        "Plex",
        "Jellyfin",
        "Emby",
        "ABS",
        "Kavita",
        "Komga",
        "NFO",
        "API Key",
        "Design Voice",
        "HF Token",
        "Two-Way Sync",
        "Furigana",
        "Niqqud",
        "Cantillation",
        "RTL",
        "Tonal Script",
        "Gemini Translation",
        "Voice Cloning",
        "Zero-Shot Cloning",
        "Multi-Sample Composite",
        "Neural Read-Aloud",
        "Tag Browser",
        "Saved Search",
        "Catalog",
        "EPUB Editor",
        "Full-DB Backup",
        "Python Calibre Migration",
        "Deduplication",
        "SHA-256 Verification",
        "Safe Copy Migrate",
    ];

    #[test]
    fn glossary_contains_at_least_62_complete_entries() {
        assert!(
            GLOSSARY.len() >= 62,
            "expected >= 62 glossary entries, got {}",
            GLOSSARY.len()
        );
        for entry in GLOSSARY {
            assert!(!entry.key.trim().is_empty(), "empty key");
            assert!(!entry.term.trim().is_empty(), "empty term for {}", entry.key);
            assert!(
                !entry.expansion.trim().is_empty(),
                "empty expansion for {}",
                entry.key
            );
            assert!(
                !entry.plain_explanation.trim().is_empty(),
                "empty plain_explanation for {}",
                entry.key
            );
            assert!(
                !entry.beginner_tip.trim().is_empty(),
                "empty beginner_tip for {}",
                entry.key
            );
        }
    }

    #[test]
    fn glossary_covers_all_required_keys_with_normalized_lookup() {
        for &k in REQUIRED_KEYS {
            let found = lookup_glossary(k)
                .unwrap_or_else(|| panic!("missing required glossary entry for '{k}'"));
            assert!(!found.plain_explanation.is_empty());
        }
        assert_eq!(lookup_glossary("  cutile ").unwrap().key, "cuTile");
        assert_eq!(lookup_glossary("ab_take").unwrap().key, "A/B Take");
        assert_eq!(lookup_glossary("a/b take").unwrap().key, "A/B Take");
        assert_eq!(lookup_glossary("read aloud").unwrap().key, "Read-Aloud");
        assert_eq!(lookup_glossary("non commercial").unwrap().key, "Non-Commercial");
        assert_eq!(lookup_glossary("svg_cover_art").unwrap().key, "SVG Cover Art");
        assert!(lookup_glossary("   ").is_none());
        assert!(lookup_glossary("definitely-not-a-real-term").is_none());
    }
}
