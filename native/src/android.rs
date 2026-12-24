//! What replaces the desktop's system parts on Android: the browser, opening
//! and saving files, notifications and audio output. All of it is plain
//! framework API called through JNI, so the APK needs no Java code of its own.
//!
//! Classes newer than the minimum Android version are looked up only after a
//! check of `AndroidApp::sdk_version()`.

use std::collections::BTreeMap;
use std::io::Read;
use std::os::fd::FromRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use jni::errors::Result as JniResult;
use jni::objects::{JObject, JString, JValue};
use jni::{JNIEnv, JavaVM};
use oxigram_core::tr;
use slint::android::AndroidApp;

/// The activity on screen; replaced when Android creates a new one.
static ACTIVITY: Mutex<Option<AndroidApp>> = Mutex::new(None);
/// Downloaded files already copied to the shared Downloads, with their URIs.
static EXPORTED: Mutex<BTreeMap<PathBuf, String>> = Mutex::new(BTreeMap::new());

const NOTIFICATION_CHANNEL: &str = "messages";

pub fn attach(app: AndroidApp) {
    if let Ok(mut slot) = ACTIVITY.lock() {
        *slot = Some(app);
    }
}

pub fn detach() {
    if let Ok(mut slot) = ACTIVITY.lock() {
        *slot = None;
    }
}

/// Runs `f` with this thread's JNI environment and the activity. `None` when
/// there is no activity or Java threw (the exception is cleared).
fn with_env<R>(f: impl FnOnce(&mut JNIEnv, &JObject) -> JniResult<R>) -> Option<R> {
    let app = ACTIVITY.lock().ok()?.clone()?;
    // SAFETY: the pointer is the process's only JavaVM, valid for its lifetime.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    // SAFETY: a global reference owned by `app`, which outlives this call;
    // JObject does not delete the reference when dropped.
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
    let result = env.with_local_frame(32, |env| f(env, &activity));
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    result.ok()
}

fn parse_uri<'a>(env: &mut JNIEnv<'a>, text: &str) -> JniResult<JObject<'a>> {
    let text = env.new_string(text)?;
    env.call_static_method(
        "android/net/Uri",
        "parse",
        "(Ljava/lang/String;)Landroid/net/Uri;",
        &[JValue::Object(&text)],
    )?
    .l()
}

/// ACTION_VIEW: the user's application for this address or file.
fn view(env: &mut JNIEnv, activity: &JObject, uri: &str, mime: Option<&str>) -> JniResult<()> {
    const FLAG_GRANT_READ_URI_PERMISSION: i32 = 0x0000_0001;
    const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;
    let uri = parse_uri(env, uri)?;
    let action = env.new_string("android.intent.action.VIEW")?;
    let intent = env.new_object(
        "android/content/Intent",
        "(Ljava/lang/String;Landroid/net/Uri;)V",
        &[JValue::Object(&action), JValue::Object(&uri)],
    )?;
    if let Some(mime) = mime {
        let mime = env.new_string(mime)?;
        env.call_method(
            &intent,
            "setDataAndType",
            "(Landroid/net/Uri;Ljava/lang/String;)Landroid/content/Intent;",
            &[JValue::Object(&uri), JValue::Object(&mime)],
        )?;
    }
    env.call_method(
        &intent,
        "addFlags",
        "(I)Landroid/content/Intent;",
        &[JValue::Int(FLAG_GRANT_READ_URI_PERMISSION | FLAG_ACTIVITY_NEW_TASK)],
    )?;
    env.call_method(activity, "startActivity", "(Landroid/content/Intent;)V", &[JValue::Object(&intent)])?;
    Ok(())
}

/// Opens a web or mail address. False when nothing on the phone handles it.
pub fn open_url(url: &str) -> bool {
    with_env(|env, activity| view(env, activity, url, None)).is_some()
}

// ---- Files -----------------------------------------------------------------

/// The MIME type Android knows for a file name's extension.
fn mime_of(env: &mut JNIEnv, name: &str) -> JniResult<String> {
    let unknown = || "application/octet-stream".to_owned();
    let Some(ext) = Path::new(name).extension().and_then(|e| e.to_str()) else {
        return Ok(unknown());
    };
    let ext = env.new_string(ext.to_ascii_lowercase())?;
    let map = env
        .call_static_method(
            "android/webkit/MimeTypeMap",
            "getSingleton",
            "()Landroid/webkit/MimeTypeMap;",
            &[],
        )?
        .l()?;
    let mime = env
        .call_method(
            &map,
            "getMimeTypeFromExtension",
            "(Ljava/lang/String;)Ljava/lang/String;",
            &[JValue::Object(&ext)],
        )?
        .l()?;
    if mime.is_null() {
        return Ok(unknown());
    }
    let mime = JString::from(mime);
    let text: String = env.get_string(&mime)?.into();
    Ok(text)
}

/// Copies `source` to the phone's Downloads/Oxigram and returns its content
/// URI. Needs Android 10: before it there is no such collection, and writing
/// to shared storage takes a permission the app does not ask for.
pub fn save_to_downloads(name: &str, source: &mut dyn Read) -> Option<String> {
    if AndroidApp::sdk_version() < 29 {
        return None;
    }
    with_env(|env, activity| {
        let resolver = env
            .call_method(activity, "getContentResolver", "()Landroid/content/ContentResolver;", &[])?
            .l()?;
        let mime = mime_of(env, name)?;
        let values = env.new_object("android/content/ContentValues", "()V", &[])?;
        for (key, value) in [
            ("_display_name", name),
            ("mime_type", mime.as_str()),
            ("relative_path", "Download/Oxigram"),
        ] {
            let key = env.new_string(key)?;
            let value = env.new_string(value)?;
            env.call_method(
                &values,
                "put",
                "(Ljava/lang/String;Ljava/lang/String;)V",
                &[JValue::Object(&key), JValue::Object(&value)],
            )?;
        }
        let collection = env
            .get_static_field(
                "android/provider/MediaStore$Downloads",
                "EXTERNAL_CONTENT_URI",
                "Landroid/net/Uri;",
            )?
            .l()?;
        let uri = env
            .call_method(
                &resolver,
                "insert",
                "(Landroid/net/Uri;Landroid/content/ContentValues;)Landroid/net/Uri;",
                &[JValue::Object(&collection), JValue::Object(&values)],
            )?
            .l()?;
        if uri.is_null() {
            return Ok(None);
        }
        let mode = env.new_string("w")?;
        let descriptor = env
            .call_method(
                &resolver,
                "openFileDescriptor",
                "(Landroid/net/Uri;Ljava/lang/String;)Landroid/os/ParcelFileDescriptor;",
                &[JValue::Object(&uri), JValue::Object(&mode)],
            )?
            .l()?;
        if descriptor.is_null() {
            return Ok(None);
        }
        let fd = env.call_method(&descriptor, "detachFd", "()I", &[])?.i()?;
        // SAFETY: detachFd hands over the descriptor; File closes it.
        let mut target = unsafe { std::fs::File::from_raw_fd(fd) };
        if std::io::copy(source, &mut target).is_err() {
            drop(target);
            // Half a file is worse than none.
            let none = JObject::null();
            env.call_method(
                &resolver,
                "delete",
                "(Landroid/net/Uri;Ljava/lang/String;[Ljava/lang/String;)I",
                &[JValue::Object(&uri), JValue::Object(&none), JValue::Object(&none)],
            )?;
            return Ok(None);
        }
        let text = env.call_method(&uri, "toString", "()Ljava/lang/String;", &[])?.l()?;
        let text = JString::from(text);
        let text: String = env.get_string(&text)?.into();
        Ok(Some(text))
    })
    .flatten()
}

/// Opens a downloaded file in another application. Other applications cannot
/// read this one's folder, so the file is first copied to Downloads (once).
pub fn open_file(path: &Path) {
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        if !show_file(&path) {
            let _ = slint::invoke_from_event_loop(|| crate::menus::toast(tr!("Could not open the file")));
        }
    });
}

fn show_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    let known = EXPORTED.lock().ok().and_then(|map| map.get(path).cloned());
    let uri = match known {
        Some(uri) => uri,
        None => {
            let Ok(mut file) = std::fs::File::open(path) else { return false };
            let Some(uri) = save_to_downloads(name, &mut file) else { return false };
            if let Ok(mut map) = EXPORTED.lock() {
                map.insert(path.to_path_buf(), uri.clone());
            }
            uri
        }
    };
    with_env(|env, activity| {
        let mime = mime_of(env, name)?;
        view(env, activity, &uri, Some(&mime))
    })
    .is_some()
}

// ---- Notifications ---------------------------------------------------------

/// Android 13 and later show nothing until the user agrees.
pub fn request_notifications() {
    if AndroidApp::sdk_version() < 33 {
        return;
    }
    with_env(|env, activity| {
        let permission = env.new_string("android.permission.POST_NOTIFICATIONS")?;
        let list = env.new_object_array(1, "java/lang/String", &permission)?;
        env.call_method(
            activity,
            "requestPermissions",
            "([Ljava/lang/String;I)V",
            &[JValue::Object(&list), JValue::Int(1)],
        )?;
        Ok(())
    });
}

/// Shows a notification; a newer one of the same chat replaces it.
pub fn notify(title: &str, body: &str, avatar: Option<&Path>) {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    title.hash(&mut hasher);
    let id = hasher.finish() as i32;
    with_env(|env, activity| show_notification(env, activity, id, title, body, avatar));
}

fn show_notification(
    env: &mut JNIEnv,
    activity: &JObject,
    id: i32,
    title: &str,
    body: &str,
    avatar: Option<&Path>,
) -> JniResult<()> {
    const IMPORTANCE_DEFAULT: i32 = 3;
    const FLAG_ACTIVITY_SINGLE_TOP: i32 = 0x2000_0000;
    const FLAG_IMMUTABLE: i32 = 0x0400_0000;

    let service = env.new_string("notification")?;
    let manager = env
        .call_method(
            activity,
            "getSystemService",
            "(Ljava/lang/String;)Ljava/lang/Object;",
            &[JValue::Object(&service)],
        )?
        .l()?;

    // Channels exist (and are required) since Android 8.
    let builder = if AndroidApp::sdk_version() >= 26 {
        let channel_id = env.new_string(NOTIFICATION_CHANNEL)?;
        let channel_name = env.new_string(tr!("Messages"))?;
        let channel = env.new_object(
            "android/app/NotificationChannel",
            "(Ljava/lang/String;Ljava/lang/CharSequence;I)V",
            &[JValue::Object(&channel_id), JValue::Object(&channel_name), JValue::Int(IMPORTANCE_DEFAULT)],
        )?;
        env.call_method(
            &manager,
            "createNotificationChannel",
            "(Landroid/app/NotificationChannel;)V",
            &[JValue::Object(&channel)],
        )?;
        env.new_object(
            "android/app/Notification$Builder",
            "(Landroid/content/Context;Ljava/lang/String;)V",
            &[JValue::Object(activity), JValue::Object(&channel_id)],
        )?
    } else {
        env.new_object(
            "android/app/Notification$Builder",
            "(Landroid/content/Context;)V",
            &[JValue::Object(activity)],
        )?
    };

    let icon = env.get_static_field("android/R$drawable", "stat_notify_chat", "I")?.i()?;
    env.call_method(&builder, "setSmallIcon", "(I)Landroid/app/Notification$Builder;", &[JValue::Int(icon)])?;
    for (method, text) in [("setContentTitle", title), ("setContentText", body)] {
        let text = env.new_string(text)?;
        env.call_method(
            &builder,
            method,
            "(Ljava/lang/CharSequence;)Landroid/app/Notification$Builder;",
            &[JValue::Object(&text)],
        )?;
    }
    if let Some(path) = avatar.and_then(Path::to_str) {
        let path = env.new_string(path)?;
        let bitmap = env
            .call_static_method(
                "android/graphics/BitmapFactory",
                "decodeFile",
                "(Ljava/lang/String;)Landroid/graphics/Bitmap;",
                &[JValue::Object(&path)],
            )?
            .l()?;
        if !bitmap.is_null() {
            env.call_method(
                &builder,
                "setLargeIcon",
                "(Landroid/graphics/Bitmap;)Landroid/app/Notification$Builder;",
                &[JValue::Object(&bitmap)],
            )?;
        }
    }

    // A tap brings the window back.
    let class = env.get_object_class(activity)?;
    let intent = env.new_object(
        "android/content/Intent",
        "(Landroid/content/Context;Ljava/lang/Class;)V",
        &[JValue::Object(activity), JValue::Object(&class)],
    )?;
    env.call_method(
        &intent,
        "addFlags",
        "(I)Landroid/content/Intent;",
        &[JValue::Int(FLAG_ACTIVITY_SINGLE_TOP)],
    )?;
    let pending = env
        .call_static_method(
            "android/app/PendingIntent",
            "getActivity",
            "(Landroid/content/Context;ILandroid/content/Intent;I)Landroid/app/PendingIntent;",
            &[JValue::Object(activity), JValue::Int(0), JValue::Object(&intent), JValue::Int(FLAG_IMMUTABLE)],
        )?
        .l()?;
    env.call_method(
        &builder,
        "setContentIntent",
        "(Landroid/app/PendingIntent;)Landroid/app/Notification$Builder;",
        &[JValue::Object(&pending)],
    )?;
    env.call_method(&builder, "setAutoCancel", "(Z)Landroid/app/Notification$Builder;", &[JValue::Bool(1)])?;
    let notification = env.call_method(&builder, "build", "()Landroid/app/Notification;", &[])?.l()?;
    env.call_method(
        &manager,
        "notify",
        "(ILandroid/app/Notification;)V",
        &[JValue::Int(id), JValue::Object(&notification)],
    )?;
    Ok(())
}

// ---- Audio output ----------------------------------------------------------

/// 16-bit stereo output through `android.media.AudioTrack`, on a thread of its
/// own. Not cpal: on Android it needs AAudio, which came with Android 8, and
/// the app would not even load on older versions.
pub struct AudioOutput {
    stop: Arc<AtomicBool>,
}

impl AudioOutput {
    pub const CHANNELS: usize = 2;

    /// `fill` writes the next samples, or returns false while paused.
    pub fn start(rate: i32, fill: impl FnMut(&mut [i16]) -> bool + Send + 'static) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (ready, started) = mpsc::channel();
        std::thread::Builder::new()
            .name("audio-out".into())
            .spawn(move || {
                with_env(|env, _| play(env, rate, fill, &stopped, &ready));
            })
            .map_err(|e| e.to_string())?;
        // An error drops `ready` unused, and this fails at once.
        started.recv().map_err(|_| "no audio output".to_owned())?;
        Ok(Self { stop })
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn play(
    env: &mut JNIEnv,
    rate: i32,
    mut fill: impl FnMut(&mut [i16]) -> bool,
    stop: &AtomicBool,
    ready: &mpsc::Sender<()>,
) -> JniResult<()> {
    const STREAM_MUSIC: i32 = 3;
    const CHANNEL_OUT_STEREO: i32 = 12;
    const ENCODING_PCM_16BIT: i32 = 2;
    const MODE_STREAM: i32 = 1;
    const STATE_INITIALIZED: i32 = 1;
    /// 20 ms at 48 kHz.
    const CHUNK: usize = 960 * AudioOutput::CHANNELS;

    let least = env
        .call_static_method(
            "android/media/AudioTrack",
            "getMinBufferSize",
            "(III)I",
            &[JValue::Int(rate), JValue::Int(CHANNEL_OUT_STEREO), JValue::Int(ENCODING_PCM_16BIT)],
        )?
        .i()?;
    // A tenth of a second at least: 2 bytes per sample.
    let bytes = least.max(rate * AudioOutput::CHANNELS as i32 * 2 / 10);
    let track = env.new_object(
        "android/media/AudioTrack",
        "(IIIIII)V",
        &[
            JValue::Int(STREAM_MUSIC),
            JValue::Int(rate),
            JValue::Int(CHANNEL_OUT_STEREO),
            JValue::Int(ENCODING_PCM_16BIT),
            JValue::Int(bytes),
            JValue::Int(MODE_STREAM),
        ],
    )?;
    if env.call_method(&track, "getState", "()I", &[])?.i()? != STATE_INITIALIZED {
        env.call_method(&track, "release", "()V", &[])?;
        return Err(jni::errors::Error::NullPtr("AudioTrack is not initialized"));
    }
    let array = env.new_short_array(CHUNK as i32)?;
    let mut chunk = [0i16; CHUNK];
    env.call_method(&track, "play", "()V", &[])?;
    let _ = ready.send(());

    let mut paused = false;
    while !stop.load(Ordering::Acquire) {
        if !fill(&mut chunk) {
            if !paused {
                env.call_method(&track, "pause", "()V", &[])?;
                paused = true;
            }
            std::thread::sleep(Duration::from_millis(15));
            continue;
        }
        if paused {
            env.call_method(&track, "play", "()V", &[])?;
            paused = false;
        }
        env.set_short_array_region(&array, 0, &chunk)?;
        // Blocks until the track has room, which paces this loop.
        let written = env
            .call_method(
                &track,
                "write",
                "([SII)I",
                &[JValue::Object(&array), JValue::Int(0), JValue::Int(CHUNK as i32)],
            )?
            .i()?;
        if written < 0 {
            break;
        }
    }
    env.call_method(&track, "stop", "()V", &[])?;
    env.call_method(&track, "release", "()V", &[])?;
    Ok(())
}
