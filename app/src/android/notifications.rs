//! Local alerts and an opt-in foreground service tied to the current SSH session.
//! The worker retains only Application-scoped references. No credentials, connection
//! details or background restart instructions are sent through an Android Intent.
use super::{ACTIVITY, on_activity, with_activity};
use jni::{
    Env, EnvUnowned, JValue, JavaVM,
    errors::Result,
    jni_sig, jni_str,
    objects::{Global, JObject, JObjectArray, JString},
};
use std::sync::{
    OnceLock,
    atomic::{AtomicU8, Ordering},
};

const PERMISSION: &str = "android.permission.POST_NOTIFICATIONS";
const SERVICE: &str = "com.corbetq.dockpilot.MonitorService";
const ALERTS: &str = "alerts";
const MONITOR: &str = "monitor";
const MONITOR_ID: i32 = 9000;
const OFF: u8 = 0;
const STARTING: u8 = 1;
const RUNNING: u8 = 2;
static STATE: AtomicU8 = AtomicU8::new(OFF);

struct Platform {
    context: Global<JObject<'static>>,
    manager: Global<JObject<'static>>,
    icon: i32,
    sdk: i32,
}
static PLATFORM: OnceLock<Platform> = OnceLock::new();

fn initialize() {
    if PLATFORM.get().is_some() {
        return;
    }
    let platform = on_activity(|env, activity| {
        let context = env
            .call_method(
                activity,
                jni_str!("getApplicationContext"),
                jni_sig!("()Landroid/content/Context;"),
                &[],
            )?
            .l()?;
        let name = env.new_string("notification")?;
        let manager = env
            .call_method(
                &context,
                jni_str!("getSystemService"),
                jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
                &[JValue::Object(&name)],
            )?
            .l()?;
        // Channels are available at our minimum API level (26). Recreating one
        // preserves Android's user-controlled importance and sound settings.
        for (key, title, importance) in [
            (ALERTS, "Alertes du serveur", 4),     // IMPORTANCE_HIGH
            (MONITOR, "Surveillance en cours", 2), // IMPORTANCE_LOW
        ] {
            let id = env.new_string(key)?;
            let title = env.new_string(title)?;
            let channel = env.new_object(
                jni_str!("android/app/NotificationChannel"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/CharSequence;I)V"),
                &[
                    JValue::Object(&id),
                    JValue::Object(&title),
                    JValue::Int(importance),
                ],
            )?;
            if key == MONITOR {
                env.call_method(
                    &channel,
                    jni_str!("setShowBadge"),
                    jni_sig!("(Z)V"),
                    &[JValue::Bool(false)],
                )?;
            }
            env.call_method(
                &manager,
                jni_str!("createNotificationChannel"),
                jni_sig!("(Landroid/app/NotificationChannel;)V"),
                &[JValue::Object(&channel)],
            )?;
        }
        let resources = env
            .call_method(
                &context,
                jni_str!("getResources"),
                jni_sig!("()Landroid/content/res/Resources;"),
                &[],
            )?
            .l()?;
        let icon = env.new_string("ic_monitor")?;
        let kind = env.new_string("drawable")?;
        let package = env
            .call_method(
                &context,
                jni_str!("getPackageName"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?
            .l()?;
        let icon = env
            .call_method(
                &resources,
                jni_str!("getIdentifier"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I"),
                &[
                    JValue::Object(&icon),
                    JValue::Object(&kind),
                    JValue::Object(&package),
                ],
            )?
            .i()?;
        Ok(Platform {
            context: env.new_global_ref(&context)?,
            manager: env.new_global_ref(&manager)?,
            icon,
            sdk: env
                .get_static_field(
                    jni_str!("android/os/Build$VERSION"),
                    jni_str!("SDK_INT"),
                    jni_sig!("I"),
                )?
                .i()?,
        })
    });
    if let Some(app) = platform.filter(|p| p.icon != 0) {
        let _ = PLATFORM.set(app);
    }
}

// JNI's attach scope owns all local references and catches pending Java exceptions.
fn on_app<T>(callback: impl FnOnce(&mut Env<'_>, &Platform) -> Result<T>) -> Option<T> {
    let app = PLATFORM.get()?;
    JavaVM::singleton()
        .ok()?
        .attach_current_thread(|env| callback(env, app))
        .ok()
}

fn granted(env: &mut Env<'_>, app: &Platform) -> Result<bool> {
    if app.sdk < 33 {
        return Ok(true);
    }
    let permission = env.new_string(PERMISSION)?;
    Ok(env
        .call_method(
            &app.context,
            jni_str!("checkSelfPermission"),
            jni_sig!("(Ljava/lang/String;)I"),
            &[JValue::Object(&permission)],
        )?
        .i()?
        == 0)
}

fn channel_enabled(env: &mut Env<'_>, app: &Platform, name: &str) -> Result<bool> {
    let id = env.new_string(name)?;
    let channel = env
        .call_method(
            &app.manager,
            jni_str!("getNotificationChannel"),
            jni_sig!("(Ljava/lang/String;)Landroid/app/NotificationChannel;"),
            &[JValue::Object(&id)],
        )?
        .l()?;
    Ok(!channel.is_null()
        && env
            .call_method(&channel, jni_str!("getImportance"), jni_sig!("()I"), &[])?
            .i()?
            > 0)
}

fn enabled(env: &mut Env<'_>, app: &Platform) -> Result<bool> {
    Ok(granted(env, app)?
        && env
            .call_method(
                &app.manager,
                jni_str!("areNotificationsEnabled"),
                jni_sig!("()Z"),
                &[],
            )?
            .z()?
        && channel_enabled(env, app, ALERTS)?)
}

pub fn notifications_enabled() -> bool {
    // Defer creating the channels until the user opens notification settings.
    // Once started, the worker only reads the application-scoped global references.
    initialize();
    on_app(enabled).unwrap_or(false)
}

/// True means the request was queued. Recheck the permission after Android
/// returns focus. It must never be assumed granted merely because we asked.
pub fn request_notifications() -> bool {
    match on_app(granted) {
        Some(true) => return notifications_enabled() || open_notification_settings(),
        None => return false,
        Some(false) => {}
    }
    ACTIVITY.with_borrow(|slot| {
        let Some(app) = slot.as_ref() else {
            return false;
        };
        let activity = app.clone();
        app.run_on_java_main_thread(Box::new(move || {
            with_activity(&activity, |env, ctx| {
                let name = env.new_string(PERMISSION)?;
                let permissions = JObjectArray::<JString>::new(env, 1, &name)?;
                env.call_method(
                    ctx,
                    jni_str!("requestPermissions"),
                    jni_sig!("([Ljava/lang/String;I)V"),
                    &[JValue::Object(&permissions), JValue::Int(4721)],
                )?;
                Ok(())
            });
        }));
        true
    })
}

pub fn open_notification_settings() -> bool {
    on_activity(|env, ctx| {
        let action = env.new_string("android.settings.APP_NOTIFICATION_SETTINGS")?;
        let intent = env.new_object(
            jni_str!("android/content/Intent"),
            jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(&action)],
        )?;
        let key = env.new_string("android.provider.extra.APP_PACKAGE")?;
        let package = env
            .call_method(
                ctx,
                jni_str!("getPackageName"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?
            .l()?;
        env.call_method(
            &intent,
            jni_str!("putExtra"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
            &[JValue::Object(&key), JValue::Object(&package)],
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

fn intent<'a>(env: &mut Env<'a>, app: &Platform, class: &str) -> Result<JObject<'a>> {
    let intent = env.new_object(jni_str!("android/content/Intent"), jni_sig!("()V"), &[])?;
    let class = env.new_string(class)?;
    env.call_method(
        &intent,
        jni_str!("setClassName"),
        jni_sig!("(Landroid/content/Context;Ljava/lang/String;)Landroid/content/Intent;"),
        &[JValue::Object(&app.context), JValue::Object(&class)],
    )?;
    Ok(intent)
}

fn notification<'a>(
    env: &mut Env<'a>,
    app: &Platform,
    title: &str,
    body: &str,
    ongoing: bool,
    notice: i32,
) -> Result<JObject<'a>> {
    let detail = notice >= 10000;
    let launch = intent(
        env,
        app,
        if detail {
            "com.corbetq.dockpilot.LocalActivity"
        } else {
            "android.app.NativeActivity"
        },
    )?;
    if detail {
        let key = env.new_string("notice")?;
        env.call_method(
            &launch,
            jni_str!("putExtra"),
            jni_sig!("(Ljava/lang/String;I)Landroid/content/Intent;"),
            &[JValue::Object(&key), JValue::Int(notice)],
        )?;
    }
    // NEW_TASK | CLEAR_TOP | SINGLE_TOP reuses the active NativeActivity.
    env.call_method(
        &launch,
        jni_str!("setFlags"),
        jni_sig!("(I)Landroid/content/Intent;"),
        &[JValue::Int(if detail { 0x10000000 } else { 0x34000000 })],
    )?;
    let tap = env
        .call_static_method(
            jni_str!("android/app/PendingIntent"),
            jni_str!("getActivity"),
            jni_sig!(
                "(Landroid/content/Context;ILandroid/content/Intent;I)Landroid/app/PendingIntent;"
            ),
            &[
                JValue::Object(&app.context),
                JValue::Int(notice),
                JValue::Object(&launch),
                JValue::Int(0x04000000),
            ], // FLAG_IMMUTABLE
        )?
        .l()?;
    let id = env.new_string(if ongoing { MONITOR } else { ALERTS })?;
    let builder = env.new_object(
        jni_str!("android/app/Notification$Builder"),
        jni_sig!("(Landroid/content/Context;Ljava/lang/String;)V"),
        &[JValue::Object(&app.context), JValue::Object(&id)],
    )?;
    let title = env.new_string(title)?;
    let body = env.new_string(body)?;
    for (name, value) in [
        (jni_str!("setSmallIcon"), app.icon),
        (jni_str!("setVisibility"), 0), // VISIBILITY_PRIVATE
        (jni_str!("setColor"), 0xff275fee_u32 as i32),
    ] {
        env.call_method(
            &builder,
            name,
            jni_sig!("(I)Landroid/app/Notification$Builder;"),
            &[JValue::Int(value)],
        )?;
    }
    for (name, value) in [
        (jni_str!("setContentTitle"), &title),
        (jni_str!("setContentText"), &body),
    ] {
        env.call_method(
            &builder,
            name,
            jni_sig!("(Ljava/lang/CharSequence;)Landroid/app/Notification$Builder;"),
            &[JValue::Object(value)],
        )?;
    }
    env.call_method(
        &builder,
        jni_str!("setContentIntent"),
        jni_sig!("(Landroid/app/PendingIntent;)Landroid/app/Notification$Builder;"),
        &[JValue::Object(&tap)],
    )?;
    for (name, value) in [
        (jni_str!("setOngoing"), ongoing),
        (jni_str!("setAutoCancel"), !ongoing),
        (jni_str!("setOnlyAlertOnce"), ongoing),
        (jni_str!("setShowWhen"), !ongoing),
    ] {
        env.call_method(
            &builder,
            name,
            jni_sig!("(Z)Landroid/app/Notification$Builder;"),
            &[JValue::Bool(value)],
        )?;
    }
    if ongoing && app.sdk >= 31 {
        env.call_method(
            &builder,
            jni_str!("setForegroundServiceBehavior"),
            jni_sig!("(I)Landroid/app/Notification$Builder;"),
            &[JValue::Int(1)], // FOREGROUND_SERVICE_IMMEDIATE
        )?;
    }
    env.call_method(
        &builder,
        jni_str!("build"),
        jni_sig!("()Landroid/app/Notification;"),
        &[],
    )?
    .l()
}

/// Safe on a Tokio worker. ID 1 is used by the user-triggered notification test.
pub fn notify(id: i32, title: &str, body: &str) -> bool {
    on_app(|env, app| {
        if id == MONITOR_ID || !enabled(env, app)? {
            return Ok(false);
        }
        let alert = notification(env, app, title, body, false, id)?;
        env.call_method(
            &app.manager,
            jni_str!("notify"),
            jni_sig!("(ILandroid/app/Notification;)V"),
            &[JValue::Int(id), JValue::Object(&alert)],
        )?;
        Ok(true)
    })
    .unwrap_or(false)
}

/// Initiate only from a visible activity in response to a user action.
pub fn start_monitoring() -> bool {
    if STATE
        .compare_exchange(OFF, STARTING, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return true;
    }
    let accepted = on_activity(|env, ctx| {
        let Some(app) = PLATFORM.get() else {
            return Ok(false);
        };
        if !enabled(env, app)? || !channel_enabled(env, app, MONITOR)? {
            return Ok(false);
        }
        let service = intent(env, app, SERVICE)?;
        let component = env
            .call_method(
                ctx,
                jni_str!("startForegroundService"),
                jni_sig!("(Landroid/content/Intent;)Landroid/content/ComponentName;"),
                &[JValue::Object(&service)],
            )?
            .l()?;
        Ok(!component.is_null())
    })
    .unwrap_or(false);
    if !accepted {
        STATE.store(OFF, Ordering::SeqCst);
    }
    accepted
}

pub fn monitoring_active() -> bool {
    STATE.load(Ordering::SeqCst) != OFF
}

pub fn stop_monitoring() {
    // A requested foreground service must call startForeground even if the
    // session ends before onStartCommand. Let that callback promote then stop
    // itself to avoid Android's ForegroundServiceDidNotStartInTimeException.
    if STATE.swap(OFF, Ordering::SeqCst) != RUNNING {
        return;
    }
    on_app(|env, app| {
        let service = intent(env, app, SERVICE)?;
        env.call_method(
            &app.context,
            jni_str!("stopService"),
            jni_sig!("(Landroid/content/Intent;)Z"),
            &[JValue::Object(&service)],
        )?;
        Ok(())
    });
}

fn promote(env: &mut Env<'_>, service: &JObject<'_>, app: &Platform) -> Result<()> {
    let notice = notification(
        env,
        app,
        "Surveillance active",
        "Ouvrez DockPilot pour gérer les alertes.",
        true,
        MONITOR_ID,
    )?;
    // The two-argument overload uses the manifest's specialUse type on API 34+.
    env.call_method(
        service,
        jni_str!("startForeground"),
        jni_sig!("(ILandroid/app/Notification;)V"),
        &[JValue::Int(MONITOR_ID), JValue::Object(&notice)],
    )?;
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_corbetq_dockpilot_MonitorService_onStartCommand<'a>(
    mut raw: EnvUnowned<'a>,
    service: JObject<'a>,
    _intent: JObject<'a>,
    _flags: i32,
    start_id: i32,
) -> i32 {
    raw.with_env(|env| -> Result<()> {
        let promoted = PLATFORM
            .get()
            .is_some_and(|app| promote(env, &service, app).is_ok());
        if !promoted {
            env.exception_clear();
            STATE.store(OFF, Ordering::SeqCst);
        }
        if STATE.compare_exchange(STARTING, RUNNING, Ordering::SeqCst, Ordering::SeqCst) == Err(OFF)
        {
            // The session ended between the user's request and service creation.
            env.call_method(
                &service,
                jni_str!("stopSelf"),
                jni_sig!("(I)V"),
                &[JValue::Int(start_id)],
            )?;
        }
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
    2 // START_NOT_STICKY. A new process has no SSH session to resume.
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_corbetq_dockpilot_MonitorService_stopped(
    _raw: EnvUnowned<'_>,
    _service: JObject<'_>,
) {
    // A previous instance can finish destruction during a new start request.
    let _ = STATE.compare_exchange(RUNNING, OFF, Ordering::SeqCst, Ordering::SeqCst);
}
