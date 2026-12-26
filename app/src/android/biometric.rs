//! Bind each profile version to a fresh, non-exportable AndroidKeyStore key.
//! Android authenticates a specific cipher operation. A prompt result without
//! that same cipher never authorizes reading or writing a profile. Sensitive
//! actions use a different key, no stored credential and no reusable grant.
mod approval;
use super::{ACTIVITY, on_activity, with_activity};
use approval::{Approval, CANCELLED, TIMEOUT};
use jni::{
    Env, EnvUnowned, JValue, JavaVM,
    errors::Result as JniResult,
    jni_sig, jni_str,
    objects::{Global, JByteArray, JClass, JObject, JObjectArray, JString},
};
use std::sync::{Arc, Mutex, MutexGuard};
use zeroize::{Zeroize, Zeroizing};

const STRONG: i32 = 15; // BiometricManager.Authenticators.BIOMETRIC_STRONG
const AUTH_STRONG: i32 = 2; // KeyProperties.AUTH_BIOMETRIC_STRONG
const FORMAT: &[u8] = b"DPB1";
const NONCE: usize = 12;
const TAG: usize = 16;
const MAX_PROFILE: usize = 4 * 1024 * 1024;
const ACTION_KEY: &str = "com.corbetq.dockpilot.action.v1";
const ACTION_ERROR: &str = "Impossible de confirmer cette action. Aucune modification envoyée.";
const UNAVAILABLE: &str =
    "Biométrie forte indisponible. Android 11 et un capteur compatible configuré sont nécessaires.";
const KEY_ERROR: &str =
    "Clé biométrique absente ou invalidée. Reconnectez-vous par SSH pour réenregistrer ce profil.";
const OPEN_ERROR: &str = "Impossible de déverrouiller ce profil. Reconnectez-vous par SSH.";
const SAVE_ERROR: &str = "Impossible de protéger ce profil avec la biométrie.";

type SharedObject = Global<JObject<'static>>;

struct Prompt {
    callback: SharedObject,
    cipher: SharedObject,
    signal: SharedObject,
}

struct Request {
    approval: Approval<Prompt>,
    profile: Option<String>,
    encrypting: bool,
    input: Zeroizing<Vec<u8>>,
}

// Exactly one pending operation. The Java callback can arrive after cancellation,
// so every callback checks the Java receiver as well as the operation state.
static REQUEST: Mutex<Option<Request>> = Mutex::new(None);

fn request() -> MutexGuard<'static, Option<Request>> {
    REQUEST.lock().unwrap_or_else(|e| e.into_inner())
}

fn alias(id: &str) -> Result<String, String> {
    if !(1..=128).contains(&id.len())
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err("Identifiant de profil incorrect.".into());
    }
    Ok(format!("com.corbetq.dockpilot.profile.v1.{id}"))
}

fn available(env: &mut Env<'_>, context: &JObject<'_>) -> JniResult<bool> {
    // API 30 introduced the explicit strong authenticator masks for both
    // KeyGenParameterSpec and BiometricPrompt. Older systems fail closed.
    if env
        .get_static_field(
            jni_str!("android/os/Build$VERSION"),
            jni_str!("SDK_INT"),
            jni_sig!("I"),
        )?
        .i()?
        < 30
    {
        return Ok(false);
    }
    let service = env.new_string("biometric")?;
    let manager = env
        .call_method(
            context,
            jni_str!("getSystemService"),
            jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
            &[JValue::Object(&service)],
        )?
        .l()?;
    Ok(!manager.is_null()
        && env
            .call_method(
                &manager,
                jni_str!("canAuthenticate"),
                jni_sig!("(I)I"),
                &[JValue::Int(STRONG)],
            )?
            .i()?
            == 0)
}

/// Check once on entry to the login screen. Each operation also checks again.
pub fn supported() -> bool {
    on_activity(available).unwrap_or(false)
}

fn keystore<'a>(env: &mut Env<'a>) -> JniResult<JObject<'a>> {
    let provider = env.new_string("AndroidKeyStore")?;
    let store = env
        .call_static_method(
            jni_str!("java/security/KeyStore"),
            jni_str!("getInstance"),
            jni_sig!("(Ljava/lang/String;)Ljava/security/KeyStore;"),
            &[JValue::Object(&provider)],
        )?
        .l()?;
    env.call_method(
        &store,
        jni_str!("load"),
        jni_sig!("(Ljava/security/KeyStore$LoadStoreParameter;)V"),
        &[JValue::Object(&JObject::null())],
    )?;
    Ok(store)
}

/// Deletion is idempotent and available even after enrollment has changed.
pub fn remove_key(id: &str) -> Result<(), String> {
    let alias = alias(id)?;
    JavaVM::singleton()
        .and_then(|vm| {
            vm.attach_current_thread(|env| -> JniResult<()> {
                let store = keystore(env)?;
                let name = env.new_string(&alias)?;
                env.call_method(
                    &store,
                    jni_str!("deleteEntry"),
                    jni_sig!("(Ljava/lang/String;)V"),
                    &[JValue::Object(&name)],
                )?;
                Ok(())
            })
        })
        .map_err(|_| "Impossible de supprimer la clé du profil dans Android.".to_owned())
}

fn generate<'a>(env: &mut Env<'a>, name: &JString<'_>, action: bool) -> JniResult<JObject<'a>> {
    // Action keys only encrypt the operation digest. They cannot open any profile.
    let purposes = if action { 1 } else { 3 }; // ENCRYPT or ENCRYPT | DECRYPT
    let builder = env.new_object(
        jni_str!("android/security/keystore/KeyGenParameterSpec$Builder"),
        jni_sig!("(Ljava/lang/String;I)V"),
        &[JValue::Object(name), JValue::Int(purposes)],
    )?;
    env.call_method(
        &builder,
        jni_str!("setKeySize"),
        jni_sig!("(I)Landroid/security/keystore/KeyGenParameterSpec$Builder;"),
        &[JValue::Int(256)],
    )?;
    for (method, param) in [
        (jni_str!("setBlockModes"), "GCM"),
        (jni_str!("setEncryptionPaddings"), "NoPadding"),
    ] {
        let value = env.new_string(param)?;
        let values = JObjectArray::<JString>::new(env, 1, &value)?;
        env.call_method(
            &builder,
            method,
            jni_sig!(
                "([Ljava/lang/String;)Landroid/security/keystore/KeyGenParameterSpec$Builder;"
            ),
            &[JValue::Object(&values)],
        )?;
    }
    for method in [
        jni_str!("setRandomizedEncryptionRequired"),
        jni_str!("setUserAuthenticationRequired"),
        jni_str!("setInvalidatedByBiometricEnrollment"),
    ] {
        env.call_method(
            &builder,
            method,
            jni_sig!("(Z)Landroid/security/keystore/KeyGenParameterSpec$Builder;"),
            &[JValue::Bool(true)],
        )?;
    }
    // Zero timeout means authentication is required for every use, including writes.
    env.call_method(
        &builder,
        jni_str!("setUserAuthenticationParameters"),
        jni_sig!("(II)Landroid/security/keystore/KeyGenParameterSpec$Builder;"),
        &[JValue::Int(0), JValue::Int(AUTH_STRONG)],
    )?;
    let spec = env
        .call_method(
            &builder,
            jni_str!("build"),
            jni_sig!("()Landroid/security/keystore/KeyGenParameterSpec;"),
            &[],
        )?
        .l()?;
    let aes = env.new_string("AES")?;
    let provider = env.new_string("AndroidKeyStore")?;
    let generator = env
        .call_static_method(
            jni_str!("javax/crypto/KeyGenerator"),
            jni_str!("getInstance"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Ljavax/crypto/KeyGenerator;"),
            &[JValue::Object(&aes), JValue::Object(&provider)],
        )?
        .l()?;
    env.call_method(
        &generator,
        jni_str!("init"),
        jni_sig!("(Ljava/security/spec/AlgorithmParameterSpec;)V"),
        &[JValue::Object(&spec)],
    )?;
    env.call_method(
        &generator,
        jni_str!("generateKey"),
        jni_sig!("()Ljavax/crypto/SecretKey;"),
        &[],
    )?
    .l()
}

fn prepare(
    env: &mut Env<'_>,
    context: &JObject<'_>,
    name: &str,
    nonce: Option<&[u8]>,
    created: &mut bool,
) -> JniResult<Option<Prompt>> {
    let action = name == ACTION_KEY;
    let store = keystore(env)?;
    let name = env.new_string(name)?;
    let present = env
        .call_method(
            &store,
            jni_str!("containsAlias"),
            jni_sig!("(Ljava/lang/String;)Z"),
            &[JValue::Object(&name)],
        )?
        .z()?;
    // Never replace a profile key on save or create a missing key on read.
    // Replace only our dedicated action key at the next confirmation, even
    // after a process crash. No action ciphertext needs to survive the prompt.
    if (!action && present != nonce.is_some()) || (action && nonce.is_some()) {
        return Ok(None);
    }
    let transform = env.new_string("AES/GCM/NoPadding")?;
    let cipher = env
        .call_static_method(
            jni_str!("javax/crypto/Cipher"),
            jni_str!("getInstance"),
            jni_sig!("(Ljava/lang/String;)Ljavax/crypto/Cipher;"),
            &[JValue::Object(&transform)],
        )?
        .l()?;
    if let Some(nonce) = nonce {
        let key = env
            .call_method(
                &store,
                jni_str!("getKey"),
                jni_sig!("(Ljava/lang/String;[C)Ljava/security/Key;"),
                &[JValue::Object(&name), JValue::Object(&JObject::null())],
            )?
            .l()?;
        if key.is_null() {
            return Ok(None);
        }
        let iv = env.byte_array_from_slice(nonce)?;
        let params = env.new_object(
            jni_str!("javax/crypto/spec/GCMParameterSpec"),
            jni_sig!("(I[B)V"),
            &[JValue::Int((TAG * 8) as i32), JValue::Object(&iv)],
        )?;
        env.call_method(
            &cipher,
            jni_str!("init"),
            jni_sig!("(ILjava/security/Key;Ljava/security/spec/AlgorithmParameterSpec;)V"),
            &[
                JValue::Int(2),
                JValue::Object(&key),
                JValue::Object(&params),
            ],
        )?;
    } else {
        let key = generate(env, &name, action)?;
        *created = true;
        // Keystore generates the IV. Never accept caller-selected encryption IVs.
        env.call_method(
            &cipher,
            jni_str!("init"),
            jni_sig!("(ILjava/security/Key;)V"),
            &[JValue::Int(1), JValue::Object(&key)],
        )?;
    }
    // NativeActivity's Rust thread is attached outside a Java call. Its default
    // loader cannot locate application DEX classes, so use the Activity loader.
    let loader = env
        .call_method(
            context,
            jni_str!("getClassLoader"),
            jni_sig!("()Ljava/lang/ClassLoader;"),
            &[],
        )?
        .l()?;
    let name = env.new_string("com.corbetq.dockpilot.BiometricCallback")?;
    let class = env
        .call_method(
            &loader,
            jni_str!("loadClass"),
            jni_sig!("(Ljava/lang/String;)Ljava/lang/Class;"),
            &[JValue::Object(&name)],
        )?
        .l()?;
    let class = env.cast_local::<JClass>(class)?;
    let callback = env.new_object(&class, jni_sig!("()V"), &[])?;
    let signal = env.new_object(
        jni_str!("android/os/CancellationSignal"),
        jni_sig!("()V"),
        &[],
    )?;
    Ok(Some(Prompt {
        callback: env.new_global_ref(&callback)?,
        signal: env.new_global_ref(&signal)?,
        cipher: env.new_global_ref(&cipher)?,
    }))
}

fn show(env: &mut Env<'_>, ctx: &JObject<'_>, prompt: &Prompt, title: &str) -> JniResult<()> {
    let executor = env
        .call_method(
            ctx,
            jni_str!("getMainExecutor"),
            jni_sig!("()Ljava/util/concurrent/Executor;"),
            &[],
        )?
        .l()?;
    let builder = env.new_object(
        jni_str!("android/hardware/biometrics/BiometricPrompt$Builder"),
        jni_sig!("(Landroid/content/Context;)V"),
        &[JValue::Object(ctx)],
    )?;
    let title = env.new_string(title)?;
    env.call_method(
        &builder,
        jni_str!("setTitle"),
        jni_sig!("(Ljava/lang/CharSequence;)Landroid/hardware/biometrics/BiometricPrompt$Builder;"),
        &[JValue::Object(&title)],
    )?;
    env.call_method(
        &builder,
        jni_str!("setAllowedAuthenticators"),
        jni_sig!("(I)Landroid/hardware/biometrics/BiometricPrompt$Builder;"),
        &[JValue::Int(STRONG)],
    )?;
    let cancel = env.new_string("Annuler")?;
    env.call_method(
        &builder,
        jni_str!("setNegativeButton"),
        jni_sig!("(Ljava/lang/CharSequence;Ljava/util/concurrent/Executor;Landroid/content/DialogInterface$OnClickListener;)Landroid/hardware/biometrics/BiometricPrompt$Builder;"),
        &[
            JValue::Object(&cancel),
            JValue::Object(&executor),
            JValue::Object(&prompt.callback),
        ],
    )?;
    let dialog = env
        .call_method(
            &builder,
            jni_str!("build"),
            jni_sig!("()Landroid/hardware/biometrics/BiometricPrompt;"),
            &[],
        )?
        .l()?;
    let crypto = env.new_object(
        jni_str!("android/hardware/biometrics/BiometricPrompt$CryptoObject"),
        jni_sig!("(Ljavax/crypto/Cipher;)V"),
        &[JValue::Object(&prompt.cipher)],
    )?;
    env.call_method(
        &dialog,
        jni_str!("authenticate"),
        jni_sig!("(Landroid/hardware/biometrics/BiometricPrompt$CryptoObject;Landroid/os/CancellationSignal;Ljava/util/concurrent/Executor;Landroid/hardware/biometrics/BiometricPrompt$AuthenticationCallback;)V"),
        &[
            JValue::Object(&crypto),
            JValue::Object(&prompt.signal),
            JValue::Object(&executor),
            JValue::Object(&prompt.callback),
        ],
    )?;
    Ok(())
}

pub fn encrypt(id: &str, plaintext: Vec<u8>) -> Result<(), String> {
    let input = Zeroizing::new(plaintext);
    if input.is_empty() || input.len() > MAX_PROFILE {
        return Err("Taille du profil incorrecte.".into());
    }
    begin(Some(id), input, None, "Protéger le profil SSH").map(drop)
}

pub fn decrypt(id: &str, blob: &[u8]) -> Result<(), String> {
    let body = blob.strip_prefix(FORMAT).ok_or(OPEN_ERROR)?;
    if !(NONCE + TAG + 1..=NONCE + TAG + MAX_PROFILE).contains(&body.len()) {
        return Err(OPEN_ERROR.into());
    }
    let (nonce, input) = body.split_at(NONCE);
    begin(
        Some(id),
        Zeroizing::new(input.to_vec()),
        Some(nonce),
        "Déverrouiller le profil SSH",
    )
    .map(drop)
}

/// A non-clonable handle to one prompt. Dropping the pending UI operation
/// cancels its own Android prompt, never a later operation or a vault request.
#[must_use]
pub(crate) struct Action(Arc<Prompt>);

impl Drop for Action {
    fn drop(&mut self) {
        cancel_for(Some(&self.0));
    }
}

/// Bind the prompt to the exact session, operation and immutable arguments.
/// The title must be a short local label. Never put secrets in system UI.
pub(crate) fn start_action(title: &str, binding: &[u8]) -> Result<Action, String> {
    if title.trim().is_empty()
        || title.chars().count() > 96
        || title.chars().any(char::is_control)
        || binding.is_empty()
    {
        return Err(ACTION_ERROR.into());
    }
    let input = Zeroizing::new(approval::digest(binding).to_vec());
    begin(None, input, None, title).map(Action)
}

/// Call on return to the foreground. An expired or stale ticket always fails.
pub(crate) fn poll_action(ticket: &Action, binding: &[u8]) -> Option<Result<(), String>> {
    consume(Some(&ticket.0), Some(binding)).map(|result| result.map(drop))
}

fn begin(
    profile: Option<&str>,
    input: Zeroizing<Vec<u8>>,
    nonce: Option<&[u8]>,
    title: &str,
) -> Result<Arc<Prompt>, String> {
    let name = match profile {
        Some(id) => alias(id)?,
        None => ACTION_KEY.to_owned(),
    };
    let mut slot = request();
    if slot.is_some() {
        return Err("Une vérification biométrique est déjà en cours.".into());
    }
    let app = ACTIVITY.with_borrow(Clone::clone).ok_or(UNAVAILABLE)?;
    let encrypting = nonce.is_none();
    let mut created = false;
    let mut error = UNAVAILABLE;
    let prepared = with_activity(&app, |env, ctx| {
        if !available(env, ctx)? {
            return Ok(None);
        }
        error = if profile.is_none() {
            ACTION_ERROR
        } else if encrypting {
            SAVE_ERROR
        } else {
            KEY_ERROR
        };
        prepare(env, ctx, &name, nonce, &mut created)
    })
    .flatten();
    let Some(prompt) = prepared else {
        if created && let Some(id) = profile {
            let _ = remove_key(id);
        }
        return Err(error.into());
    };
    let prompt = Arc::new(prompt);
    *slot = Some(Request {
        approval: Approval::new(prompt.clone(), profile.is_none()),
        profile: profile.map(str::to_owned),
        input,
        encrypting,
    });
    drop(slot);
    let activity = app.clone();
    let ticket = prompt.clone();
    let title = title.to_owned();
    app.run_on_java_main_thread(Box::new(move || {
        if !request().as_ref().is_some_and(|job| {
            Arc::ptr_eq(&job.approval.prompt, &prompt) && !job.approval.expired()
        }) {
            return;
        }
        if with_activity(&activity, |env, ctx| show(env, ctx, &prompt, &title)).is_none()
            && let Some(job) = request().as_mut()
            && Arc::ptr_eq(&job.approval.prompt, &prompt)
        {
            job.reject(UNAVAILABLE);
        }
    }));
    Ok(ticket)
}

impl Request {
    fn reject(&mut self, error: &'static str) {
        self.input.zeroize();
        self.approval.complete(Err(error));
    }

    fn abort(&mut self) {
        self.input.zeroize();
        let _ = JavaVM::singleton().and_then(|vm| {
            vm.attach_current_thread(|env| -> JniResult<()> {
                env.call_method(
                    &self.approval.prompt.signal,
                    jni_str!("cancel"),
                    jni_sig!("()V"),
                    &[],
                )?;
                Ok(())
            })
        });
        if self.encrypting
            && let Some(id) = &self.profile
        {
            let _ = remove_key(id);
        }
    }
}

pub fn cancel() {
    cancel_for(None);
}

fn cancel_for(ticket: Option<&Arc<Prompt>>) {
    // Release the lock before cancellation can dispatch a terminal callback.
    let old = request().take_if(|job| job.approval.belongs_to(ticket));
    if let Some(mut job) = old {
        job.abort();
    }
}

/// Consume an approved operation once, off the Java main thread. The caller
/// takes ownership of the plaintext on successful decryption and must erase it.
pub fn poll() -> Option<Result<Vec<u8>, String>> {
    consume(None, None)
}

fn consume(
    ticket: Option<&Arc<Prompt>>,
    binding: Option<&[u8]>,
) -> Option<Result<Vec<u8>, String>> {
    let mut slot = request();
    let Some(job) = slot.as_mut().filter(|job| job.approval.belongs_to(ticket)) else {
        return ticket.map(|_| Err(CANCELLED.into()));
    };
    let approval = job.approval.take(&job.input, binding)?;
    let mut job = slot.take()?;
    drop(slot);
    let output = approval.and_then(|_| {
        JavaVM::singleton()
            .and_then(|vm| vm.attach_current_thread(|env| finish(env, &job)))
            .ok()
            .flatten()
            .ok_or(if ticket.is_some() {
                ACTION_ERROR
            } else if job.encrypting {
                SAVE_ERROR
            } else {
                OPEN_ERROR
            })
    });
    if ticket.is_some() && job.approval.expired() {
        job.abort();
        return Some(Err(TIMEOUT.into()));
    }
    if output.is_err() {
        job.abort();
    }
    Some(output.map_err(String::from))
}

fn wipe(env: &mut Env<'_>, bytes: &JObject<'_>) -> JniResult<()> {
    if env.exception_check() {
        env.exception_clear();
    }
    env.call_static_method(
        jni_str!("java/util/Arrays"),
        jni_str!("fill"),
        jni_sig!("([BB)V"),
        &[JValue::Object(bytes), JValue::Byte(0)],
    )?;
    Ok(())
}

fn finish(env: &mut Env<'_>, job: &Request) -> JniResult<Option<Vec<u8>>> {
    let cipher = &job.approval.prompt.cipher;
    let iv = env
        .call_method(cipher, jni_str!("getIV"), jni_sig!("()[B"), &[])?
        .l()?;
    let iv = env.convert_byte_array(env.cast_local::<JByteArray>(iv)?)?;
    if iv.len() != NONCE {
        return Ok(None);
    }
    let aad = if let Some(id) = &job.profile {
        env.byte_array_from_slice(format!("DockPilot/profile/v1/{id}").as_bytes())?
    } else {
        env.byte_array_from_slice(b"DockPilot/action/v1")?
    };
    env.call_method(
        cipher,
        jni_str!("updateAAD"),
        jni_sig!("([B)V"),
        &[JValue::Object(&aad)],
    )?;
    let input = env.byte_array_from_slice(&job.input)?;
    let result = env.call_method(
        cipher,
        jni_str!("doFinal"),
        jni_sig!("([B)[B"),
        &[JValue::Object(&input)],
    );
    if job.encrypting {
        wipe(env, &input)?;
    }
    let result = env.cast_local::<JByteArray>(result?.l()?)?;
    if !job.encrypting {
        // Keep the Rust copy guarded until the temporary Java plaintext has
        // been cleared, including when a JNI operation fails.
        let output = env.convert_byte_array(&result).map(Zeroizing::new);
        wipe(env, &result)?;
        let mut output = output?;
        if output.len() + TAG != job.input.len() {
            return Ok(None);
        }
        return Ok(Some(std::mem::take(&mut *output)));
    }
    let output = env.convert_byte_array(result)?;
    if output.len() != job.input.len() + TAG {
        return Ok(None);
    }
    if job.profile.is_none() {
        // Successful doFinal under an auth-per-use key is the proof. Neither
        // ciphertext nor an exportable bearer token leaves this device.
        return Ok(Some(Vec::new()));
    }
    Ok(Some([FORMAT, &iv, &output].concat()))
}

fn check_result(env: &mut Env<'_>, result: &JObject<'_>, prompt: &Prompt) -> JniResult<bool> {
    let kind = env
        .call_method(
            result,
            jni_str!("getAuthenticationType"),
            jni_sig!("()I"),
            &[],
        )?
        .i()?;
    if kind != 2 {
        // AUTHENTICATION_RESULT_TYPE_BIOMETRIC
        return Ok(false);
    }
    let crypto = env
        .call_method(
            result,
            jni_str!("getCryptoObject"),
            jni_sig!("()Landroid/hardware/biometrics/BiometricPrompt$CryptoObject;"),
            &[],
        )?
        .l()?;
    if crypto.is_null() {
        return Ok(false);
    }
    let cipher = env
        .call_method(
            &crypto,
            jni_str!("getCipher"),
            jni_sig!("()Ljavax/crypto/Cipher;"),
            &[],
        )?
        .l()?;
    env.is_same_object(&cipher, &prompt.cipher)
}

fn terminal(
    mut raw: EnvUnowned<'_>,
    callback: JObject<'_>,
    outcome: Result<JObject<'_>, &'static str>,
) {
    raw.with_env(|env| -> JniResult<()> {
        let mut slot = request();
        if let Some(job) = slot.as_mut()
            && job.approval.pending()
            && env.is_same_object(&callback, &job.approval.prompt.callback)?
        {
            match outcome {
                Err(message) => job.reject(message),
                Ok(result) => {
                    if check_result(env, &result, &job.approval.prompt).unwrap_or(false) {
                        job.approval.complete(Ok(()));
                    } else {
                        env.exception_clear();
                        job.reject(UNAVAILABLE);
                    }
                }
            }
        }
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_corbetq_dockpilot_BiometricCallback_onAuthenticationSucceeded<
    'a,
>(
    raw: EnvUnowned<'a>,
    callback: JObject<'a>,
    result: JObject<'a>,
) {
    terminal(raw, callback, Ok(result));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_corbetq_dockpilot_BiometricCallback_onAuthenticationError<'a>(
    raw: EnvUnowned<'a>,
    callback: JObject<'a>,
    code: i32,
    _detail: JObject<'a>,
) {
    let message = match code {
        5 | 10 | 13 => CANCELLED,
        3 => TIMEOUT,
        7 | 9 => "Biométrie verrouillée. Déverrouillez votre appareil et réessayez plus tard.",
        _ => UNAVAILABLE,
    };
    terminal(raw, callback, Err(message));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_corbetq_dockpilot_BiometricCallback_onClick<'a>(
    raw: EnvUnowned<'a>,
    callback: JObject<'a>,
    _dialog: JObject<'a>,
    _button: i32,
) {
    terminal(raw, callback, Err(CANCELLED));
}
