# Oxigram for Android

The same interface and backend as on the desktop, started from an activity.
On a narrow screen the chat list and the chat take turns; a long press opens
the menu that the right mouse button opens on a desktop; Back closes one layer
at a time.

## Building the APK

Without installing anything: run the `Android APK` workflow from the Actions tab
of your fork and download `oxigram-apk` from the finished run.

On your own computer you need about 20 GB of free disk space and:

- [Rust](https://rustup.rs) with the target: `rustup target add aarch64-linux-android`
- a C linker for the host (on Windows, the Visual Studio C++ build tools):
  build scripts and procedural macros are built for the host
- the Android SDK with `platforms;android-34`, build-tools and an NDK
- a JDK (17 or newer): Slint compiles a small Java helper during the build
- `cargo install cargo-apk`

Set the environment (PowerShell; put in your own NDK version and JDK path):

```powershell
$env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"
$env:ANDROID_NDK_ROOT = "$env:ANDROID_HOME\ndk\28.2.13676358"
$env:ANDROID_NDK = $env:ANDROID_NDK_ROOT
$env:JAVA_HOME = "C:\path\to\jdk"
```

Then, from the root of the repository:

```powershell
cargo apk build -p oxigram-android
```

The debug APK, signed with a local debug key, is written to
`target/debug/apk/oxigram.apk`. A release APK needs your own key:

```powershell
$env:CARGO_APK_RELEASE_KEYSTORE = "C:\path\to\release.keystore"
$env:CARGO_APK_RELEASE_KEYSTORE_PASSWORD = "..."
cargo apk build -p oxigram-android --release
```

Never commit the keystore or its password.

## What differs from the desktop

- Drawing goes through Skia: Slint's Android backend has no other renderer.
- Sound goes through `AudioTrack`, not cpal, whose Android backend needs
  Android 8.
- Opening a downloaded file, or saving a picture, copies it to
  Downloads/Oxigram; this needs Android 10.
- Not there yet: attaching files, exporting chats, copying pictures, video
  inside the app, installing updates.
- Notifications come only while Android keeps the process alive: there is no
  background service or push.
- `minSdkVersion` is 24, but the prebuilt Skia is compiled for API 26, so
  Android 7 needs a test on a real device.
