// Без чёрного окна консоли в Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    kassa_tauri::run()
}
