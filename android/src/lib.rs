//! The Android entry point. The window and everything behind it are the
//! desktop's (`native/`); this crate only starts them inside an activity.

#![cfg(target_os = "android")]

/// Called by android-activity on a thread of its own, once per activity.
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    // The database, the session, the settings and the media cache all live
    // here: the application's private folder.
    let home = app.internal_data_path().expect("the activity has a data folder");
    oxigram_ui::run_android(app, home);
}
