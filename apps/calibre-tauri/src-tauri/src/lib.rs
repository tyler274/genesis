#![deny(warnings)]
//! Tauri v2 desktop, Android, and iOS shell for `calibre-rs`.
//!
//! Compile with `--features tauri-runtime` inside a Nix GTK3/WebKit2GTK-4.1 shell
//! or Android/iOS SDK environment to build the native Tauri v2 binary. Without that
//! feature, the complete IPC command layer, embedded loopback server, hybrid mobile
//! router, and weight bundle manifest verifier remain directly testable offline with
//! zero system GUI headers.

pub mod commands;
pub mod desktop;
pub mod mobile_ai;

pub use commands::AppController;
pub use desktop::{
    DesktopBootstrap, DesktopMode, DesktopState, DesktopWindowState, EmbeddedServerHandle,
    ImportBookPathsResult, ImportPathError, RevealFolderResult,
};

#[cfg(feature = "tauri-runtime")]
struct RecentLibrariesMenuState(std::sync::Mutex<Vec<String>>);

#[cfg(feature = "tauri-runtime")]
fn recent_library_label(path: &str) -> String {
    let p = std::path::Path::new(path);
    let name = p
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(path);
    let parent = p
        .parent()
        .and_then(|par| par.file_name())
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty());
    match parent {
        Some(par) => format!("{name} ({par})"),
        None => name.to_string(),
    }
}

#[cfg(feature = "tauri-runtime")]
fn build_desktop_menu<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    recent_libraries: &[String],
) -> tauri::Result<tauri::menu::Menu<R>> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};

    let open_library = MenuItem::with_id(app, "file.open_library", "Open Library...", true, Some("CmdOrCtrl+O"))?;

    let recent_menu = Submenu::with_id(
        app,
        "file.open_recent",
        "Open Recent",
        true,
    )?;
    if recent_libraries.is_empty() {
        let empty = MenuItem::with_id(
            app,
            "file.open_recent.empty",
            "No Recent Libraries",
            false,
            None::<&str>,
        )?;
        recent_menu.append(&empty)?;
    } else {
        for (idx, path) in recent_libraries.iter().take(10).enumerate() {
            let item = MenuItem::with_id(
                app,
                format!("file.open_recent.{idx}"),
                recent_library_label(path),
                true,
                None::<&str>,
            )?;
            recent_menu.append(&item)?;
        }
    }

    let import_books = MenuItem::with_id(app, "file.import_books", "Import Books...", true, Some("CmdOrCtrl+I"))?;
    let open_book_window = MenuItem::with_id(
        app,
        "file.open_book_window",
        "Open Book in New Window",
        true,
        Some("CmdOrCtrl+Shift+N"),
    )?;
    let migrate_calibre = MenuItem::with_id(app, "file.migrate_calibre", "Migrate Calibre...", true, None::<&str>)?;
    let full_backup = MenuItem::with_id(app, "file.full_backup", "Full Backup...", true, None::<&str>)?;
    let switch_server = MenuItem::with_id(app, "file.switch_server", "Switch Server...", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "file.quit", "Quit", true, Some("CmdOrCtrl+Q"))?;

    let file_menu = Submenu::with_items(
        app,
        "File",
        true,
        &[
            &open_library,
            &recent_menu,
            &import_books,
            &open_book_window,
            &PredefinedMenuItem::separator(app)?,
            &migrate_calibre,
            &full_backup,
            &switch_server,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;

    let edit_menu = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, Some("Undo"))?,
            &PredefinedMenuItem::redo(app, Some("Redo"))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, Some("Cut"))?,
            &PredefinedMenuItem::copy(app, Some("Copy"))?,
            &PredefinedMenuItem::paste(app, Some("Paste"))?,
            &PredefinedMenuItem::select_all(app, Some("Select All"))?,
        ],
    )?;

    let view_library = MenuItem::with_id(app, "view.library", "Library", true, Some("CmdOrCtrl+1"))?;
    let view_reader = MenuItem::with_id(app, "view.reader", "Reader", true, Some("CmdOrCtrl+2"))?;
    let view_studio = MenuItem::with_id(app, "view.studio", "Studio", true, Some("CmdOrCtrl+3"))?;
    let view_settings = MenuItem::with_id(app, "view.settings", "Settings", true, Some("CmdOrCtrl+,"))?;
    let view_palette = MenuItem::with_id(
        app,
        "view.command_palette",
        "Command Palette",
        true,
        Some("CmdOrCtrl+K"),
    )?;
    let view_fullscreen = MenuItem::with_id(
        app,
        "view.toggle_fullscreen",
        "Toggle Fullscreen",
        true,
        Some("F11"),
    )?;
    let view_zoom_in = MenuItem::with_id(app, "view.zoom_in", "Zoom In", true, Some("CmdOrCtrl+="))?;
    let view_zoom_out = MenuItem::with_id(app, "view.zoom_out", "Zoom Out", true, Some("CmdOrCtrl+-"))?;
    let view_zoom_reset = MenuItem::with_id(app, "view.zoom_reset", "Reset Zoom", true, Some("CmdOrCtrl+0"))?;

    let view_menu = Submenu::with_items(
        app,
        "View",
        true,
        &[
            &view_library,
            &view_reader,
            &view_studio,
            &view_settings,
            &PredefinedMenuItem::separator(app)?,
            &view_palette,
            &view_fullscreen,
            &PredefinedMenuItem::separator(app)?,
            &view_zoom_in,
            &view_zoom_out,
            &view_zoom_reset,
        ],
    )?;

    let help_shortcuts = MenuItem::with_id(
        app,
        "help.keyboard_shortcuts",
        "Keyboard Shortcuts",
        true,
        Some("F1"),
    )?;
    let help_a11y = MenuItem::with_id(
        app,
        "help.accessibility_guide",
        "Accessibility Guide",
        true,
        None::<&str>,
    )?;

    let help_menu = Submenu::with_items(app, "Help", true, &[&help_shortcuts, &help_a11y])?;

    Menu::with_items(app, &[&file_menu, &edit_menu, &view_menu, &help_menu])
}

#[cfg(feature = "tauri-runtime")]
fn persist_window_geometry<R: tauri::Runtime>(window: &tauri::Window<R>) {
    use tauri::Manager as _;

    let maximized = window.is_maximized().unwrap_or(false);
    let (width, height) = window
        .outer_size()
        .map(|s| (s.width, s.height))
        .unwrap_or((desktop::DEFAULT_WINDOW_WIDTH, desktop::DEFAULT_WINDOW_HEIGHT));
    let (x, y) = window
        .outer_position()
        .map(|p| (Some(p.x), Some(p.y)))
        .unwrap_or((None, None));

    let next_state = desktop::DesktopWindowState {
        width,
        height,
        x,
        y,
        maximized,
    };
    let controller = window.state::<AppController>().inner().clone();
    tauri::async_runtime::spawn(async move {
        let _ = controller.save_desktop_window_state(next_state).await;
    });
}

#[cfg(all(desktop, feature = "tauri-runtime"))]
fn focus_main_window<R: tauri::Runtime>(app_handle: &tauri::AppHandle<R>) {
    use tauri::Manager as _;

    if let Some(win) = app_handle.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

#[cfg(all(desktop, feature = "tauri-runtime"))]
fn spawn_dialog_action<R: tauri::Runtime>(
    app_handle: &tauri::AppHandle<R>,
    action: &'static str,
) {
    use tauri::{Emitter as _, Manager as _};

    let handle = app_handle.clone();
    let controller = app_handle.state::<AppController>().inner().clone();
    tauri::async_runtime::spawn(async move {
        let result: Result<(), commands::IpcError> = match action {
            "open_library" => commands::run_pick_library_folder(&handle, &controller)
                .await
                .map(|_| ()),
            "file.import_books" => commands::run_pick_book_files(&handle, &controller)
                .await
                .map(|_| ()),
            "file.full_backup" => commands::run_pick_backup_save_path(&handle, &controller)
                .await
                .map(|_| ()),
            _ => Ok(()),
        };
        if let Err(err) = result {
            eprintln!("calibre-tauri native dialog '{action}' failed: {err}");
            let _ = handle.emit(desktop::MENU_ACTION_EVENT, action);
        }
    });
}

#[cfg(feature = "tauri-runtime")]
pub(crate) fn refresh_desktop_menu<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    recent_libraries: &[String],
) {
    use tauri::Manager as _;

    if let Some(state) = app.try_state::<RecentLibrariesMenuState>()
        && let Ok(mut guard) = state.0.lock()
    {
        *guard = recent_libraries.iter().take(10).cloned().collect();
    }
    match build_desktop_menu(app, recent_libraries) {
        Ok(menu) => {
            if let Err(err) = app.set_menu(menu) {
                eprintln!("calibre-tauri failed to refresh desktop menu: {err}");
            }
        }
        Err(err) => {
            eprintln!("calibre-tauri failed to rebuild desktop menu: {err}");
        }
    }
}

#[cfg(all(desktop, target_os = "linux", feature = "tauri-runtime"))]
const LINUX_APP_ID_CSTR: &std::ffi::CStr = c"moe.dabney.calibrers";
#[cfg(all(desktop, target_os = "linux", feature = "tauri-runtime"))]
const LINUX_APP_NAME_CSTR: &std::ffi::CStr = c"Genesis: As I've Written";
#[cfg(all(desktop, target_os = "linux", feature = "tauri-runtime"))]
const LINUX_ICON_NAME_CSTR: &std::ffi::CStr = c"moe.dabney.calibrers-round";

#[cfg(all(desktop, target_os = "linux", feature = "tauri-runtime"))]
fn set_linux_wayland_app_id() {
    #[link(name = "glib-2.0")]
    unsafe extern "C" {
        fn g_set_prgname(prgname: *const std::ffi::c_char);
        fn g_set_application_name(application_name: *const std::ffi::c_char);
    }
    // SAFETY: static valid NUL-terminated UTF-8 C strings; called before GTK/GLib init.
    unsafe {
        g_set_prgname(LINUX_APP_ID_CSTR.as_ptr());
        g_set_application_name(LINUX_APP_NAME_CSTR.as_ptr());
    }
}

#[cfg(all(desktop, target_os = "linux", feature = "tauri-runtime"))]
fn set_linux_default_window_icon() {
    #[link(name = "gtk-3")]
    unsafe extern "C" {
        fn gtk_window_set_default_icon_name(name: *const std::ffi::c_char);
    }
    // SAFETY: static valid NUL-terminated UTF-8 C string; called inside Tauri setup after GTK init.
    unsafe {
        gtk_window_set_default_icon_name(LINUX_ICON_NAME_CSTR.as_ptr());
    }
}

#[cfg(all(desktop, target_os = "linux", feature = "tauri-runtime"))]
fn is_appindicator_available() -> bool {
    const RTLD_LAZY: std::ffi::c_int = 1;

    #[link(name = "dl")]
    unsafe extern "C" {
        fn dlopen(
            filename: *const std::ffi::c_char,
            flags: std::ffi::c_int,
        ) -> *mut std::ffi::c_void;
        fn dlclose(handle: *mut std::ffi::c_void) -> std::ffi::c_int;
    }

    for soname in [
        c"libayatana-appindicator3.so.1",
        c"libappindicator3.so.1",
    ] {
        // SAFETY: `soname` is a static valid NUL-terminated C string; handle is closed if non-null.
        let handle = unsafe { dlopen(soname.as_ptr(), RTLD_LAZY) };
        if !handle.is_null() {
            unsafe {
                dlclose(handle);
            }
            return true;
        }
    }
    false
}

#[cfg(all(desktop, not(target_os = "linux"), feature = "tauri-runtime"))]
fn is_appindicator_available() -> bool {
    true
}

#[cfg(all(desktop, feature = "tauri-runtime"))]
fn build_system_tray<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> tauri::Result<()> {
    use tauri::Emitter as _;
    use tauri::Manager as _;
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    let show_item = MenuItem::with_id(app, "tray.show", "Show Genesis", true, None::<&str>)?;
    let library_item = MenuItem::with_id(app, "tray.library", "Library", true, None::<&str>)?;
    let studio_item =
        MenuItem::with_id(app, "tray.studio", "Audiobook Studio", true, None::<&str>)?;
    let import_item =
        MenuItem::with_id(app, "tray.import_books", "Import Books…", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "tray.quit", "Quit", true, None::<&str>)?;

    let tray_menu = Menu::with_items(
        app,
        &[
            &show_item,
            &library_item,
            &studio_item,
            &import_item,
            &PredefinedMenuItem::separator(app)?,
            &quit_item,
        ],
    )?;

    let icon = match tauri::image::Image::from_bytes(include_bytes!("../icons/128x128@2x.png"))
    {
        Ok(img) => Some(img),
        Err(err) => {
            eprintln!("calibre-tauri failed to decode 128x128@2x.png for tray icon: {err}");
            app.default_window_icon().cloned()
        }
    };

    let mut builder = TrayIconBuilder::with_id("genesis-main-tray")
        .menu(&tray_menu)
        .tooltip("Genesis: As I've Written")
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                focus_main_window(tray.app_handle());
            }
        })
        .on_menu_event(|app_handle, event| match event.id().as_ref() {
            "tray.show" => focus_main_window(app_handle),
            "tray.library" => {
                focus_main_window(app_handle);
                let _ = app_handle.emit(desktop::MENU_ACTION_EVENT, "library");
            }
            "tray.studio" => {
                focus_main_window(app_handle);
                let _ = app_handle.emit(desktop::MENU_ACTION_EVENT, "studio");
            }
            "tray.import_books" => {
                focus_main_window(app_handle);
                spawn_dialog_action(app_handle, "file.import_books");
            }
            "tray.quit" => {
                let controller = app_handle.state::<AppController>().inner().clone();
                tauri::async_runtime::block_on(controller.shutdown_embedded_server());
                app_handle.exit(0);
            }
            _ => {}
        });

    if let Some(tray_icon) = icon {
        builder = builder.icon(tray_icon);
    }

    builder.build(app)?;
    Ok(())
}

/// Launches the Tauri v2 application shell across desktop, Android, and iOS.
#[cfg_attr(all(mobile, feature = "tauri-runtime"), tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(feature = "tauri-runtime")]
    {
        #[cfg(all(desktop, target_os = "linux"))]
        set_linux_wayland_app_id();

        use tauri::{DragDropEvent, Emitter as _, Manager as _, WindowEvent};

        let controller = AppController::new();
        let builder = tauri::Builder::default();

        #[cfg(desktop)]
        let builder = builder.plugin(tauri_plugin_single_instance::init(
            |app_handle, argv, _cwd| {
                focus_main_window(app_handle);
                let cli_paths = desktop::extract_cli_book_paths(argv.iter().skip(1));
                if !cli_paths.is_empty() {
                    let handle = app_handle.clone();
                    let ctrl = app_handle.state::<AppController>().inner().clone();
                    tauri::async_runtime::spawn(async move {
                        match ctrl.import_cli_book_paths(cli_paths).await {
                            Ok(Some(book_id)) => {
                                let _ = handle.emit(desktop::OPEN_BOOK_EVENT, book_id);
                            }
                            Ok(None) => {}
                            Err(err) => {
                                eprintln!("calibre-tauri single-instance CLI import failed: {err}");
                            }
                        }
                    });
                }
            },
        ));

        builder
            .manage(controller.clone())
            .setup(move |app| {
                let app_handle = app.handle().clone();
                let boot_controller = controller.clone();

                // Bootstrap startup SeaORM library + embedded loopback server (127.0.0.1:0).
                if let Err(err) =
                    tauri::async_runtime::block_on(boot_controller.bootstrap_desktop_runtime())
                {
                    eprintln!("calibre-tauri desktop bootstrap failed: {err}");
                }

                // Import any valid book file(s) passed via OS file association / CLI args.
                let startup_args: Vec<String> = std::env::args().skip(1).collect();
                let cli_paths = desktop::extract_cli_book_paths(&startup_args);
                if !cli_paths.is_empty() {
                    match tauri::async_runtime::block_on(
                        boot_controller.import_cli_book_paths(cli_paths),
                    ) {
                        Ok(Some(book_id)) => {
                            let _ = app_handle.emit(desktop::OPEN_BOOK_EVENT, book_id);
                        }
                        Ok(None) => {}
                        Err(err) => {
                            eprintln!("calibre-tauri startup CLI import failed: {err}");
                        }
                    }
                }

                // Set GTK default icon name so main and `open_book_in_new_window` windows
                // inherit the hicolor theme icon alongside `g_set_prgname`.
                #[cfg(all(desktop, target_os = "linux"))]
                set_linux_default_window_icon();

                // Restore persisted window geometry and set icon on main window.
                if let Some(main_win) = app.get_webview_window("main") {
                    #[cfg(desktop)]
                    match tauri::image::Image::from_bytes(include_bytes!("../icons/128x128@2x.png"))
                    {
                        Ok(img) => {
                            let _ = main_win.set_icon(img);
                        }
                        Err(err) => {
                            eprintln!(
                                "calibre-tauri failed to decode 128x128@2x.png for window icon: {err}"
                            );
                        }
                    }
                    if let Ok(win_state) =
                        tauri::async_runtime::block_on(boot_controller.get_desktop_window_state())
                    {
                        let clamped = win_state.clamped();
                        let _ = main_win.set_size(tauri::Size::Physical(tauri::PhysicalSize {
                            width: clamped.width,
                            height: clamped.height,
                        }));
                        if let (Some(x), Some(y)) = (clamped.x, clamped.y) {
                            let _ = main_win.set_position(tauri::Position::Physical(
                                tauri::PhysicalPosition { x, y },
                            ));
                        }
                        if clamped.maximized {
                            let _ = main_win.maximize();
                        }
                    }
                }

                // Install native OS menu bar and system tray on desktop targets.
                #[cfg(desktop)]
                {
                    let initial_recent = tauri::async_runtime::block_on(
                        boot_controller.get_desktop_bootstrap(),
                    )
                    .map(|b| b.recent_libraries)
                    .unwrap_or_default();
                    app.manage(RecentLibrariesMenuState(std::sync::Mutex::new(
                        initial_recent.iter().take(10).cloned().collect(),
                    )));
                    let menu = build_desktop_menu(&app_handle, &initial_recent)?;
                    app.set_menu(menu)?;
                    app.on_menu_event(|app_handle, event| {
                        let id = event.id().as_ref();
                        if let Some(idx_str) = id.strip_prefix("file.open_recent.")
                            && let Ok(idx) = idx_str.parse::<usize>()
                        {
                            let target_path = app_handle
                                .try_state::<RecentLibrariesMenuState>()
                                .and_then(|s| s.0.lock().ok().and_then(|g| g.get(idx).cloned()));
                            if let Some(path) = target_path {
                                let handle = app_handle.clone();
                                let ctrl = app_handle.state::<AppController>().inner().clone();
                                tauri::async_runtime::spawn(async move {
                                    match ctrl.switch_desktop_library(path, false).await {
                                        Ok(bootstrap) => {
                                            refresh_desktop_menu(
                                                &handle,
                                                &bootstrap.recent_libraries,
                                            );
                                            let _ = handle
                                                .emit(desktop::LIBRARY_SWITCHED_EVENT, &bootstrap);
                                        }
                                        Err(err) => {
                                            eprintln!(
                                                "calibre-tauri open recent library failed: {err}"
                                            );
                                        }
                                    }
                                });
                            }
                            return;
                        }
                        match id {
                            "file.quit" => {
                                let controller = app_handle.state::<AppController>().inner().clone();
                                tauri::async_runtime::block_on(
                                    controller.shutdown_embedded_server(),
                                );
                                app_handle.exit(0);
                                return;
                            }
                            "file.open_library" => {
                                spawn_dialog_action(app_handle, "open_library");
                                return;
                            }
                            "file.import_books" => {
                                spawn_dialog_action(app_handle, "file.import_books");
                                return;
                            }
                            "file.full_backup" => {
                                spawn_dialog_action(app_handle, "file.full_backup");
                                return;
                            }
                            _ => {}
                        }
                        if id == "view.toggle_fullscreen"
                            && let Some(win) = app_handle.get_webview_window("main")
                        {
                            let is_fs = win.is_fullscreen().unwrap_or(false);
                            let _ = win.set_fullscreen(!is_fs);
                        }
                        let emitted = match id {
                            "view.library" => "library",
                            "view.reader" => "reader",
                            "view.studio" => "studio",
                            "view.settings" => "settings",
                            "view.command_palette" => "command_palette",
                            "view.toggle_fullscreen" => "toggle_fullscreen",
                            other => other,
                        };
                        let _ = app_handle.emit(desktop::MENU_ACTION_EVENT, emitted);
                    });

                    if !is_appindicator_available() {
                        eprintln!(
                            "calibre-tauri system tray skipped: libayatana-appindicator3.so.1 / libappindicator3.so.1 not found"
                        );
                    } else {
                        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            build_system_tray(&app_handle)
                        })) {
                            Ok(Ok(())) => {}
                            Ok(Err(err)) => {
                                eprintln!(
                                    "calibre-tauri system tray initialization failed: {err}"
                                );
                            }
                            Err(_) => {
                                eprintln!(
                                    "calibre-tauri system tray initialization panicked; continuing without tray"
                                );
                            }
                        }
                    }
                }

                Ok(())
            })
            .on_window_event(|window, event| match event {
                WindowEvent::Resized(_) | WindowEvent::Moved(_) | WindowEvent::CloseRequested { .. } => {
                    persist_window_geometry(window);
                }
                WindowEvent::DragDrop(DragDropEvent::Enter { .. }) => {
                    let _ = window.emit(desktop::DRAG_STATE_EVENT, "enter");
                }
                WindowEvent::DragDrop(DragDropEvent::Over { .. }) => {
                    let _ = window.emit(desktop::DRAG_STATE_EVENT, "over");
                }
                WindowEvent::DragDrop(DragDropEvent::Leave) => {
                    let _ = window.emit(desktop::DRAG_STATE_EVENT, "leave");
                }
                WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) => {
                    let _ = window.emit(desktop::DRAG_STATE_EVENT, "drop");
                    let dropped: Vec<String> = paths
                        .iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect();
                    if !dropped.is_empty() {
                        let _ = window.emit(desktop::FILES_DROPPED_EVENT, dropped);
                    }
                }
                _ => {}
            })
            .invoke_handler(tauri::generate_handler![
                commands::open_local_library,
                commands::connect_remote_server,
                commands::list_books,
                commands::search_books,
                commands::get_chapters,
                commands::get_chapter_content,
                commands::sync_reading_position,
                commands::get_ai_config,
                commands::set_ai_config,
                commands::start_audiobook_job,
                commands::submit_chunk_revision,
                commands::get_studio_snapshot,
                commands::get_mobile_bundle_status,
                commands::parse_musical_libretto,
                commands::select_chunk_take,
                commands::studio_undo,
                commands::studio_redo,
                commands::list_models,
                commands::list_voices,
                commands::resolve_hybrid_route,
                commands::get_vram_policy,
                commands::set_vram_policy,
                commands::research_book_metadata,
                commands::apply_book_research,
                commands::generate_book_cover,
                commands::apply_book_cover,
                commands::get_a11y_preferences,
                commands::set_a11y_preferences,
                commands::get_glossary_entries,
                commands::create_cloned_voice,
                commands::add_voice_sample,
                commands::preview_cloned_voice,
                commands::delete_cloned_voice,
                commands::list_media_servers,
                commands::save_media_server,
                commands::sync_media_server,
                commands::list_world_languages,
                commands::translate_book_passage,
                commands::set_ui_language,
                commands::get_tag_browser_tree,
                commands::export_library_catalog,
                commands::check_library_health,
                commands::discover_python_calibre_libraries,
                commands::create_full_db_backup,
                commands::restore_full_db_backup,
                commands::move_book_to_trash,
                commands::list_trash,
                commands::restore_book_from_trash,
                commands::bulk_edit_books,
                commands::convert_book_format,
                commands::polish_book_epub,
                commands::get_desktop_bootstrap,
                commands::reveal_book_folder,
                commands::import_book_paths,
                commands::switch_desktop_library,
                commands::get_desktop_window_state,
                commands::save_desktop_window_state,
                commands::pick_library_folder,
                commands::pick_book_files,
                commands::pick_backup_save_path,
                commands::set_desktop_window_title,
                commands::save_bytes_with_dialog,
                commands::open_book_in_new_window,
            ])
            .run(tauri::generate_context!())
            .expect("error while running calibre-tauri application");
    }

    #[cfg(not(feature = "tauri-runtime"))]
    {
        let _ = AppController::new();
    }
}
