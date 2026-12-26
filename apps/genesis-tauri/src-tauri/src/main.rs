#![deny(warnings)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    genesis_tauri_lib::run();
}
