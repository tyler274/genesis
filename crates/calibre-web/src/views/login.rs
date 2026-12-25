//! Login & first-run Admin Register gate with optional self-hosted Server URL (for Tauri mobile/desktop).

use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::use_navigate;
use wasm_bindgen::JsCast;

use crate::api::ApiClient;
use crate::components::{A11yQuickBar, BrandMark, ErrorBanner, KeyboardShortcutsDialog, LiveAnnouncer, ThemeToggle};
use crate::state::{AppState, ToastKind};

#[component]
pub fn LoginView() -> impl IntoView {
    let state = expect_context::<AppState>();
    let announcer = expect_context::<LiveAnnouncer>();
    let navigate = use_navigate();

    let mode_register = RwSignal::new(false);
    let username = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let server_input = RwSignal::new(state.server_url.get_untracked());
    let show_server_field = RwSignal::new(!state.server_url.get_untracked().is_empty());
    let error_msg = RwSignal::new(None::<String>);
    let health_msg = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);

    let on_check_server = move |_| {
        let client = ApiClient::new(server_input.get_untracked(), None);
        health_msg.set(Some("Checking server…".to_string()));
        error_msg.set(None);
        spawn_local(async move {
            match client.health().await {
                Ok(h) => {
                    let msg = format!("Connected · status: {}", h.status);
                    announcer.announce_polite(&msg);
                    health_msg.set(Some(msg));
                }
                Err(e) => {
                    health_msg.set(None);
                    let msg = format!("Server unreachable: {e}");
                    announcer.announce_assertive(&msg);
                    error_msg.set(Some(msg));
                }
            }
        });
    };

    let on_submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let u = username.get_untracked().trim().to_string();
        let p = password.get_untracked();
        if u.is_empty() || p.is_empty() {
            let msg = "Username and password are required.";
            announcer.announce_assertive(msg);
            error_msg.set(Some(msg.to_string()));
            return;
        }
        state.set_server_url(&server_input.get_untracked());
        let client = state.client();
        let is_register = mode_register.get_untracked();
        let nav = navigate.clone();
        busy.set(true);
        error_msg.set(None);

        spawn_local(async move {
            let res = if is_register {
                client.register(&u, &p).await
            } else {
                client.login(&u, &p).await
            };
            busy.set(false);
            match res {
                Ok(auth) => {
                    state.set_session(auth.token, auth.user.clone());
                    let msg = if is_register {
                        format!("Admin account created · Welcome, {}", auth.user.username)
                    } else {
                        format!("Welcome back, {}", auth.user.username)
                    };
                    state.push_toast(msg, ToastKind::Ok);
                    nav("/library", Default::default());
                }
                Err(err) => {
                    announcer.announce_assertive(&err);
                    error_msg.set(Some(err));
                }
            }
        });
    };

    view! {
        <div class="skip-links">
            <a class="skip-link" href="#main-content">"Skip to sign-in form"</a>
            <a class="skip-link" href="#a11y-controls">"Accessibility options"</a>
        </div>
        <main id="main-content" class="auth-page" tabindex="-1">
            <div class="genesis-auth-shell">
                <aside class="genesis-login-art" aria-label="Genesis illustrated grimoire showcase">
                    <img
                        src="/brand/genesis-login-tome.png"
                        alt="Illuminated major-arcana chronicle tome bound in antique gold filigree with rose-pink starlight petals"
                    />
                    <div class="genesis-login-caption">
                        <h2>"As I've Written"</h2>
                        <p>"Your private sanctuary for e-books, Whispersync audiobooks, local AI narration, and living chronicles."</p>
                    </div>
                </aside>
                <div class="auth-card">
                <div class="row-between">
                    <div class="row" style="gap:10px;">
                        <BrandMark />
                        <div>
                            <h1 style="margin:0;font-weight:700;font-size:1.22rem;letter-spacing:0.01em;font-family:var(--font-serif);">"Genesis: As I've Written"</h1>
                            <div class="subtle">"Self-Hosted Library & Audiobook Studio"</div>
                        </div>
                    </div>
                    <div class="row" style="gap:6px;">
                        <A11yQuickBar />
                        <ThemeToggle />
                    </div>
                </div>

                <p class="simple-hint">
                    "Sign in to browse your private e-books and audiobooks. First time running the server? Choose First-Run Admin."
                </p>

                <div
                    class="auth-tabs"
                    role="tablist"
                    aria-label="Authentication mode"
                    on:keydown=move |ev: web_sys::KeyboardEvent| {
                        let key = ev.key();
                        if matches!(key.as_str(), "ArrowLeft" | "ArrowRight" | "Home" | "End") {
                            ev.prevent_default();
                            let next = match key.as_str() {
                                "Home" => false,
                                "End" => true,
                                _ => !mode_register.get_untracked(),
                            };
                            mode_register.set(next);
                            error_msg.set(None);
                            let focus_id = if next { "auth-tab-register" } else { "auth-tab-signin" };
                            if let Some(el) = web_sys::window()
                                .and_then(|w| w.document())
                                .and_then(|d| d.get_element_by_id(focus_id))
                            {
                                let _ = js_sys::Reflect::get(el.as_ref(), &wasm_bindgen::JsValue::from_str("focus"))
                                    .and_then(|f| f.dyn_into::<js_sys::Function>())
                                    .and_then(|f| f.call0(el.as_ref()));
                            }
                        }
                    }
                >
                    <button
                        id="auth-tab-signin"
                        type="button"
                        role="tab"
                        aria-controls="auth-tabpanel"
                        aria-selected=move || (!mode_register.get()).to_string()
                        tabindex=move || if !mode_register.get() { "0" } else { "-1" }
                        class=move || if !mode_register.get() { "auth-tab active" } else { "auth-tab" }
                        on:click=move |_| { mode_register.set(false); error_msg.set(None); }
                    >
                        "Sign In"
                    </button>
                    <button
                        id="auth-tab-register"
                        type="button"
                        role="tab"
                        aria-controls="auth-tabpanel"
                        aria-selected=move || mode_register.get().to_string()
                        tabindex=move || if mode_register.get() { "0" } else { "-1" }
                        class=move || if mode_register.get() { "auth-tab active" } else { "auth-tab" }
                        on:click=move |_| { mode_register.set(true); error_msg.set(None); }
                    >
                        "First-Run Admin"
                    </button>
                </div>

                <div
                    id="auth-tabpanel"
                    role="tabpanel"
                    aria-labelledby=move || if mode_register.get() { "auth-tab-register" } else { "auth-tab-signin" }
                    class="stack"
                    style="gap:12px;"
                >
                <ErrorBanner message=error_msg.into() />

                <Show when=move || health_msg.get().is_some()>
                    <div class="banner banner-ok" role="status">
                        <span>{move || health_msg.get().unwrap_or_default()}</span>
                    </div>
                </Show>

                <form class="auth-form" on:submit=on_submit>
                    <div class="field">
                        <label for="login-username">"Username"</label>
                        <input
                            id="login-username"
                            class="input"
                            type="text"
                            autocomplete="username"
                            placeholder="admin"
                            prop:value=username
                            on:input=move |ev| username.set(event_target_value(&ev))
                        />
                    </div>

                    <div class="field">
                        <label for="login-password">"Password"</label>
                        <input
                            id="login-password"
                            class="input"
                            type="password"
                            autocomplete=move || if mode_register.get() { "new-password" } else { "current-password" }
                            placeholder="••••••••"
                            prop:value=password
                            on:input=move |ev| password.set(event_target_value(&ev))
                        />
                    </div>

                    <div class="row-between">
                        <button
                            type="button"
                            class="btn btn-ghost btn-sm"
                            aria-expanded=move || show_server_field.get().to_string()
                            aria-controls="login-server-url-panel"
                            on:click=move |_| show_server_field.update(|v| *v = !*v)
                        >
                            {move || if show_server_field.get() { "▾ Hide Server URL" } else { "▸ Custom Server URL (Mobile / Tauri)" }}
                        </button>
                    </div>

                    <Show when=move || show_server_field.get()>
                        <div id="login-server-url-panel" class="field">
                            <label for="login-server-url">"Self-Hosted Server URL"</label>
                            <div class="row" style="flex-wrap:nowrap;">
                                <input
                                    id="login-server-url"
                                    class="input mono"
                                    type="url"
                                    placeholder="Leave blank for same-origin or https://books.example.com"
                                    prop:value=server_input
                                    on:input=move |ev| server_input.set(event_target_value(&ev))
                                />
                                <button type="button" class="btn btn-sm" on:click=on_check_server>
                                    "Test"
                                </button>
                            </div>
                            <span class="subtle">
                                "Leave empty when served directly from calibre-server. Set a host URL for Android, iOS, or desktop Tauri apps."
                            </span>
                        </div>
                    </Show>

                    <button type="submit" class="btn btn-primary btn-block" disabled=busy>
                        {move || {
                            if busy.get() {
                                "Authenticating…"
                            } else if mode_register.get() {
                                "Create Admin Account"
                            } else {
                                "Sign In"
                            }
                        }}
                    </button>
                </form>

                <p class="subtle" style="margin:0;text-align:center;">
                    {move || if mode_register.get() {
                        "Bootstraps the first administrator when the server has zero users."
                    } else {
                        "Uses HTTP-only session cookies on web and Bearer JWT on mobile/desktop."
                    }}
                </p>
                </div>
                </div>
            </div>
            <KeyboardShortcutsDialog />
        </main>
    }
}
