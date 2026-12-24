//! The desktop program; everything is in the library (lib.rs).

// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // On Android the app starts from an activity (see android/).
    #[cfg(not(target_os = "android"))]
    oxigram_ui::run_desktop();
}
