//! NativeActivity entrypoint. Linux helpers are read directly from the signed APK.
//! Only the UI thread retains an Activity reference, for the duration of android_main.
use android_activity::{AndroidApp, ndk::asset::AssetManager};
use eframe::egui;
use jni::{
    JValue, JavaVM, jni_sig, jni_str,
    objects::{JObject, JString},
};
use std::{cell::RefCell, io::Read, path::PathBuf, sync::OnceLock};

mod notifications;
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
    notifications::initialize();
    let options = eframe::NativeOptions {
        android_app: Some(app),
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "DockPilot",
        options,
        Box::new(|cc| Ok(Box::new(super::Pilot::new(&cc.egui_ctx)))),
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

pub fn download_path(name: &str) -> Option<PathBuf> {
    let dir = ACTIVITY
        .with_borrow(|a| a.as_ref()?.external_data_path())
        .or_else(data_dir)?
        .join("Download");
    std::fs::create_dir_all(&dir).ok()?;
    let name = std::path::Path::new(name).file_name()?.to_str()?;
    let path = dir.join(name);
    if !path.exists() {
        return Some(path);
    }
    (1..=999)
        .map(|i| dir.join(format!("{i}-{name}")))
        .find(|p| !p.exists())
}

// NativeActivity reports the portion of the surface not covered by system UI or IME.
pub fn fit_screen(ctx: &egui::Context, input: &mut egui::RawInput) {
    if let (Some(screen), Some(r)) = (
        input.screen_rect,
        ACTIVITY.with_borrow(|a| a.as_ref().map(AndroidApp::content_rect)),
    ) {
        let scale = ctx.pixels_per_point();
        let bounds = egui::Rect::from_min_max(
            egui::pos2(r.left as f32, r.top as f32) / scale,
            egui::pos2(r.right as f32, r.bottom as f32) / scale,
        )
        .intersect(screen);
        if bounds.width() > 200. && bounds.height() > 120. {
            input.safe_area_insets = Some(egui::SafeAreaInsets(egui::epaint::MarginF32 {
                left: bounds.left() - screen.left(),
                top: bounds.top() - screen.top(),
                right: screen.right() - bounds.right(),
                bottom: screen.bottom() - bounds.bottom(),
            }));
        }
    }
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
