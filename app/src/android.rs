//! NativeActivity entrypoint. Linux helpers are read directly from the signed APK.
//! Only the UI thread retains an Activity reference, for the duration of android_main.
use android_activity::{AndroidApp, WindowManagerFlags, ndk::asset::AssetManager};
use jni::{
    JValue, JavaVM, jni_sig, jni_str,
    objects::{JObject, JString},
};
use std::{cell::RefCell, io::Read, path::PathBuf, sync::OnceLock};

mod insets;
mod keyboard;
pub(crate) use insets::fit_screen;
pub mod biometric;
mod copies;
pub(crate) use copies::{local_copies, remove_copy};
mod local;
mod notifications;
pub use local::{pick_ssh_key, take_ssh_key, tap};
pub use notifications::{
    monitoring_active, notifications_enabled, notify, open_notification_settings,
    request_notifications, start_monitoring, stop_monitoring,
};

static FILES: OnceLock<PathBuf> = OnceLock::new();
static ASSETS: OnceLock<AssetManager> = OnceLock::new();
thread_local! {
    static ACTIVITY: RefCell<Option<AndroidApp>> = const { RefCell::new(None) };
}

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    if let Some(path) = app.internal_data_path() {
        let _ = FILES.set(path);
    }
    let _ = ASSETS.set(app.asset_manager());
    ACTIVITY.set(Some(app.clone()));
    let options = eframe::NativeOptions {
        android_app: Some(app),
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "DockPilot",
        options,
        Box::new(|cc| {
            keyboard::install(&cc.egui_ctx);
            Ok(Box::new(super::Pilot::new(&cc.egui_ctx)))
        }),
    ) {
        eprintln!("DockPilot initialization failed: {e}");
    }
    stop_monitoring();
    ACTIVITY.set(None);
}

pub fn data_dir() -> Option<PathBuf> {
    FILES.get().cloned()
}

pub fn agent(arch: &str) -> anyhow::Result<Vec<u8>> {
    use anyhow::Context;
    let name = std::ffi::CString::new(format!("agents/dockpilot-agent-{arch}"))?;
    let mut asset = ASSETS
        .get()
        .and_then(|assets| assets.open(&name))
        .context("Auxiliaire Linux absent de l’APK.")?;
    let mut binary = Vec::new();
    asset.read_to_end(&mut binary)?;
    Ok(binary)
}

fn download_directory() -> Option<PathBuf> {
    ACTIVITY
        .with_borrow(|a| a.as_ref()?.external_data_path())
        .or_else(data_dir)
        .map(|dir| dir.join("Download"))
}

pub fn download_path(name: &str) -> Option<PathBuf> {
    let dir = download_directory()?;
    std::fs::create_dir_all(&dir).ok()?;
    if !dir.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let name = std::path::Path::new(name).file_name()?.to_str()?;
    let path = dir.join(name);
    if !path.exists() {
        return Some(path);
    }
    (1..=999)
        .map(|i| dir.join(format!("{i}-{name}")))
        .find(|p| !p.exists())
}

/// Prevent capture of protected screens, including their recent-apps preview.
pub fn secure_window(active: bool) {
    ACTIVITY.with_borrow(|activity| {
        if let Some(app) = activity {
            let secure = WindowManagerFlags::SECURE;
            let empty = WindowManagerFlags::empty();
            if active {
                app.set_window_flags(secure, empty);
            } else {
                app.set_window_flags(empty, secure);
            }
        }
    });
}

fn on_activity<T>(
    call: impl FnOnce(&mut jni::Env<'_>, &JObject<'_>) -> jni::errors::Result<T>,
) -> Option<T> {
    ACTIVITY.with_borrow(|activity| with_activity(activity.as_ref()?, call))
}

fn with_activity<T>(
    app: &AndroidApp,
    call: impl FnOnce(&mut jni::Env<'_>, &JObject<'_>) -> jni::errors::Result<T>,
) -> Option<T> {
    // SAFETY: AndroidApp owns the VM and the Activity global reference for
    // the duration of this synchronous call. The cast borrows that reference.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let raw = app.activity_as_ptr() as jni::sys::jobject;
    vm.attach_current_thread(|env| -> jni::errors::Result<T> {
        let context = unsafe { env.as_cast_raw::<JObject>(&raw)? };
        call(env, context.as_ref())
    })
    .ok()
}

pub fn open_url(url: &str) -> bool {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return false;
    }
    on_activity(|env, ctx| {
        let action = env.new_string("android.intent.action.VIEW")?;
        let url = env.new_string(url)?;
        let uri = env
            .call_static_method(
                jni_str!("android/net/Uri"),
                jni_str!("parse"),
                jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                &[JValue::Object(&url)],
            )?
            .l()?;
        let intent = env.new_object(
            jni_str!("android/content/Intent"),
            jni_sig!("(Ljava/lang/String;Landroid/net/Uri;)V"),
            &[JValue::Object(&action), JValue::Object(&uri)],
        )?;
        env.call_method(
            ctx,
            jni_str!("startActivity"),
            jni_sig!("(Landroid/content/Intent;)V"),
            &[JValue::Object(&intent)],
        )?;
        Ok(())
    })
    .is_some()
}

/// Called only in response to an explicit press of the Paste button.
pub fn paste() -> Option<String> {
    on_activity(|env, ctx| {
        let name = env.new_string("clipboard")?;
        let manager = env
            .call_method(
                ctx,
                jni_str!("getSystemService"),
                jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
                &[JValue::Object(&name)],
            )?
            .l()?;
        let clip = env
            .call_method(
                &manager,
                jni_str!("getPrimaryClip"),
                jni_sig!("()Landroid/content/ClipData;"),
                &[],
            )?
            .l()?;
        if clip.is_null() {
            return Ok(None);
        }
        let item = env
            .call_method(
                &clip,
                jni_str!("getItemAt"),
                jni_sig!("(I)Landroid/content/ClipData$Item;"),
                &[JValue::Int(0)],
            )?
            .l()?;
        let text = env
            .call_method(
                &item,
                jni_str!("getText"),
                jni_sig!("()Ljava/lang/CharSequence;"),
                &[],
            )?
            .l()?;
        if text.is_null() {
            return Ok(None);
        }
        let string = env
            .call_method(
                &text,
                jni_str!("toString"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?
            .l()?;
        let value = env.cast_local::<JString>(string)?.try_to_string(env)?;
        Ok((!value.is_empty() && value.len() <= 1024 * 1024).then_some(value))
    })
    .flatten()
}
