//! Non-exported router for the document picker and immutable notification intents.
use super::{JObject, JValue, jni_sig, jni_str, on_activity};
use jni::{Env, EnvUnowned, errors::Result as JNI};
use std::sync::{
    Mutex,
    atomic::{AtomicI32, Ordering},
};
use zeroize::Zeroizing;
static KEY: Mutex<Option<Result<Zeroizing<String>, String>>> = Mutex::new(None);
static TAP: AtomicI32 = AtomicI32::new(0);
const REQUEST: i32 = 817;
pub fn take_ssh_key() -> Option<Result<String, String>> {
    KEY.lock()
        .ok()?
        .take()
        .map(|r| r.map(|mut key| std::mem::take(&mut *key)))
}
pub fn tap() -> i32 {
    TAP.swap(0, Ordering::AcqRel)
}
fn activity<'a>(env: &mut Env<'a>, ctx: &JObject<'_>, name: &str, flags: i32) -> JNI<()> {
    let intent = env.new_object(jni_str!("android/content/Intent"), jni_sig!("()V"), &[])?;
    let name = env.new_string(name)?;
    env.call_method(
        &intent,
        jni_str!("setClassName"),
        jni_sig!("(Landroid/content/Context;Ljava/lang/String;)Landroid/content/Intent;"),
        &[JValue::Object(ctx), JValue::Object(&name)],
    )?;
    env.call_method(
        &intent,
        jni_str!("setFlags"),
        jni_sig!("(I)Landroid/content/Intent;"),
        &[JValue::Int(flags)],
    )?;
    env.call_method(
        ctx,
        jni_str!("startActivity"),
        jni_sig!("(Landroid/content/Intent;)V"),
        &[JValue::Object(&intent)],
    )?;
    Ok(())
}
pub fn pick_ssh_key() -> bool {
    if let Ok(mut key) = KEY.lock() {
        *key = None;
    }
    on_activity(|env, ctx| activity(env, ctx, "com.corbetq.dockpilot.LocalActivity", 0)).is_some()
}
fn route(env: &mut Env<'_>, ctx: &JObject<'_>, saved: bool) -> JNI<bool> {
    let intent = env
        .call_method(
            ctx,
            jni_str!("getIntent"),
            jni_sig!("()Landroid/content/Intent;"),
            &[],
        )?
        .l()?;
    let key = env.new_string("notice")?;
    let id = env
        .call_method(
            &intent,
            jni_str!("getIntExtra"),
            jni_sig!("(Ljava/lang/String;I)I"),
            &[JValue::Object(&key), JValue::Int(0)],
        )?
        .i()?;
    if id >= 10000 {
        TAP.store(id, Ordering::Release);
        activity(env, ctx, "android.app.NativeActivity", 0x34000000)?;
        return Ok(true);
    }
    if saved {
        return Ok(false);
    }
    let action = env.new_string("android.intent.action.OPEN_DOCUMENT")?;
    let doc = env.new_object(
        jni_str!("android/content/Intent"),
        jni_sig!("(Ljava/lang/String;)V"),
        &[JValue::Object(&action)],
    )?;
    let mime = env.new_string("*/*")?;
    let cat = env.new_string("android.intent.category.OPENABLE")?;
    env.call_method(
        &doc,
        jni_str!("setType"),
        jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
        &[JValue::Object(&mime)],
    )?;
    env.call_method(
        &doc,
        jni_str!("addCategory"),
        jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
        &[JValue::Object(&cat)],
    )?;
    env.call_method(
        ctx,
        jni_str!("startActivityForResult"),
        jni_sig!("(Landroid/content/Intent;I)V"),
        &[JValue::Object(&doc), JValue::Int(REQUEST)],
    )?;
    Ok(false)
}
fn finish(env: &mut Env<'_>, ctx: &JObject<'_>) -> JNI<()> {
    env.exception_clear();
    env.call_method(ctx, jni_str!("finish"), jni_sig!("()V"), &[])?;
    Ok(())
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_corbetq_dockpilot_LocalActivity_route<'a>(
    mut raw: EnvUnowned<'a>,
    ctx: JObject<'a>,
    saved: JObject<'a>,
) {
    raw.with_env(|env| -> JNI<()> {
        if route(env, &ctx, !saved.is_null()).unwrap_or(true) {
            finish(env, &ctx)?
        }
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}
fn read_key(
    env: &mut Env<'_>,
    ctx: &JObject<'_>,
    data: &JObject<'_>,
) -> JNI<Option<Zeroizing<String>>> {
    let uri = env
        .call_method(
            data,
            jni_str!("getData"),
            jni_sig!("()Landroid/net/Uri;"),
            &[],
        )?
        .l()?;
    if uri.is_null() {
        return Ok(None);
    }
    let resolver = env
        .call_method(
            ctx,
            jni_str!("getContentResolver"),
            jni_sig!("()Landroid/content/ContentResolver;"),
            &[],
        )?
        .l()?;
    let stream = env
        .call_method(
            &resolver,
            jni_str!("openInputStream"),
            jni_sig!("(Landroid/net/Uri;)Ljava/io/InputStream;"),
            &[JValue::Object(&uri)],
        )?
        .l()?;
    if stream.is_null() {
        return Ok(None);
    }
    let bytes = env.new_byte_array(4096)?;
    let mut buffer = Zeroizing::new(vec![0_i8; 4096]);
    let mut key = Zeroizing::new(Vec::new());
    let result = (|| -> JNI<bool> {
        loop {
            let n = env
                .call_method(
                    &stream,
                    jni_str!("read"),
                    jni_sig!("([B)I"),
                    &[JValue::Object(&bytes)],
                )?
                .i()?;
            if n < 0 {
                return Ok(true);
            }
            if !(1..=4096).contains(&n) || key.len() + n as usize > 65536 {
                return Ok(false);
            }
            bytes.get_region(env, 0, &mut buffer[..n as usize])?;
            key.extend(buffer[..n as usize].iter().map(|b| *b as u8));
        }
    })();
    env.exception_clear();
    bytes.set_region(env, 0, &[0; 4096])?;
    env.call_method(&stream, jni_str!("close"), jni_sig!("()V"), &[])?;
    if result.unwrap_or(false)
        && let Ok(text) = std::str::from_utf8(&key)
        && text.contains("PRIVATE KEY-----")
        && text.starts_with("-----BEGIN ")
    {
        return Ok(Some(Zeroizing::new(text.to_owned())));
    }
    Ok(None)
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_corbetq_dockpilot_LocalActivity_onActivityResult<'a>(
    mut raw: EnvUnowned<'a>,
    ctx: JObject<'a>,
    req: i32,
    status: i32,
    data: JObject<'a>,
) {
    raw.with_env(|env| -> JNI<()> {
        if req == REQUEST && status == -1 && !data.is_null() {
            let key = read_key(env, &ctx, &data)
                .ok()
                .flatten()
                .ok_or_else(|| "Clé SSH illisible ou non reconnue (64 Kio maximum).".to_owned());
            if let Ok(mut slot) = KEY.lock() {
                *slot = Some(key);
            }
        }
        finish(env, &ctx)
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}
