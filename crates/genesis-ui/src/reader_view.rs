//! Read-Along Viewer pane integrating `genesis_reader`'s `Timeline`, chapter jump index,
//! `time_ms` scrubbing, faithful/study edition toggle preserving source anchors, and
//! highlighted active block spans.

use genesis_reader::{
    ActiveSpan, ChapterEntry, Edition, ReadAlongPassageKind, SwitchResult, Timeline,
    TimelinePassage,
};
use egui::{Color32, RichText, ScrollArea, Ui};

/// Headless state backing the Read-Along Viewer pane.
#[derive(Debug, Clone)]
pub struct ReaderPaneState {
    pub book_title: String,
    pub faithful: Option<Timeline>,
    pub study: Option<Timeline>,
    pub edition: Edition,
    pub time_ms: u64,
    pub active_span: Option<ActiveSpan>,
    pub last_switch: Option<SwitchResult>,
    pub last_seek_us: u128,
}

impl Default for ReaderPaneState {
    fn default() -> Self {
        Self::with_timelines(
            "Sample Read-Along Book",
            Some(sample_faithful_timeline()),
            Some(sample_study_timeline()),
        )
    }
}

impl ReaderPaneState {
    /// Construct a reader pane from optional `faithful` and `study` timelines.
    pub fn with_timelines(
        book_title: impl Into<String>,
        faithful: Option<Timeline>,
        study: Option<Timeline>,
    ) -> Self {
        let edition = if faithful.is_some() {
            Edition::Faithful
        } else {
            Edition::Study
        };
        let mut state = Self {
            book_title: book_title.into(),
            faithful,
            study,
            edition,
            time_ms: 0,
            active_span: None,
            last_switch: None,
            last_seek_us: 0,
        };
        state.seek_to(0);
        state
    }

    /// Return the currently active edition timeline.
    pub fn current_timeline(&self) -> Option<&Timeline> {
        match self.edition {
            Edition::Faithful => self.faithful.as_ref(),
            Edition::Study => self.study.as_ref(),
        }
    }

    /// Total duration (ms) of the active edition timeline.
    pub fn duration_ms(&self) -> u64 {
        self.current_timeline().map_or(0, Timeline::duration_ms)
    }

    /// Contiguous chapters in the active edition timeline for chapter jump controls.
    pub fn chapters(&self) -> Vec<ChapterEntry> {
        self.current_timeline()
            .map(Timeline::chapter_starts)
            .unwrap_or_default()
    }

    /// Seek the active timeline to `time_ms` and cache the resolved [`ActiveSpan`].
    pub fn seek_to(&mut self, time_ms: u64) -> Option<&ActiveSpan> {
        let started = std::time::Instant::now();
        let (clamped, span) = {
            let timeline = self.current_timeline()?;
            let clamped = time_ms.min(timeline.duration_ms().saturating_sub(1));
            (clamped, timeline.seek(clamped))
        };
        self.time_ms = clamped;
        self.active_span = Some(span);
        self.last_seek_us = started.elapsed().as_micros();
        self.active_span.as_ref()
    }

    /// Jump directly to the start of chapter `chapter_idx`.
    pub fn jump_to_chapter(&mut self, chapter_idx: usize) -> Option<&ActiveSpan> {
        let chapters = self.chapters();
        let entry = chapters.get(chapter_idx)?;
        self.seek_to(entry.start_ms)
    }

    /// Toggle between `faithful` and `study` editions via `Timeline::switch_from`,
    /// preserving the active source anchor (and never copying raw cross-edition timestamps).
    pub fn toggle_edition(&mut self) -> Option<SwitchResult> {
        self.set_edition(self.edition.other())
    }

    /// Switch to `target` edition via `Timeline::switch_from`.
    pub fn set_edition(&mut self, target: Edition) -> Option<SwitchResult> {
        if target == self.edition {
            return None;
        }
        let (src, dst) = match (self.edition, target) {
            (Edition::Faithful, Edition::Study) => (self.faithful.as_ref()?, self.study.as_ref()?),
            (Edition::Study, Edition::Faithful) => (self.study.as_ref()?, self.faithful.as_ref()?),
            _ => return None,
        };
        let result = dst.switch_from(src, self.time_ms);
        self.edition = target;
        self.time_ms = result.time_ms;
        self.active_span = Some(result.active_span.clone());
        self.last_switch = Some(result.clone());
        Some(result)
    }
}

/// Format milliseconds as `MM:SS.d` or `H:MM:SS`.
pub fn format_time_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let tenths = (ms % 1000) / 100;
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}.{tenths}")
    }
}

/// Render the Read-Along Viewer pane with edition toggle, chapter jumps, `time_ms` scrubber,
/// and highlighted active block span.
pub fn render_reader_pane(ui: &mut Ui, state: &mut ReaderPaneState) {
    ui.horizontal(|ui| {
        ui.heading(format!("Read-Along — {}", state.book_title));
        ui.separator();

        let has_faithful = state.faithful.is_some();
        let has_study = state.study.is_some();
        if ui
            .add_enabled(
                has_faithful,
                egui::Button::selectable(state.edition == Edition::Faithful, "Faithful"),
            )
            .clicked()
        {
            state.set_edition(Edition::Faithful);
        }
        if ui
            .add_enabled(
                has_study,
                egui::Button::selectable(state.edition == Edition::Study, "Study"),
            )
            .clicked()
        {
            state.set_edition(Edition::Study);
        }

        if let Some(switch) = &state.last_switch {
            let note = if switch.exited_commentary {
                format!("Anchor {} (exited commentary)", switch.source_anchor)
            } else {
                format!("Anchor {}", switch.source_anchor)
            };
            ui.label(RichText::new(note).small().weak());
        }
    });

    ui.separator();

    let duration = state.duration_ms();
    if duration == 0 {
        ui.label("No read-along timeline loaded for this book.");
        return;
    }

    // Scrubber bar
    let max_ms = duration.saturating_sub(1);
    let mut time_ms = state.time_ms.min(max_ms);
    ui.horizontal(|ui| {
        ui.label(format_time_ms(time_ms));
        let slider = egui::Slider::new(&mut time_ms, 0..=max_ms)
            .show_value(false)
            .text("ms");
        if ui.add_sized([340.0, 20.0], slider).changed() {
            state.seek_to(time_ms);
        }
        ui.label(format_time_ms(duration));
        if let Some(active) = &state.active_span {
            ui.separator();
            ui.label(
                RichText::new(format!(
                    "block {} · seek {} µs",
                    active.block_id, state.last_seek_us
                ))
                .small()
                .weak(),
            );
        }
    });

    ui.separator();

    // Chapter jump bar
    let chapters = state.chapters();
    let active_chapter = state.active_span.as_ref().map(|s| s.chapter.clone());
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Chapters:").strong());
        for (idx, chapter) in chapters.iter().enumerate() {
            let selected = active_chapter.as_deref() == Some(chapter.chapter.as_str());
            let label = format!("{} ({})", chapter.chapter, format_time_ms(chapter.start_ms));
            if ui.selectable_label(selected, label).clicked() {
                state.jump_to_chapter(idx);
            }
        }
    });

    ui.separator();

    // Passage list with highlighted active block span
    let active_index = state.active_span.as_ref().map(|s| s.index);
    let passages: Vec<TimelinePassage> = state
        .current_timeline()
        .map(|tl| tl.passages().to_vec())
        .unwrap_or_default();

    ScrollArea::vertical()
        .id_salt("reader_passages_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (idx, passage) in passages.iter().enumerate() {
                let is_active = active_index == Some(idx);
                let is_commentary = passage.kind == ReadAlongPassageKind::Commentary;

                let frame = egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .fill(if is_active {
                        Color32::from_rgb(48, 72, 110)
                    } else if is_commentary {
                        Color32::from_rgb(42, 46, 54)
                    } else {
                        Color32::TRANSPARENT
                    })
                    .corner_radius(4.0);

                frame.show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let tag = if is_commentary { "NOTE" } else { "SRC" };
                        let meta = format!(
                            "[{}] {} – {} · {} · {}",
                            tag,
                            format_time_ms(passage.start_ms),
                            format_time_ms(passage.end_ms),
                            passage.chapter,
                            passage.primary_anchor(),
                        );
                        ui.label(RichText::new(meta).small().weak());
                    });
                    let mut text = RichText::new(&passage.text);
                    if is_active {
                        text = text.strong().color(Color32::from_rgb(245, 248, 255));
                    } else if is_commentary {
                        text = text.italics();
                    }
                    if ui.add(egui::Label::new(text).sense(egui::Sense::click())).clicked() {
                        state.seek_to(passage.start_ms);
                    }
                });
            }
        });
}

/// Built-in sample faithful edition timeline used for demos and headless UI render tests.
pub fn sample_faithful_timeline() -> Timeline {
    let passages = vec![
        TimelinePassage {
            start_ms: 0,
            end_ms: 4_000,
            keys: vec!["ch1-b0".to_string()],
            chapter: "Chapter 1".to_string(),
            text: "The rain tapped steadily against the observatory dome.".to_string(),
            kind: ReadAlongPassageKind::Source,
            utf8_start: Some(0),
            utf8_end: Some(55),
            utf16_start: Some(0),
            utf16_end: Some(55),
        },
        TimelinePassage {
            start_ms: 4_000,
            end_ms: 9_000,
            keys: vec!["ch1-b1".to_string()],
            chapter: "Chapter 1".to_string(),
            text: "Are you certain the signal came from the harbor?".to_string(),
            kind: ReadAlongPassageKind::Source,
            utf8_start: Some(56),
            utf8_end: Some(105),
            utf16_start: Some(56),
            utf16_end: Some(105),
        },
        TimelinePassage {
            start_ms: 9_000,
            end_ms: 14_500,
            keys: vec!["ch2-b0".to_string()],
            chapter: "Chapter 2".to_string(),
            text: "At dawn, the brass lanterns went out one by one.".to_string(),
            kind: ReadAlongPassageKind::Source,
            utf8_start: Some(0),
            utf8_end: Some(50),
            utf16_start: Some(0),
            utf16_end: Some(50),
        },
    ];
    Timeline::from_passages(Edition::Faithful, "sha256-faithful-sample", 14_500, passages)
        .expect("valid sample faithful timeline")
}

/// Built-in sample study edition timeline with inline commentary anchored to source blocks.
pub fn sample_study_timeline() -> Timeline {
    let passages = vec![
        TimelinePassage {
            start_ms: 0,
            end_ms: 4_500,
            keys: vec!["ch1-b0".to_string()],
            chapter: "Chapter 1".to_string(),
            text: "The rain tapped steadily against the observatory dome.".to_string(),
            kind: ReadAlongPassageKind::Source,
            utf8_start: Some(0),
            utf8_end: Some(55),
            utf16_start: Some(0),
            utf16_end: Some(55),
        },
        TimelinePassage {
            start_ms: 4_500,
            end_ms: 10_000,
            keys: vec!["ch1-b0".to_string()],
            chapter: "Chapter 1".to_string(),
            text: "Study note: The observatory dome introduces the motif of enclosed listening."
                .to_string(),
            kind: ReadAlongPassageKind::Commentary,
            utf8_start: None,
            utf8_end: None,
            utf16_start: None,
            utf16_end: None,
        },
        TimelinePassage {
            start_ms: 10_000,
            end_ms: 15_000,
            keys: vec!["ch1-b1".to_string()],
            chapter: "Chapter 1".to_string(),
            text: "Are you certain the signal came from the harbor?".to_string(),
            kind: ReadAlongPassageKind::Source,
            utf8_start: Some(56),
            utf8_end: Some(105),
            utf16_start: Some(56),
            utf16_end: Some(105),
        },
        TimelinePassage {
            start_ms: 15_000,
            end_ms: 21_000,
            keys: vec!["ch2-b0".to_string()],
            chapter: "Chapter 2".to_string(),
            text: "At dawn, the brass lanterns went out one by one.".to_string(),
            kind: ReadAlongPassageKind::Source,
            utf8_start: Some(0),
            utf8_end: Some(50),
            utf16_start: Some(0),
            utf16_end: Some(50),
        },
    ];
    Timeline::from_passages(Edition::Study, "sha256-study-sample", 21_000, passages)
        .expect("valid sample study timeline")
}
