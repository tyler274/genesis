#![deny(warnings)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    calibre_tauri_lib::run();
}
