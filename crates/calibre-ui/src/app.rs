//! Top-level headless `AppState`, keyboard-first shortcut handling, `egui` UI rendering
//! across Library Browser (virtualized `ScrollArea::show_rows`), Read-Along Viewer, and
//! embedded Live Audiobook Studio, plus `eframe::App` shell.

use std::path::PathBuf;

use egui::{
    CentralPanel, Color32, Context, Id, Key, Modifiers, Panel, RichText, ScrollArea, Ui, Window,
};

use crate::library::{LibraryLoadStatus, LibraryLoader, LibraryState};
use crate::reader_view::{ReaderPaneState, render_reader_pane};
use crate::studio::{
    CHUNK_COLUMNS, MOODS, PACES, StudioChunkInput, StudioController, StudioRunState, StudioState,
    format_chunk_status, format_telemetry,
};

/// Active main view tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewTab {
    Library,
    Reader,
    Studio,
}

impl ViewTab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Library => "Library",
            Self::Reader => "Read-Along",
            Self::Studio => "Audiobook Studio",
        }
    }
}

/// Logical keyboard-first shortcut actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutAction {
    FocusSearch,
    NextBook,
    PrevBook,
    OpenReadAlong,
    StartAudiobookStudio,
    SwitchTab(ViewTab),
}

/// Complete headless desktop application state testable without a Wayland/X11 window.
pub struct AppState {
    pub active_tab: ViewTab,
    pub library: LibraryState,
    pub library_loader: Option<LibraryLoader>,
    pub reader: ReaderPaneState,
    pub studio: StudioState,
    pub studio_controller: StudioController,
    pub search_focus_requested: bool,
    pub status_banner: String,
    pub library_path_input: String,
}

impl Default for AppState {
    fn default() -> Self {
        Self::headless()
    }
}

impl AppState {
    /// Create a headless `AppState` with no background DB loader spawned yet.
    pub fn headless() -> Self {
        Self {
            active_tab: ViewTab::Library,
            library: LibraryState::default(),
            library_loader: None,
            reader: ReaderPaneState::default(),
            studio: StudioState::default(),
            studio_controller: StudioController::new(),
            search_focus_requested: false,
            status_banner: "Ready".to_string(),
            library_path_input: String::new(),
        }
    }

    /// Create an `AppState` wired to a background `tokio` SeaORM library loader.
    pub fn with_library_loader(initial_root: Option<PathBuf>) -> Self {
        let loader = LibraryLoader::spawn();
        let mut library_path_input = String::new();
        if let Some(root) = initial_root {
            library_path_input = root.display().to_string();
            loader.open_async(root);
        }
        Self {
            active_tab: ViewTab::Library,
            library: LibraryState::default(),
            library_loader: Some(loader),
            reader: ReaderPaneState::default(),
            studio: StudioState::default(),
            studio_controller: StudioController::new(),
            search_focus_requested: false,
            status_banner: "Loading library on background runtime…".to_string(),
            library_path_input,
        }
    }

    /// Open a Calibre library directory asynchronously on the background `tokio` worker.
    pub fn open_library_async(&mut self, root: impl Into<PathBuf>) {
        let path = root.into();
        self.library_path_input = path.display().to_string();
        if self.library_loader.is_none() {
            self.library_loader = Some(LibraryLoader::spawn());
        }
        if let Some(loader) = &self.library_loader {
            loader.open_async(path.clone());
        }
        self.status_banner = format!("Opening {}…", path.display());
    }

    /// Drain all pending non-blocking events from the DB loader and Studio controller.
    pub fn poll_background_events(&mut self) {
        if let Some(loader) = &self.library_loader {
            for event in loader.drain_events() {
                self.library.apply_event(event);
            }
            match &self.library.load_status {
                LibraryLoadStatus::Loaded { count, elapsed, .. } => {
                    self.status_banner = format!(
                        "Loaded {count} books in {:.1} ms",
                        elapsed.as_secs_f64() * 1000.0
                    );
                }
                LibraryLoadStatus::Error(err) => {
                    self.status_banner = format!("Library error: {err}");
                }
                _ => {}
            }
        }
        for event in self.studio_controller.drain_events() {
            self.studio.apply_event(event);
        }
    }

    /// Dispatch a keyboard-first shortcut action.
    pub fn handle_shortcut(&mut self, action: ShortcutAction) {
        match action {
            ShortcutAction::FocusSearch => {
                self.active_tab = ViewTab::Library;
                self.search_focus_requested = true;
            }
            ShortcutAction::NextBook => {
                self.active_tab = ViewTab::Library;
                self.library.select_next();
            }
            ShortcutAction::PrevBook => {
                self.active_tab = ViewTab::Library;
                self.library.select_prev();
            }
            ShortcutAction::OpenReadAlong => {
                if let Some(book) = self.library.selected_book() {
                    self.reader.book_title = book.title.clone();
                }
                self.active_tab = ViewTab::Reader;
            }
            ShortcutAction::StartAudiobookStudio => {
                let title = self
                    .library
                    .selected_book()
                    .map(|b| b.title.clone())
                    .unwrap_or_else(|| "Selected Book".to_string());
                let chunks = StudioChunkInput::sample_script(&title);
                self.studio.reset();
                self.studio_controller.start_fixture_render(chunks);
                self.active_tab = ViewTab::Studio;
                self.status_banner = format!("Started in-process Audiobook Studio for \"{title}\"");
            }
            ShortcutAction::SwitchTab(tab) => {
                self.active_tab = tab;
            }
        }
    }
}

/// Process keyboard-first shortcuts from the current `egui::Context` input state.
fn process_keyboard_shortcuts(ctx: &Context, state: &mut AppState) {
    let text_focused = ctx.egui_wants_keyboard_input();
    let actions = ctx.input(|input| {
        let mut out = Vec::new();
        let ctrl = input.modifiers.command || input.modifiers.ctrl;
        if (ctrl && input.key_pressed(Key::F)) || (!text_focused && input.key_pressed(Key::Slash)) {
            out.push(ShortcutAction::FocusSearch);
        }
        if !text_focused {
            if input.key_pressed(Key::ArrowDown) || input.key_pressed(Key::J) {
                out.push(ShortcutAction::NextBook);
            }
            if input.key_pressed(Key::ArrowUp) || input.key_pressed(Key::K) {
                out.push(ShortcutAction::PrevBook);
            }
            if input.key_pressed(Key::Enter)
                || (input.modifiers.contains(Modifiers::CTRL) && input.key_pressed(Key::R))
            {
                out.push(ShortcutAction::OpenReadAlong);
            }
            if (ctrl && input.modifiers.shift && input.key_pressed(Key::A))
                || input.key_pressed(Key::S)
            {
                out.push(ShortcutAction::StartAudiobookStudio);
            }
            if input.key_pressed(Key::Num1) {
                out.push(ShortcutAction::SwitchTab(ViewTab::Library));
            }
            if input.key_pressed(Key::Num2) {
                out.push(ShortcutAction::SwitchTab(ViewTab::Reader));
            }
            if input.key_pressed(Key::Num3) {
                out.push(ShortcutAction::SwitchTab(ViewTab::Studio));
            }
        }
        out
    });
    for action in actions {
        state.handle_shortcut(action);
    }
}

/// Render the full Calibre Desktop UI into `ui`. Usable from both `eframe::App::ui` and
/// headless `egui::Context::run_ui` tests.
pub fn render_app_ui(ui: &mut Ui, state: &mut AppState) {
    state.poll_background_events();
    let ctx = ui.ctx().clone();
    process_keyboard_shortcuts(&ctx, state);

    Panel::top("calibre_top_nav").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Genesis: As I've Written").strong());
            ui.separator();
            for tab in [ViewTab::Library, ViewTab::Reader, ViewTab::Studio] {
                if ui
                    .selectable_label(state.active_tab == tab, tab.label())
                    .clicked()
                {
                    state.active_tab = tab;
                }
            }
            ui.separator();
            ui.label(
                RichText::new(format!("{} books", state.library.books.len()))
                    .small()
                    .weak(),
            );
            if !state.status_banner.is_empty() {
                ui.separator();
                ui.label(RichText::new(&state.status_banner).small().weak());
            }
        });
    });

    CentralPanel::default_margins().show(ui, |ui| match state.active_tab {
        ViewTab::Library => render_library_view(ui, state),
        ViewTab::Reader => render_reader_pane(ui, &mut state.reader),
        ViewTab::Studio => render_studio_view(ui, state),
    });

    render_revise_dialog(&ctx, state);
}

fn render_library_view(ui: &mut Ui, state: &mut AppState) {
    // Search & open bar
    ui.horizontal(|ui| {
        ui.label("Search:");
        let search_id = Id::new("library_search_input");
        let resp = ui.add(
            egui::TextEdit::singleline(&mut state.library.search_query)
                .id(search_id)
                .hint_text("title, author:name, tag:sci-fi, format:epub…")
                .desired_width(340.0),
        );
        if state.search_focus_requested {
            resp.request_focus();
            state.search_focus_requested = false;
        }
        if resp.changed() {
            state.library.apply_filter();
        }
        if ui.button("Clear").clicked() {
            state.library.set_search_query("");
        }
        ui.label(
            RichText::new(format!(
                "{} / {} shown ({:.2} ms)",
                state.library.filtered_indices.len(),
                state.library.books.len(),
                state.library.last_filter_duration.as_secs_f64() * 1000.0
            ))
            .small()
            .weak(),
        );
    });

    ui.separator();

    // Right details pane
    Panel::right("book_details_pane")
        .default_size(320.0)
        .min_size(220.0)
        .show(ui, |ui| {
            ui.heading("Book Details");
            ui.separator();
            let selected = state.library.selected_book().cloned();
            if let Some(book) = selected {
                ui.label(RichText::new(&book.title).strong());
                ui.label(format!("Authors: {}", book.authors_display));
                if let Some(series) = &book.series {
                    ui.label(format!("Series: {} #{}", series, book.series_index));
                }
                if !book.tags_display.is_empty() {
                    ui.label(format!("Tags: {}", book.tags_display));
                }
                if let Some(publisher) = &book.publisher {
                    ui.label(format!("Publisher: {publisher}"));
                }
                ui.label(format!("Formats: {}", book.formats_display));
                ui.label(format!("ID: {}", book.id));
                if let Some(comments) = &book.comments {
                    ui.separator();
                    ui.label(comments);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("Open Read-Along").clicked() {
                        state.handle_shortcut(ShortcutAction::OpenReadAlong);
                    }
                    if ui.button("Start Audiobook Studio").clicked() {
                        state.handle_shortcut(ShortcutAction::StartAudiobookStudio);
                    }
                });
            } else {
                ui.label(RichText::new("No book selected.").weak());
            }
        });

    // Virtualized book list via egui::ScrollArea::show_rows
    let total_rows = state.library.filtered_indices.len();
    let row_height = state.library.row_height;
    let mut clicked_pos: Option<usize> = None;

    ScrollArea::vertical()
        .id_salt("library_virtual_rows")
        .auto_shrink([false, false])
        .show_rows(ui, row_height, total_rows, |ui, row_range| {
            for pos in row_range {
                let idx = state.library.filtered_indices[pos];
                let book = &state.library.books[idx];
                let is_selected = state.library.selected_pos == Some(pos);
                let label = format!(
                    "{}  —  {}  [{}]",
                    book.title, book.authors_display, book.formats_display
                );
                let resp = ui.add_sized(
                    [ui.available_width(), row_height],
                    egui::Button::selectable(is_selected, label),
                );
                if resp.clicked() {
                    clicked_pos = Some(pos);
                }
            }
        });

    if let Some(pos) = clicked_pos {
        state.library.select_pos(pos);
    }
    state.library.scroll_to_selection = false;
}

fn render_studio_view(ui: &mut Ui, state: &mut AppState) {
    ui.horizontal(|ui| {
        ui.heading("Live Audiobook Studio");
        ui.separator();
        ui.label(
            RichText::new(format!(
                "Engine: {} · Zero HTTP hop · {}",
                state.studio.engine_name,
                state.studio.run_state.label()
            ))
            .small()
            .weak(),
        );
    });

    ui.horizontal(|ui| {
        if ui.button("Start Render").clicked() {
            let title = state
                .library
                .selected_book()
                .map(|b| b.title.clone())
                .unwrap_or_else(|| "Selected Book".to_string());
            state
                .studio_controller
                .start_fixture_render(StudioChunkInput::sample_script(&title));
        }
        let is_paused = state.studio.run_state == StudioRunState::Paused;
        let is_running = state.studio.run_state == StudioRunState::Running;
        if ui
            .add_enabled(
                is_running || is_paused,
                egui::Button::new(if is_paused { "Resume" } else { "Pause" }),
            )
            .clicked()
        {
            state.studio_controller.set_paused(!is_paused);
        }
        if ui
            .add_enabled(is_running || is_paused, egui::Button::new("Cancel"))
            .clicked()
        {
            state.studio_controller.cancel();
        }
        let pending_revs = state.studio_controller.revision_queue().len();
        if pending_revs > 0 {
            ui.label(
                RichText::new(format!("{pending_revs} revision(s) queued"))
                    .small()
                    .color(Color32::from_rgb(240, 190, 90)),
            );
        }
    });

    // Live telemetry line with rolling ETA / estimated finish time
    if let Some(progress) = &state.studio.latest_progress {
        let frac = if progress.total > 0 {
            (progress.completed as f32 / progress.total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        ui.add(egui::ProgressBar::new(frac).text(format_telemetry(progress, None)));
    } else {
        ui.add(egui::ProgressBar::new(0.0).text("Idle · ETA —"));
    }

    if let Some(err) = &state.studio.last_error {
        ui.label(RichText::new(format!("Error: {err}")).color(Color32::from_rgb(230, 95, 95)));
    }

    ui.separator();
    ui.label(RichText::new("Completed Chunks").strong());

    let mut play_chunk_id: Option<String> = None;
    let mut revise_chunk_id: Option<String> = None;

    ScrollArea::both()
        .id_salt("studio_chunks_table")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("completed_chunks_grid")
                .striped(true)
                .min_col_width(48.0)
                .show(ui, |ui| {
                    for col in CHUNK_COLUMNS {
                        ui.label(RichText::new(*col).strong());
                    }
                    ui.label(RichText::new("Actions").strong());
                    ui.end_row();

                    for chunk in &state.studio.chunks {
                        ui.label(&chunk.chapter_title);
                        ui.label(chunk.index.to_string());
                        ui.label(&chunk.speaker);
                        ui.label(chunk.delivery_label());
                        ui.label(format_chunk_status(chunk.status));
                        ui.label(chunk.text_preview(90));
                        ui.horizontal(|ui| {
                            if ui.small_button("Play").clicked() {
                                play_chunk_id = Some(chunk.id.clone());
                            }
                            if ui.small_button("Revise chunk…").clicked() {
                                revise_chunk_id = Some(chunk.id.clone());
                            }
                        });
                        ui.end_row();
                    }
                });
        });

    if let Some(id) = play_chunk_id {
        state.studio_controller.play_chunk(&id);
    }
    if let Some(id) = revise_chunk_id
        && let Some(chunk) = state.studio.chunk(&id).cloned()
    {
        state.studio.revise_dialog.open_for(&chunk);
    }
}

fn render_revise_dialog(ctx: &Context, state: &mut AppState) {
    if !state.studio.revise_dialog.open {
        return;
    }
    let mut open = state.studio.revise_dialog.open;
    let mut submit = false;
    let mut cancel = false;

    Window::new("Revise chunk…")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(420.0)
        .show(ctx, |ui| {
            let dlg = &mut state.studio.revise_dialog;
            ui.label(RichText::new(format!("Chunk: {}", dlg.chunk_id)).weak());
            ui.separator();

            egui::Grid::new("revise_chunk_form")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Speaker:");
                    ui.text_edit_singleline(&mut dlg.speaker);
                    ui.end_row();

                    ui.label("Mood:");
                    egui::ComboBox::from_id_salt("revise_mood_combo")
                        .selected_text(&dlg.mood)
                        .show_ui(ui, |ui| {
                            for mood in MOODS {
                                ui.selectable_value(&mut dlg.mood, (*mood).to_string(), *mood);
                            }
                        });
                    ui.end_row();

                    ui.label("Intensity:");
                    ui.add(egui::Slider::new(&mut dlg.intensity, 0..=2));
                    ui.end_row();

                    ui.label("Pace:");
                    egui::ComboBox::from_id_salt("revise_pace_combo")
                        .selected_text(&dlg.pace)
                        .show_ui(ui, |ui| {
                            for pace in PACES {
                                ui.selectable_value(&mut dlg.pace, (*pace).to_string(), *pace);
                            }
                        });
                    ui.end_row();

                    ui.label("Pause (ms):");
                    ui.add(egui::DragValue::new(&mut dlg.pause_ms).range(0..=5000).speed(25));
                    ui.end_row();

                    ui.label("Text override:");
                    ui.add(egui::TextEdit::multiline(&mut dlg.text_override).desired_rows(3));
                    ui.end_row();

                    ui.label("Reroll take:");
                    ui.checkbox(&mut dlg.reroll, "Use fresh synthesis seed");
                    ui.end_row();
                });

            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Queue revision").clicked() {
                    submit = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });

    if submit {
        if let Some(req) = state.studio.revise_dialog.take_request() {
            state.studio.mark_revising(&req.chunk_id);
            state.studio_controller.submit_revision(req);
        }
    } else if cancel || !open {
        state.studio.revise_dialog.open = false;
    }
}

/// `eframe::App` shell hosting [`AppState`].
pub struct CalibreApp {
    pub state: AppState,
}

impl CalibreApp {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

impl eframe::App for CalibreApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        render_app_ui(ui, &mut self.state);
        if self.state.studio.run_state == StudioRunState::Running
            || matches!(self.state.library.load_status, LibraryLoadStatus::Loading(_))
        {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
        }
    }
}

/// Launch the native desktop window using `eframe` (wgpu backend).
pub fn run_desktop(library_path: Option<PathBuf>) -> eframe::Result {
    let options = eframe::NativeOptions::default();
    eframe::run_native(
        "Genesis: As I've Written",
        options,
        Box::new(move |_cc| Ok(Box::new(CalibreApp::new(AppState::with_library_loader(library_path))))),
    )
}
