//! Accessibility preferences, live ARIA announcements, Web Speech API self-voicing,
//! interactive `<HelpTip />` glossary tooltips, `<A11yQuickBar />`, and `<KeyboardShortcutsDialog />`.
//!
//! `A11yPreferences` and its clamping/serialization helpers compile on both host and `wasm32`.
//! DOM, Web Speech API (`js_sys::Reflect`), and Leptos components compile on `wasm32`.

use serde::{Deserialize, Serialize};

/// `localStorage` key storing serialized [`A11yPreferences`].
pub const KEY_A11Y_PREFS: &str = "calibre_web_a11y_v1";

/// Allowed discrete UI scale percentages.
pub const UI_SCALE_STEPS: &[u16] = &[100, 115, 130, 150];

/// Minimum allowed Web Speech API playback rate.
pub const SPEECH_RATE_MIN: f32 = 0.7;

/// Maximum allowed Web Speech API playback rate.
pub const SPEECH_RATE_MAX: f32 = 2.5;

/// User-controlled accessibility preferences persisted in `localStorage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct A11yPreferences {
    /// Shows plain-language inline hints and simplifies technical jargon across views.
    pub simple_mode: bool,
    /// Activates WCAG AAA (>= 7:1) high-contrast color tokens.
    pub high_contrast: bool,
    /// Disables non-essential transitions and animations.
    pub reduced_motion: bool,
    /// Enforces >= 48x48px touch/click targets on buttons and controls.
    pub large_targets: bool,
    /// Switches typography to dyslexia-friendly font stack with generous letter/word spacing.
    pub dyslexia_font: bool,
    /// Global UI zoom percentage: `100`, `115`, `130`, or `150`.
    pub ui_scale_pct: u16,
    /// Enables blind-first self-voicing announcements via browser `speechSynthesis`.
    pub blind_first_voice: bool,
    /// Speech rate for read-aloud and voice announcements (`0.7..=2.5`).
    pub speech_rate: f32,
}

impl Default for A11yPreferences {
    fn default() -> Self {
        Self {
            simple_mode: false,
            high_contrast: false,
            reduced_motion: false,
            large_targets: false,
            dyslexia_font: false,
            ui_scale_pct: 100,
            blind_first_voice: false,
            speech_rate: 1.0,
        }
    }
}

impl A11yPreferences {
    /// Snaps `ui_scale_pct` to the nearest allowed step (`100`, `115`, `130`, `150`)
    /// and clamps `speech_rate` to `0.7..=2.5` (falling back to `1.0` on NaN/infinity).
    pub fn clamp(mut self) -> Self {
        self.ui_scale_pct = snap_ui_scale(self.ui_scale_pct);
        self.speech_rate = if self.speech_rate.is_finite() {
            (self.speech_rate.clamp(SPEECH_RATE_MIN, SPEECH_RATE_MAX) * 100.0).round() / 100.0
        } else {
            1.0
        };
        self
    }

    /// Returns a human-readable summary of the active UI scale.
    pub fn scale_label(&self) -> String {
        format!("{}%", snap_ui_scale(self.ui_scale_pct))
    }
}

/// Snaps any percentage to the closest value in [`UI_SCALE_STEPS`].
pub fn snap_ui_scale(raw: u16) -> u16 {
    UI_SCALE_STEPS
        .iter()
        .copied()
        .min_by_key(|step| (*step as i32 - raw as i32).unsigned_abs())
        .unwrap_or(100)
}

#[cfg(target_arch = "wasm32")]
mod wasm_impl {
    use std::cell::{Cell, RefCell};
    use std::sync::atomic::{AtomicU64, Ordering};

    use js_sys::{Array, Function, Reflect};
    use leptos::prelude::*;
    use leptos::task::spawn_local;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::JsValue;
    use wasm_bindgen::closure::Closure;
    use web_sys::KeyboardEvent;

    use super::{
        A11yPreferences, KEY_A11Y_PREFS, SPEECH_RATE_MAX, SPEECH_RATE_MIN, UI_SCALE_STEPS,
    };
    use crate::components::glossary::lookup_glossary;
    use crate::state::{AppState, ToastKind, load_storage, save_storage};

    static NEXT_TOOLTIP_ID: AtomicU64 = AtomicU64::new(1);

    const SPEECH_UNAVAILABLE_TOAST: &str = "Read-aloud speech is unavailable in this browser (no system speech engine found). Screen-reader announcements remain active.";

    thread_local! {
        static SPEECH_UNAVAILABLE_NOTIFIED: Cell<bool> = const { Cell::new(false) };
        static SPEECH_WARN_SLOT: RefCell<Option<RwSignal<Option<String>>>> = const { RefCell::new(None) };
    }

    fn notify_speech_unavailable_once() {
        if SPEECH_UNAVAILABLE_NOTIFIED.with(|flag| {
            if flag.get() {
                true
            } else {
                flag.set(true);
                false
            }
        }) {
            return;
        }
        let queued = SPEECH_WARN_SLOT.with(|slot| {
            if let Some(sig) = *slot.borrow() {
                sig.set(Some(SPEECH_UNAVAILABLE_TOAST.to_string()));
                true
            } else {
                false
            }
        });
        if !queued
            && let Some(state) = use_context::<AppState>()
        {
            state.push_toast(SPEECH_UNAVAILABLE_TOAST, ToastKind::Info);
        }
    }

    fn focus_dom_element(el: &web_sys::Element) {
        if let Ok(focus_val) = Reflect::get(el.as_ref(), &JsValue::from_str("focus"))
            && let Ok(focus_fn) = focus_val.dyn_into::<Function>()
        {
            let _ = focus_fn.call0(el.as_ref());
        }
    }

    fn is_element_connected(el: &web_sys::Element) -> bool {
        Reflect::get(el.as_ref(), &JsValue::from_str("isConnected"))
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    fn is_element_visible(win: &web_sys::Window, el: &web_sys::Element) -> bool {
        if el.has_attribute("hidden")
            || el.get_attribute("aria-hidden").as_deref() == Some("true")
        {
            return false;
        }
        if let Ok(get_style_val) = Reflect::get(win.as_ref(), &JsValue::from_str("getComputedStyle"))
            && let Ok(get_style_fn) = get_style_val.dyn_into::<Function>()
            && let Ok(style) = get_style_fn.call1(win.as_ref(), el.as_ref())
        {
            let disp = Reflect::get(&style, &JsValue::from_str("display"))
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_default();
            let vis = Reflect::get(&style, &JsValue::from_str("visibility"))
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_default();
            if disp == "none" || vis == "hidden" {
                return false;
            }
        }
        true
    }

    const FOCUSABLE_SELECTOR: &str = concat!(
        "a[href],",
        "button:not([disabled]),",
        "input:not([disabled]):not([type='hidden']),",
        "select:not([disabled]),",
        "textarea:not([disabled]),",
        "audio[controls],",
        "summary,",
        "[tabindex]:not([tabindex='-1'])"
    );

    fn collect_focusable_elements(
        win: &web_sys::Window,
        container: &web_sys::Element,
    ) -> Vec<web_sys::Element> {
        let mut out = Vec::new();
        let Ok(qsa_val) = Reflect::get(container.as_ref(), &JsValue::from_str("querySelectorAll"))
        else {
            return out;
        };
        let Ok(qsa_fn) = qsa_val.dyn_into::<Function>() else {
            return out;
        };
        let Ok(node_list) = qsa_fn.call1(container.as_ref(), &JsValue::from_str(FOCUSABLE_SELECTOR))
        else {
            return out;
        };
        let len = Reflect::get(&node_list, &JsValue::from_str("length"))
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0) as u32;
        for i in 0..len {
            if let Ok(item) = Reflect::get_u32(&node_list, i)
                && let Ok(el) = item.dyn_into::<web_sys::Element>()
                && is_element_visible(win, &el)
            {
                out.push(el);
            }
        }
        out
    }

    fn element_contains(container: &web_sys::Element, target: &web_sys::Element) -> bool {
        if container.is_same_node(Some(target)) {
            return true;
        }
        if let Ok(contains_val) = Reflect::get(container.as_ref(), &JsValue::from_str("contains"))
            && let Ok(contains_fn) = contains_val.dyn_into::<Function>()
            && let Ok(res) = contains_fn.call1(container.as_ref(), target.as_ref())
        {
            return res.as_bool().unwrap_or(false);
        }
        false
    }

    fn active_dom_element(doc: &web_sys::Document) -> Option<web_sys::Element> {
        Reflect::get(doc.as_ref(), &JsValue::from_str("activeElement"))
            .ok()
            .and_then(|v| v.dyn_into::<web_sys::Element>().ok())
    }

    /// Traps keyboard focus inside the element with `container_id` while `active` is `true`.
    ///
    /// - Captures `document.activeElement` right before entering the trap
    /// - Moves focus to the first focusable descendant inside the container after mount
    /// - Wraps `Tab` / `Shift+Tab` inside the container
    /// - Restores focus to the triggering element on close or unmount
    pub fn use_focus_trap(active: Signal<bool>, container_id: &'static str) {
        let prev_focused: StoredValue<Option<web_sys::Element>, LocalStorage> =
            StoredValue::new_local(None);
        let was_active: StoredValue<bool, LocalStorage> = StoredValue::new_local(false);

        let restore_focus = move || {
            let prev = prev_focused
                .try_update_value(|slot| slot.take())
                .flatten();
            if let Some(el) = prev
                && is_element_connected(&el)
            {
                focus_dom_element(&el);
            }
        };

        Effect::new(move |_| {
            let is_open = active.get();
            let prev_open = was_active.try_get_value().unwrap_or(false);
            if is_open && !prev_open {
                was_active.set_value(true);
                if let Some(win) = web_sys::window()
                    && let Some(doc) = win.document()
                {
                    let captured = active_dom_element(&doc).filter(|el| {
                        let tag = el.tag_name().to_ascii_lowercase();
                        tag != "body" && tag != "html"
                    });
                    prev_focused.set_value(captured);

                    spawn_local(async move {
                        gloo_timers::future::TimeoutFuture::new(0).await;
                        if !active.try_get_untracked().unwrap_or(false) {
                            return;
                        }
                        if let Some(w) = web_sys::window()
                            && let Some(d) = w.document()
                            && let Some(container) = d.get_element_by_id(container_id)
                        {
                            // Keep focus if already placed inside container (e.g. autofocus input).
                            if let Some(curr) = active_dom_element(&d)
                                && element_contains(&container, &curr)
                            {
                                return;
                            }
                            let focusables = collect_focusable_elements(&w, &container);
                            if let Some(first) = focusables.first() {
                                focus_dom_element(first);
                            } else {
                                let _ = container.set_attribute("tabindex", "-1");
                                focus_dom_element(&container);
                            }
                        }
                    });
                }
            } else if !is_open && prev_open {
                was_active.set_value(false);
                restore_focus();
            }
        });

        let tab_listener = window_event_listener(leptos::ev::keydown, move |ev: KeyboardEvent| {
            if !active.try_get_untracked().unwrap_or(false) || ev.key() != "Tab" {
                return;
            }
            let Some(win) = web_sys::window() else {
                return;
            };
            let Some(doc) = win.document() else {
                return;
            };
            let Some(container) = doc.get_element_by_id(container_id) else {
                return;
            };
            let focusables = collect_focusable_elements(&win, &container);
            if focusables.is_empty() {
                ev.prevent_default();
                let _ = container.set_attribute("tabindex", "-1");
                focus_dom_element(&container);
                return;
            }
            let first = &focusables[0];
            let last = &focusables[focusables.len() - 1];
            let curr = active_dom_element(&doc);
            let inside = curr
                .as_ref()
                .is_some_and(|el| element_contains(&container, el));

            if ev.shift_key() {
                if !inside || curr.as_ref().is_some_and(|el| el.is_same_node(Some(first))) {
                    ev.prevent_default();
                    focus_dom_element(last);
                }
            } else if !inside || curr.as_ref().is_some_and(|el| el.is_same_node(Some(last))) {
                ev.prevent_default();
                focus_dom_element(first);
            }
        });

        on_cleanup(move || {
            tab_listener.remove();
            if was_active.try_get_value().unwrap_or(false) {
                was_active.try_set_value(false);
                restore_focus();
            }
        });
    }

    /// Loads persisted accessibility preferences from `localStorage` with clamping.
    pub fn load_a11y_prefs() -> A11yPreferences {
        load_storage(KEY_A11Y_PREFS)
            .and_then(|raw| serde_json::from_str::<A11yPreferences>(&raw).ok())
            .map(A11yPreferences::clamp)
            .unwrap_or_default()
    }

    /// Persists clamped accessibility preferences to `localStorage`.
    pub fn save_a11y_prefs(prefs: &A11yPreferences) {
        let clean = prefs.clone().clamp();
        if let Ok(json) = serde_json::to_string(&clean) {
            save_storage(KEY_A11Y_PREFS, &json);
        }
    }

    /// Synchronizes accessibility `data-*` attributes on `document.documentElement`.
    pub fn apply_a11y_dom(prefs: &A11yPreferences) {
        let clean = prefs.clone().clamp();
        let Some(root) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.document_element())
        else {
            return;
        };
        let _ = root.set_attribute(
            "data-contrast",
            if clean.high_contrast { "high" } else { "normal" },
        );
        let _ = root.set_attribute(
            "data-reduced-motion",
            if clean.reduced_motion { "true" } else { "false" },
        );
        let _ = root.set_attribute(
            "data-large-targets",
            if clean.large_targets { "true" } else { "false" },
        );
        let _ = root.set_attribute(
            "data-dyslexia-font",
            if clean.dyslexia_font { "true" } else { "false" },
        );
        let _ = root.set_attribute(
            "data-simple-mode",
            if clean.simple_mode { "true" } else { "false" },
        );
        let _ = root.set_attribute("data-ui-scale", &clean.ui_scale_pct.to_string());
    }

    fn speech_synthesis() -> Option<js_sys::Object> {
        let win = web_sys::window()?;
        let synth = Reflect::get(win.as_ref(), &JsValue::from_str("speechSynthesis")).ok()?;
        if synth.is_undefined() || synth.is_null() {
            return None;
        }
        synth.dyn_into::<js_sys::Object>().ok()
    }

    /// Speaks text using `window.speechSynthesis` via `js_sys::Reflect`.
    /// Gracefully no-ops and returns `false` when unavailable.
    pub fn speak_text(text: &str, rate: f32) -> bool {
        speak_internal(text, rate, None)
    }

    /// Speaks text and runs `on_end` once the utterance finishes naturally.
    /// Gracefully no-ops and returns `false` when unavailable.
    pub fn speak_text_with_onend<F>(text: &str, rate: f32, on_end: F) -> bool
    where
        F: FnOnce() + 'static,
    {
        speak_internal(text, rate, Some(Box::new(on_end)))
    }

    fn speak_internal(text: &str, rate: f32, on_end: Option<Box<dyn FnOnce() + 'static>>) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        let Some(synth) = speech_synthesis() else {
            notify_speech_unavailable_once();
            return false;
        };
        let Ok(ctor_val) =
            Reflect::get(&js_sys::global(), &JsValue::from_str("SpeechSynthesisUtterance"))
        else {
            notify_speech_unavailable_once();
            return false;
        };
        let Ok(ctor) = ctor_val.dyn_into::<Function>() else {
            notify_speech_unavailable_once();
            return false;
        };

        // Cancel stale speech before queuing the new utterance.
        if let Ok(cancel_val) = Reflect::get(&synth, &JsValue::from_str("cancel"))
            && let Ok(cancel_fn) = cancel_val.dyn_into::<Function>()
        {
            let _ = cancel_fn.call0(&synth);
        }

        let args = Array::of1(&JsValue::from_str(trimmed));
        let Ok(utterance) = Reflect::construct(&ctor, &args) else {
            notify_speech_unavailable_once();
            return false;
        };
        let clamped_rate = if rate.is_finite() {
            rate.clamp(SPEECH_RATE_MIN, SPEECH_RATE_MAX) as f64
        } else {
            1.0
        };
        let _ = Reflect::set(
            &utterance,
            &JsValue::from_str("rate"),
            &JsValue::from_f64(clamped_rate),
        );
        if let Some(cb) = on_end {
            let js_cb = Closure::once_into_js(cb);
            let _ = Reflect::set(&utterance, &JsValue::from_str("onend"), &js_cb);
        }
        if let Ok(speak_val) = Reflect::get(&synth, &JsValue::from_str("speak"))
            && let Ok(speak_fn) = speak_val.dyn_into::<Function>()
        {
            let ok = speak_fn.call1(&synth, &utterance).is_ok();
            if !ok {
                notify_speech_unavailable_once();
            }
            return ok;
        }
        notify_speech_unavailable_once();
        false
    }

    /// Pauses ongoing Web Speech API synthesis if supported.
    pub fn pause_speaking() {
        let Some(synth) = speech_synthesis() else {
            return;
        };
        if let Ok(val) = Reflect::get(&synth, &JsValue::from_str("pause"))
            && let Ok(func) = val.dyn_into::<Function>()
        {
            let _ = func.call0(&synth);
        }
    }

    /// Resumes paused Web Speech API synthesis if supported.
    pub fn resume_speaking() {
        let Some(synth) = speech_synthesis() else {
            return;
        };
        if let Ok(val) = Reflect::get(&synth, &JsValue::from_str("resume"))
            && let Ok(func) = val.dyn_into::<Function>()
        {
            let _ = func.call0(&synth);
        }
    }

    /// Stops and clears queued Web Speech API utterances if supported.
    pub fn stop_speaking() {
        let Some(synth) = speech_synthesis() else {
            return;
        };
        if let Ok(val) = Reflect::get(&synth, &JsValue::from_str("cancel"))
            && let Ok(func) = val.dyn_into::<Function>()
        {
            let _ = func.call0(&synth);
        }
    }

    /// Global screen-reader & optional self-voicing live announcer backed by two `.sr-only` regions.
    #[derive(Clone, Copy)]
    pub struct LiveAnnouncer {
        pub polite_msg: RwSignal<String>,
        pub assertive_msg: RwSignal<String>,
        speech_warning_msg: RwSignal<Option<String>>,
        prefs: RwSignal<A11yPreferences>,
    }

    impl LiveAnnouncer {
        /// Creates a new announcer coupled to the reactive [`A11yPreferences`] signal.
        pub fn new(prefs: RwSignal<A11yPreferences>) -> Self {
            let speech_warning_msg = RwSignal::new(None::<String>);
            SPEECH_WARN_SLOT.with(|slot| {
                *slot.borrow_mut() = Some(speech_warning_msg);
            });
            Self {
                polite_msg: RwSignal::new(String::new()),
                assertive_msg: RwSignal::new(String::new()),
                speech_warning_msg,
                prefs,
            }
        }

        fn push(target: RwSignal<String>, msg: &str) {
            let trimmed = msg.trim();
            if trimmed.is_empty() {
                return;
            }
            // Clear then set so repeated identical announcements still fire ARIA live events.
            if target.get_untracked() == trimmed {
                target.set(format!("{trimmed}\u{00a0}"));
            } else {
                target.set(trimmed.to_string());
            }
        }

        /// Announces a non-interrupting status update (`aria-live="polite"`).
        pub fn announce_polite(&self, message: &str) {
            Self::push(self.polite_msg, message);
            let p = self.prefs.get_untracked();
            if p.blind_first_voice {
                speak_text(message, p.speech_rate);
            }
        }

        /// Announces an urgent alert (`aria-live="assertive"`).
        pub fn announce_assertive(&self, message: &str) {
            Self::push(self.assertive_msg, message);
            let p = self.prefs.get_untracked();
            if p.blind_first_voice {
                speak_text(message, p.speech_rate);
            }
        }

        /// Always announces both to the polite live region and via Web Speech API (for user-triggered readouts like "Where am I?").
        pub fn speak_and_announce(&self, message: &str) {
            Self::push(self.polite_msg, message);
            let p = self.prefs.get_untracked();
            speak_text(message, p.speech_rate);
        }
    }

    /// Two hidden global ARIA live regions mounted once at app root.
    #[component]
    pub fn LiveRegions() -> impl IntoView {
        let announcer = expect_context::<LiveAnnouncer>();
        let state = use_context::<AppState>();
        SPEECH_WARN_SLOT.with(|slot| {
            *slot.borrow_mut() = Some(announcer.speech_warning_msg);
        });
        Effect::new(move |_| {
            if let Some(msg) = announcer.speech_warning_msg.get() {
                if let Some(st) = state {
                    st.push_toast(msg, ToastKind::Info);
                }
                announcer.speech_warning_msg.set(None);
            }
        });
        view! {
            <div class="sr-only" role="status" aria-live="polite" aria-atomic="true">
                {move || announcer.polite_msg.get()}
            </div>
            <div class="sr-only" role="alert" aria-live="assertive" aria-atomic="true">
                {move || announcer.assertive_msg.get()}
            </div>
        }
    }

    /// Accessible interactive glossary tooltip explaining technical acronyms & features in plain English.
    #[component]
    pub fn HelpTip(
        #[prop(into)] term: String,
        #[prop(optional, into)] detail: Option<String>,
    ) -> impl IntoView {
        let entry = lookup_glossary(&term);
        let tip_id = format!("help-tip-{}", NEXT_TOOLTIP_ID.fetch_add(1, Ordering::Relaxed));
        let tip_id_attr = tip_id.clone();
        let display_term = entry
            .map(|e| e.term.to_string())
            .unwrap_or_else(|| term.clone());
        let aria_label = format!("Explain {display_term}");
        let open = RwSignal::new(false);
        let pinned = RwSignal::new(false);
        let detail_opt = StoredValue::new(detail);

        view! {
            <span
                class="help-tip-wrap"
                on:mouseenter=move |_| open.set(true)
                on:mouseleave=move |_| {
                    if !pinned.get_untracked() {
                        open.set(false);
                    }
                }
                on:focusin=move |_| open.set(true)
                on:focusout=move |_| {
                    if !pinned.get_untracked() {
                        open.set(false);
                    }
                }
            >
                <button
                    type="button"
                    class="help-tip-btn"
                    aria-label=aria_label
                    aria-expanded=move || open.get().to_string()
                    aria-describedby=move || open.get().then(|| tip_id_attr.clone())
                    on:click=move |ev| {
                        ev.stop_propagation();
                        let next = !pinned.get_untracked();
                        pinned.set(next);
                        open.set(next);
                    }
                    on:keydown=move |ev: KeyboardEvent| {
                        if ev.key() == "Escape" && open.get_untracked() {
                            ev.prevent_default();
                            ev.stop_propagation();
                            pinned.set(false);
                            open.set(false);
                        }
                    }
                >
                    <span aria-hidden="true">"?"</span>
                </button>
                <Show when=move || open.get()>
                    <span
                        id=tip_id.clone()
                        role="tooltip"
                        class="help-tip-bubble"
                        on:click=move |ev| ev.stop_propagation()
                    >
                        <strong class="help-tip-title">
                            {display_term.clone()}
                            {entry.map(|e| format!(" — {}", e.expansion)).unwrap_or_default()}
                        </strong>
                        <span class="help-tip-body">
                            {entry
                                .map(|e| e.plain_explanation.to_string())
                                .or_else(|| detail_opt.get_value())
                                .unwrap_or_else(|| "Additional information is not yet available for this term.".to_string())}
                        </span>
                        {entry.map(|e| view! {
                            <span class="help-tip-tip">
                                {format!("Tip: {}", e.beginner_tip)}
                            </span>
                        })}
                        <span class="help-tip-dismiss">"Press Esc or click ? to close"</span>
                    </span>
                </Show>
            </span>
        }
    }

    /// Global 1-click accessibility quick-control button and popover drawer (`id="a11y-controls"`).
    #[component]
    pub fn A11yQuickBar() -> impl IntoView {
        let state = expect_context::<AppState>();
        let prefs = expect_context::<RwSignal<A11yPreferences>>();
        let announcer = expect_context::<LiveAnnouncer>();
        let open = RwSignal::new(false);

        let update_and_announce = move |msg: &str, f: &dyn Fn(&mut A11yPreferences)| {
            prefs.update(|p| {
                f(p);
                *p = p.clone().clamp();
                save_a11y_prefs(p);
                apply_a11y_dom(p);
            });
            announcer.announce_polite(msg);
        };

        let esc_listener = window_event_listener(leptos::ev::keydown, move |ev: KeyboardEvent| {
            if ev.key() == "Escape" && open.get_untracked() {
                ev.prevent_default();
                open.set(false);
            }
        });
        on_cleanup(move || esc_listener.remove());
        use_focus_trap(Signal::derive(move || open.get()), "a11y-drawer-panel");

        view! {
            <div class="a11y-toolbar" id="a11y-controls">
                <button
                    type="button"
                    class=move || if open.get() { "btn btn-sm btn-primary a11y-trigger" } else { "btn btn-sm a11y-trigger" }
                    aria-expanded=move || open.get().to_string()
                    aria-controls="a11y-drawer-panel"
                    aria-label="Open accessibility and display controls"
                    on:click=move |_| open.update(|v| *v = !*v)
                >
                    <span aria-hidden="true">"♿"</span>
                    <span>"A11y"</span>
                </button>

                <Show when=move || open.get()>
                    <section
                        id="a11y-drawer-panel"
                        class="a11y-drawer"
                        role="dialog"
                        aria-modal="true"
                        aria-label="Accessibility and readability controls"
                    >
                        <div class="a11y-drawer-header">
                            <div>
                                <h2 class="a11y-drawer-title">"Accessibility Controls"</h2>
                                <p class="subtle" style="margin:0;">"Saved automatically on this device"</p>
                            </div>
                            <button
                                type="button"
                                class="btn btn-ghost btn-sm"
                                aria-label="Close accessibility controls"
                                on:click=move |_| open.set(false)
                            >"×"</button>
                        </div>

                        <div class="a11y-toggle-list">
                            <button
                                type="button"
                                class=move || if prefs.get().simple_mode { "a11y-toggle active" } else { "a11y-toggle" }
                                aria-pressed=move || prefs.get().simple_mode.to_string()
                                on:click=move |_| {
                                    let next = !prefs.get_untracked().simple_mode;
                                    update_and_announce(
                                        if next { "Simple plain-language mode enabled" } else { "Simple mode disabled" },
                                        &|p| p.simple_mode = next,
                                    );
                                }
                            >
                                <span class="a11y-toggle-label">
                                    <strong>"Simple / Plain-Language Mode"</strong>
                                    <span class="subtle">"Shows beginner-friendly hints & plain explanations"</span>
                                </span>
                                <span class="a11y-pill">{move || if prefs.get().simple_mode { "ON" } else { "OFF" }}</span>
                            </button>

                            <button
                                type="button"
                                class=move || if prefs.get().high_contrast { "a11y-toggle active" } else { "a11y-toggle" }
                                aria-pressed=move || prefs.get().high_contrast.to_string()
                                on:click=move |_| {
                                    let next = !prefs.get_untracked().high_contrast;
                                    update_and_announce(
                                        if next { "High contrast AAA palette enabled" } else { "Standard contrast restored" },
                                        &|p| p.high_contrast = next,
                                    );
                                }
                            >
                                <span class="a11y-toggle-label">
                                    <strong>"High Contrast (AAA)"</strong>
                                    <span class="subtle">"7:1+ crisp borders, text & focus outlines"</span>
                                </span>
                                <span class="a11y-pill">{move || if prefs.get().high_contrast { "ON" } else { "OFF" }}</span>
                            </button>

                            <button
                                type="button"
                                class=move || if prefs.get().blind_first_voice { "a11y-toggle active" } else { "a11y-toggle" }
                                aria-pressed=move || prefs.get().blind_first_voice.to_string()
                                on:click=move |_| {
                                    let next = !prefs.get_untracked().blind_first_voice;
                                    if !next {
                                        stop_speaking();
                                    }
                                    update_and_announce(
                                        if next { "Blind-first read-aloud announcements enabled" } else { "Voice announcements turned off" },
                                        &|p| p.blind_first_voice = next,
                                    );
                                }
                            >
                                <span class="a11y-toggle-label">
                                    <strong>"Blind-First Read-Aloud"</strong>
                                    <span class="subtle">"Speaks navigation & status changes aloud"</span>
                                </span>
                                <span class="a11y-pill">{move || if prefs.get().blind_first_voice { "ON" } else { "OFF" }}</span>
                            </button>

                            <button
                                type="button"
                                class=move || if prefs.get().large_targets { "a11y-toggle active" } else { "a11y-toggle" }
                                aria-pressed=move || prefs.get().large_targets.to_string()
                                on:click=move |_| {
                                    let next = !prefs.get_untracked().large_targets;
                                    update_and_announce(
                                        if next { "Large 48px buttons enabled" } else { "Standard button size restored" },
                                        &|p| p.large_targets = next,
                                    );
                                }
                            >
                                <span class="a11y-toggle-label">
                                    <strong>"Large Buttons (48px)"</strong>
                                    <span class="subtle">"Bigger tap & click targets for easier control"</span>
                                </span>
                                <span class="a11y-pill">{move || if prefs.get().large_targets { "ON" } else { "OFF" }}</span>
                            </button>

                            <button
                                type="button"
                                class=move || if prefs.get().dyslexia_font { "a11y-toggle active" } else { "a11y-toggle" }
                                aria-pressed=move || prefs.get().dyslexia_font.to_string()
                                on:click=move |_| {
                                    let next = !prefs.get_untracked().dyslexia_font;
                                    update_and_announce(
                                        if next { "Dyslexia-friendly font enabled" } else { "Standard font restored" },
                                        &|p| p.dyslexia_font = next,
                                    );
                                }
                            >
                                <span class="a11y-toggle-label">
                                    <strong>"Dyslexia-Friendly Font"</strong>
                                    <span class="subtle">"Clearer letter shapes & wider spacing"</span>
                                </span>
                                <span class="a11y-pill">{move || if prefs.get().dyslexia_font { "ON" } else { "OFF" }}</span>
                            </button>

                            <button
                                type="button"
                                class=move || if prefs.get().reduced_motion { "a11y-toggle active" } else { "a11y-toggle" }
                                aria-pressed=move || prefs.get().reduced_motion.to_string()
                                on:click=move |_| {
                                    let next = !prefs.get_untracked().reduced_motion;
                                    update_and_announce(
                                        if next { "Reduced motion enabled" } else { "Animations restored" },
                                        &|p| p.reduced_motion = next,
                                    );
                                }
                            >
                                <span class="a11y-toggle-label">
                                    <strong>"Reduce Motion"</strong>
                                    <span class="subtle">"Stops sliding, fading & pulsing animations"</span>
                                </span>
                                <span class="a11y-pill">{move || if prefs.get().reduced_motion { "ON" } else { "OFF" }}</span>
                            </button>
                        </div>

                        <div class="a11y-control-row">
                            <span class="a11y-row-label" id="a11y-scale-label">"Text Size"</span>
                            <div class="chip-row" role="group" aria-labelledby="a11y-scale-label">
                                {UI_SCALE_STEPS.iter().copied().map(|step| {
                                    view! {
                                        <button
                                            type="button"
                                            class=move || if prefs.get().ui_scale_pct == step { "chip active" } else { "chip" }
                                            aria-pressed=move || (prefs.get().ui_scale_pct == step).to_string()
                                            on:click=move |_| {
                                                let msg = format!("Text size set to {step}%");
                                                update_and_announce(&msg, &|p| p.ui_scale_pct = step);
                                            }
                                        >
                                            {format!("{step}%")}
                                        </button>
                                    }
                                }).collect_view()}
                            </div>
                        </div>

                        <div class="a11y-control-row">
                            <label for="a11y-speech-rate" class="a11y-row-label">
                                {move || format!("Speech Speed ({:.1}×)", prefs.get().speech_rate)}
                            </label>
                            <input
                                id="a11y-speech-rate"
                                type="range"
                                min="0.7"
                                max="2.5"
                                step="0.1"
                                prop:value=move || format!("{:.1}", prefs.get().speech_rate)
                                on:input=move |ev| {
                                    if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                                        prefs.update(|p| {
                                            p.speech_rate = v;
                                            *p = p.clone().clamp();
                                            save_a11y_prefs(p);
                                        });
                                    }
                                }
                            />
                        </div>

                        <div class="a11y-control-row">
                            <span class="a11y-row-label">{move || state.tr("a11y.language")}</span>
                            <LanguagePicker compact=true />
                        </div>

                        <div class="a11y-drawer-footer">
                            <button
                                type="button"
                                class="btn btn-sm"
                                on:click=move |_| {
                                    open.set(false);
                                    state.shortcuts_open.set(true);
                                }
                            >
                                "⌨ Keyboard Shortcuts (?)"
                            </button>
                            <button
                                type="button"
                                class="btn btn-sm btn-ghost"
                                on:click=move |_| {
                                    stop_speaking();
                                    let def = A11yPreferences::default();
                                    prefs.set(def.clone());
                                    save_a11y_prefs(&def);
                                    apply_a11y_dom(&def);
                                    announcer.announce_polite("Accessibility preferences reset to defaults");
                                }
                            >
                                "Reset"
                            </button>
                        </div>
                    </section>
                </Show>
            </div>
        }
    }

    /// Modal cheat sheet listing all global, reader, studio, and library keyboard shortcuts.
    #[component]
    pub fn KeyboardShortcutsDialog() -> impl IntoView {
        let state = expect_context::<AppState>();
        let esc_listener = window_event_listener(leptos::ev::keydown, move |ev: KeyboardEvent| {
            if ev.key() == "Escape" && state.shortcuts_open.get_untracked() {
                ev.prevent_default();
                state.shortcuts_open.set(false);
            }
        });
        on_cleanup(move || esc_listener.remove());
        use_focus_trap(
            Signal::derive(move || state.shortcuts_open.get()),
            "shortcuts-dialog-panel",
        );

        view! {
            <Show when=move || state.shortcuts_open.get()>
                <div
                    class="modal-backdrop"
                    on:click=move |_| state.shortcuts_open.set(false)
                >
                    <section
                        id="shortcuts-dialog-panel"
                        class="modal-card shortcuts-modal"
                        role="dialog"
                        aria-modal="true"
                        aria-labelledby="shortcuts-dialog-title"
                        on:click=|ev| ev.stop_propagation()
                    >
                        <div class="panel-header" style="margin-bottom:12px;">
                            <div>
                                <h2 id="shortcuts-dialog-title" class="panel-title" style="font-size:1.15rem;">
                                    "Keyboard Shortcuts"
                                </h2>
                                <p class="subtle" style="margin:0;">
                                    "Press ? or Alt+H anytime to open · Esc to close"
                                </p>
                            </div>
                            <button
                                type="button"
                                class="btn btn-ghost btn-sm"
                                aria-label="Close keyboard shortcuts dialog"
                                on:click=move |_| state.shortcuts_open.set(false)
                            >"×"</button>
                        </div>

                        <div class="shortcuts-grid">
                            <div class="shortcut-group">
                                <h3>"Global & Accessibility"</h3>
                                <div class="shortcut-row"><kbd class="kbd">"?"</kbd><span>"Toggle this cheat sheet"</span></div>
                                <div class="shortcut-row"><kbd class="kbd">"Alt+H"</kbd><span>"Open shortcuts guide"</span></div>
                                <div class="shortcut-row"><kbd class="kbd">"Esc"</kbd><span>"Close dialog, tooltip or drawer"</span></div>
                                <div class="shortcut-row"><kbd class="kbd">"Tab"</kbd><span>"Move to next control"</span></div>
                            </div>

                            <div class="shortcut-group">
                                <h3>"Whispersync & Read-Aloud"</h3>
                                <div class="shortcut-row"><kbd class="kbd">"Alt+V"</kbd><span>"Read chapter aloud (play/pause)"</span></div>
                                <div class="shortcut-row"><kbd class="kbd">"Alt+W"</kbd><span>"Announce where I am & ETA"</span></div>
                                <div class="shortcut-row"><kbd class="kbd">"Space"</kbd><span>"Play / pause audiobook"</span></div>
                                <div class="shortcut-row"><kbd class="kbd">"← / →"</kbd><span>"Seek −15s / +30s (or flip page)"</span></div>
                                <div class="shortcut-row"><kbd class="kbd">"j / k"</kbd><span>"Next / previous passage"</span></div>
                                <div class="shortcut-row"><kbd class="kbd">"f / s"</kbd><span>"Faithful / Study edition"</span></div>
                            </div>

                            <div class="shortcut-group">
                                <h3>"Library"</h3>
                                <div class="shortcut-row"><kbd class="kbd">"/"</kbd><span>"Focus search box"</span></div>
                                <div class="shortcut-row"><kbd class="kbd">"j / k"</kbd><span>"Next / previous book"</span></div>
                                <div class="shortcut-row"><kbd class="kbd">"Enter"</kbd><span>"Open focused book"</span></div>
                            </div>

                            <div class="shortcut-group">
                                <h3>"Voicebox Studio"</h3>
                                <div class="shortcut-row"><kbd class="kbd">"u"</kbd><span>"Undo studio edit"</span></div>
                                <div class="shortcut-row"><kbd class="kbd">"r"</kbd><span>"Redo studio edit"</span></div>
                                <div class="shortcut-row"><kbd class="kbd">"p"</kbd><span>"Audition first chunk"</span></div>
                            </div>
                        </div>
                    </section>
                </div>
            </Show>
        }
    }

    /// Searchable 150-language picker showing RTL, Semitic, Tonal, and Furigana/Ruby badges.
    #[component]
    pub fn LanguagePicker(#[prop(optional)] compact: bool) -> impl IntoView {
        let state = expect_context::<AppState>();
        let announcer = expect_context::<LiveAnnouncer>();
        let filter = RwSignal::new(String::new());
        let coverage = calibre_i18n::global_population_coverage_pct();
        let total_langs = calibre_i18n::WORLD_LANGUAGES.len();

        let filtered = Memo::new(move |_| {
            let q = filter.get();
            let list = calibre_i18n::filter_languages(&q, false, false, false, false);
            if compact {
                list.into_iter().take(40).collect::<Vec<_>>()
            } else {
                list
            }
        });

        let active_spec = Memo::new(move |_| {
            let code = state.ui_lang.get();
            calibre_i18n::lookup_language(&code)
        });

        view! {
            <div class=if compact { "lang-picker compact" } else { "lang-picker" }>
                <div class="row-between" style="gap:6px;flex-wrap:wrap;">
                    <span class="subtle" style="font-size:0.78rem;">
                        {format!("{total_langs} languages · {coverage:.2}% world coverage")}
                    </span>
                    {move || active_spec.get().map(|s| view! {
                        <span class="badge badge-accent">
                            {format!("{} ({})", s.native_name, s.code)}
                        </span>
                    })}
                </div>
                <input
                    class="input input-sm"
                    type="search"
                    aria-label="Search languages"
                    placeholder="Filter 150 languages (e.g. Hebrew, 日本語, العربية, Yoruba, vi)…"
                    prop:value=filter
                    on:input=move |ev| filter.set(event_target_value(&ev))
                />
                <div class=if compact { "lang-list compact" } else { "lang-list" } role="listbox" aria-label="World languages">
                    <For
                        each=move || filtered.get()
                        key=|spec| spec.code
                        children=move |spec| {
                            let code = spec.code;
                            let is_active = move || state.ui_lang.get() == code;
                            let is_rtl = spec.direction == calibre_i18n::TextDirection::Rtl;
                            let is_semitic = spec.is_semitic;
                            let is_tonal = spec.is_tonal;
                            let has_ruby = spec.supports_ruby_annotations;
                            let english_name = spec.english_name;
                            let native_name = spec.native_name;
                            view! {
                                <button
                                    type="button"
                                    role="option"
                                    class=move || if is_active() { "lang-item active" } else { "lang-item" }
                                    aria-selected=move || is_active().to_string()
                                    on:click=move |_| {
                                        state.set_ui_lang(code);
                                        announcer.announce_polite(&format!("Language set to {english_name}"));
                                    }
                                >
                                    <span class="lang-names">
                                        <strong>{native_name}</strong>
                                        <span class="subtle">{format!("{english_name} · {code}")}</span>
                                    </span>
                                    <span class="lang-badges">
                                        {is_rtl.then(|| view! { <span class="lang-badge rtl">"RTL"</span> })}
                                        {is_semitic.then(|| view! { <span class="lang-badge semitic">"Semitic"</span> })}
                                        {is_tonal.then(|| view! { <span class="lang-badge tonal">"Tonal"</span> })}
                                        {has_ruby.then(|| view! { <span class="lang-badge ruby">"Ruby"</span> })}
                                    </span>
                                </button>
                            }
                        }
                    />
                </div>
            </div>
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub use wasm_impl::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a11y_preferences_default_and_clamp_bounds() {
        let def = A11yPreferences::default();
        assert!(!def.simple_mode);
        assert!(!def.high_contrast);
        assert!(!def.reduced_motion);
        assert!(!def.large_targets);
        assert!(!def.dyslexia_font);
        assert_eq!(def.ui_scale_pct, 100);
        assert!(!def.blind_first_voice);
        assert!((def.speech_rate - 1.0).abs() < 0.001);

        let too_low = A11yPreferences {
            ui_scale_pct: 50,
            speech_rate: 0.1,
            ..Default::default()
        }
        .clamp();
        assert_eq!(too_low.ui_scale_pct, 100);
        assert!((too_low.speech_rate - SPEECH_RATE_MIN).abs() < 0.001);

        let mid = A11yPreferences {
            ui_scale_pct: 121,
            speech_rate: 1.374,
            ..Default::default()
        }
        .clamp();
        assert_eq!(mid.ui_scale_pct, 115);
        assert!((mid.speech_rate - 1.37).abs() < 0.001);

        let too_high = A11yPreferences {
            ui_scale_pct: 240,
            speech_rate: 9.0,
            ..Default::default()
        }
        .clamp();
        assert_eq!(too_high.ui_scale_pct, 150);
        assert!((too_high.speech_rate - SPEECH_RATE_MAX).abs() < 0.001);

        let nan_rate = A11yPreferences {
            speech_rate: f32::NAN,
            ..Default::default()
        }
        .clamp();
        assert!((nan_rate.speech_rate - 1.0).abs() < 0.001);
        assert_eq!(nan_rate.scale_label(), "100%");
    }

    #[test]
    fn a11y_preferences_json_roundtrip_and_missing_fields() {
        let prefs = A11yPreferences {
            simple_mode: true,
            high_contrast: true,
            reduced_motion: true,
            large_targets: true,
            dyslexia_font: true,
            ui_scale_pct: 130,
            blind_first_voice: true,
            speech_rate: 1.4,
        };
        let json = serde_json::to_string(&prefs).expect("serialize a11y prefs");
        let back: A11yPreferences = serde_json::from_str(&json).expect("deserialize a11y prefs");
        assert_eq!(back, prefs);

        // Older partial JSON snapshots fall back cleanly to defaults.
        let partial: A11yPreferences =
            serde_json::from_str(r#"{"high_contrast":true,"ui_scale_pct":150}"#)
                .expect("deserialize partial a11y prefs");
        assert!(partial.high_contrast);
        assert_eq!(partial.ui_scale_pct, 150);
        assert!(!partial.simple_mode);
        assert!((partial.speech_rate - 1.0).abs() < 0.001);
    }
}
