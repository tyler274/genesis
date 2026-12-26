//! Steam Deck & controller navigation adapter for Library, Reader, and Studio views.

use serde::{Deserialize, Serialize};

use crate::env::{STEAM_DECK_HEIGHT, STEAM_DECK_WIDTH, SteamEnvironment};

/// Top-level UI views reachable via gamepad shoulder buttons (`L1` / `R1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiView {
    #[default]
    Library,
    Reader,
    Studio,
}

impl UiView {
    pub const fn next(self) -> Self {
        match self {
            UiView::Library => UiView::Reader,
            UiView::Reader => UiView::Studio,
            UiView::Studio => UiView::Library,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            UiView::Library => UiView::Studio,
            UiView::Reader => UiView::Library,
            UiView::Studio => UiView::Reader,
        }
    }
}

/// Controller button input mapped across Steam Input / Steam Deck / XInput layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GamepadButton {
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
    #[serde(alias = "a")]
    South,
    #[serde(alias = "b")]
    East,
    #[serde(alias = "x")]
    West,
    #[serde(alias = "y")]
    North,
    L1,
    R1,
    Start,
    Select,
}

impl GamepadButton {
    pub const A: Self = Self::South;
    pub const B: Self = Self::East;
    pub const X: Self = Self::West;
    pub const Y: Self = Self::North;

    pub const ALL: &'static [GamepadButton] = &[
        GamepadButton::DpadUp,
        GamepadButton::DpadDown,
        GamepadButton::DpadLeft,
        GamepadButton::DpadRight,
        GamepadButton::South,
        GamepadButton::East,
        GamepadButton::West,
        GamepadButton::North,
        GamepadButton::L1,
        GamepadButton::R1,
        GamepadButton::Start,
        GamepadButton::Select,
    ];
}

/// Incoming gamepad event wrapper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GamepadInput {
    pub button: GamepadButton,
    #[serde(default = "default_pressed")]
    pub pressed: bool,
}

fn default_pressed() -> bool {
    true
}

impl GamepadInput {
    pub const fn press(button: GamepadButton) -> Self {
        Self {
            button,
            pressed: true,
        }
    }

    pub const fn release(button: GamepadButton) -> Self {
        Self {
            button,
            pressed: false,
        }
    }
}

/// Semantic navigation or playback action emitted by [`SteamDeckUiAdapter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavAction {
    None,
    MoveFocusUp,
    MoveFocusDown,
    MoveFocusLeft,
    MoveFocusRight,
    Confirm,
    Back,
    CloseModal,
    PlayPause,
    SeekBackward,
    SeekForward,
    PrevChapter,
    NextChapter,
    ToggleEdition,
    OpenSearch,
    OpenActionMenu,
    ToggleLibrettoMode,
    CycleViewPrev,
    CycleViewNext,
    ToggleMenu,
    ToggleStatusOverlay,
    PrevCue,
    NextCue,
    AuditionCue,
    EditCueText,
}

/// Stateful adapter translating controller buttons into Library/Reader/Studio actions
/// and tracking Steam Deck Big Picture virtual keyboard demand at 1280×800.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamDeckUiAdapter {
    pub active_view: UiView,
    pub is_steam_deck: bool,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub modal_open: bool,
    pub focused_text_input: Option<String>,
}

impl Default for SteamDeckUiAdapter {
    fn default() -> Self {
        Self::new(false)
    }
}

impl SteamDeckUiAdapter {
    pub fn new(is_steam_deck: bool) -> Self {
        Self {
            active_view: UiView::Library,
            is_steam_deck,
            viewport_width: STEAM_DECK_WIDTH,
            viewport_height: STEAM_DECK_HEIGHT,
            modal_open: false,
            focused_text_input: None,
        }
    }

    /// Creates an adapter initialized from a detected [`SteamEnvironment`].
    pub fn from_env(env: &SteamEnvironment) -> Self {
        Self::new(env.is_steam_deck)
    }

    /// Sets the active viewport dimensions.
    pub fn with_viewport(mut self, width: u32, height: u32) -> Self {
        self.viewport_width = width;
        self.viewport_height = height;
        self
    }

    /// Updates which text input currently holds focus (if any).
    pub fn set_text_input_focus(&mut self, field: Option<impl Into<String>>) {
        self.focused_text_input = field.map(Into::into).filter(|s| !s.trim().is_empty());
    }

    /// Returns `true` when the Steam Deck virtual keyboard should be raised in Big Picture mode.
    pub fn needs_virtual_keyboard(&self) -> bool {
        self.is_steam_deck && self.focused_text_input.is_some()
    }

    /// Returns `true` when operating within the Steam Deck 1280×800 compact layout envelope.
    pub fn is_compact_deck_viewport(&self) -> bool {
        self.viewport_width <= STEAM_DECK_WIDTH && self.viewport_height <= STEAM_DECK_HEIGHT
    }

    /// Purely maps a [`GamepadButton`] to its semantic [`NavAction`] in the current state.
    pub fn map_button(&self, button: GamepadButton) -> NavAction {
        if self.modal_open && button == GamepadButton::East {
            return NavAction::CloseModal;
        }
        match button {
            GamepadButton::L1 => return NavAction::CycleViewPrev,
            GamepadButton::R1 => return NavAction::CycleViewNext,
            GamepadButton::Start => return NavAction::ToggleMenu,
            GamepadButton::Select => return NavAction::ToggleStatusOverlay,
            GamepadButton::East => return NavAction::Back,
            _ => {}
        }

        match self.active_view {
            UiView::Library => match button {
                GamepadButton::DpadUp => NavAction::MoveFocusUp,
                GamepadButton::DpadDown => NavAction::MoveFocusDown,
                GamepadButton::DpadLeft => NavAction::MoveFocusLeft,
                GamepadButton::DpadRight => NavAction::MoveFocusRight,
                GamepadButton::South => NavAction::Confirm,
                GamepadButton::West => NavAction::OpenActionMenu,
                GamepadButton::North => NavAction::OpenSearch,
                _ => NavAction::None,
            },
            UiView::Reader => match button {
                GamepadButton::DpadUp => NavAction::PrevChapter,
                GamepadButton::DpadDown => NavAction::NextChapter,
                GamepadButton::DpadLeft => NavAction::SeekBackward,
                GamepadButton::DpadRight => NavAction::SeekForward,
                GamepadButton::South => NavAction::PlayPause,
                GamepadButton::West => NavAction::ToggleEdition,
                GamepadButton::North => NavAction::OpenSearch,
                _ => NavAction::None,
            },
            UiView::Studio => match button {
                GamepadButton::DpadUp => NavAction::PrevCue,
                GamepadButton::DpadDown => NavAction::NextCue,
                GamepadButton::DpadLeft => NavAction::SeekBackward,
                GamepadButton::DpadRight => NavAction::SeekForward,
                GamepadButton::South => NavAction::AuditionCue,
                GamepadButton::West => NavAction::EditCueText,
                GamepadButton::North => NavAction::ToggleLibrettoMode,
                _ => NavAction::None,
            },
        }
    }

    /// Processes a [`GamepadInput`] event, updating adapter state and returning the [`NavAction`].
    pub fn handle_input(&mut self, input: GamepadInput) -> NavAction {
        if !input.pressed {
            return NavAction::None;
        }
        let action = self.map_button(input.button);
        match action {
            NavAction::CycleViewPrev => {
                self.active_view = self.active_view.prev();
                self.focused_text_input = None;
            }
            NavAction::CycleViewNext => {
                self.active_view = self.active_view.next();
                self.focused_text_input = None;
            }
            NavAction::CloseModal => {
                self.modal_open = false;
                self.focused_text_input = None;
            }
            NavAction::Back => {
                self.focused_text_input = None;
            }
            NavAction::OpenSearch => {
                self.focused_text_input = Some("search".to_string());
            }
            NavAction::EditCueText => {
                self.focused_text_input = Some("cue_text_override".to_string());
            }
            _ => {}
        }
        action
    }
}
