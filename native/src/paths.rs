//! The per-user folders outside the profile: the system's on a desktop, the
//! application's own (handed over by the activity) on Android.

use std::path::PathBuf;

#[cfg(target_os = "android")]
static HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// `internal_data_path()` of the activity; once at start-up.
#[cfg(target_os = "android")]
pub fn set_home(dir: PathBuf) {
    let _ = HOME.set(dir);
}

/// The Downloads folder.
pub fn downloads() -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    return HOME.get().map(|dir| dir.join("downloads"));
    #[cfg(not(target_os = "android"))]
    return dirs::download_dir();
}

/// Application data that stays on this device.
pub fn local_data() -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    return HOME.get().cloned();
    #[cfg(not(target_os = "android"))]
    return dirs::data_local_dir();
}
