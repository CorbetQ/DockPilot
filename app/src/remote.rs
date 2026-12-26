//! One authenticated SSH transport, with separate channels for each request,
//! the interactive terminal and the lifetime of the temporary Linux agent.
pub(crate) mod api;
mod elevation;
mod files;
pub(crate) use files::redact;
mod privileges;
use privileges::Access;
pub(super) use privileges::EXPIRED;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, anyhow, bail, ensure};
use elevation::{Elevation, Input, Session};
use russh::{
    Channel, ChannelMsg, ChannelWriteHalf, Disconnect, client,
    keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tempfile::NamedTempFile;
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::Mutex,
    task::{self, JoinHandle},
    time::timeout,
};
use zeroize::Zeroizing;

#[cfg(not(target_os = "android"))]
use std::env;
const MIB: usize = 1024 * 1024;
const DOCKER: &str = "docker --host unix:///var/run/docker.sock";
const MISMATCH: &str = "Empreinte SSH modifiée. Connexion bloquée. Vérifiez la clé sur la console du serveur avant de choisir Profils puis Réassocier.";
type SshChannel = Channel<client::Msg>;
type Emit = Arc<dyn Fn(Option<Vec<u8>>) + Send + Sync>;

#[derive(Clone, Serialize, Deserialize)]
struct Profile {
    #[serde(default)]
    name: String,
    host: IpAddr,
    port: u16,
    user: String,
    #[serde(default)]
    access: super::access::Mode,
    #[serde(default)]
    by_key: bool,
    #[serde(default)]
    separate_password: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Settings {
    trusted: BTreeMap<String, String>,
    last: Option<Profile>,
    #[serde(default)]
    profiles: Vec<Profile>,
}

fn settings_path() -> Result<PathBuf> {
    #[cfg(target_os = "android")]
    let dir = crate::android::data_dir().context("Dossier privé inaccessible.")?;
    #[cfg(not(target_os = "android"))]
    let dir = env::var_os("APPDATA")
        .or_else(|| env::var_os("XDG_CONFIG_HOME"))
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|v| PathBuf::from(v).join(".config")))
        .context("Dossier de configuration introuvable.")?;
    Ok(dir.join("DockPilot").join("servers.json"))
}

fn settings(path: &Path) -> Result<Settings> {
    match fs::read(path) {
        Ok(data) => serde_json::from_slice(&data)
            .context("Empreintes SSH illisibles. Vérifiez servers.json."),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(_) => bail!("Lecture du profil SSH impossible."),
    }
}

pub fn profile() -> Value {
    settings_path()
        .and_then(|path| settings(&path))
        .ok()
        .and_then(|config| config.last)
        .map(|p| json!(p))
        .unwrap_or(Value::Null)
}

pub(super) fn profiles() -> Result<Vec<Value>> {
    Ok(list_profiles(settings(&settings_path()?)?))
}

fn list_profiles(mut conf: Settings) -> Vec<Value> {
    if conf.profiles.is_empty()
        && let Some(last) = conf.last.take()
    {
        conf.profiles.push(last);
    }
    let mut list = Vec::new();
    for p in &conf.profiles {
        let mut v = json!(p);
        v["trusted"] = json!(conf.trusted.get(&format!("[{}]:{}", p.host, p.port)));
        list.push(v);
    }
    // Older versions remembered only one account but pinned all hosts. A
    // removed profile should not strand a user with an inaccessible stale pin.
    for (endpoint, pin) in conf.trusted {
        let Some((host, port)) = endpoint.strip_prefix('[').and_then(|v| v.split_once("]:")) else {
            continue;
        };
        let (Ok(host), Ok(port)) = (host.parse::<IpAddr>(), port.parse::<u16>()) else {
            continue;
        };
        if !conf
            .profiles
            .iter()
            .any(|p| p.host == host && p.port == port)
        {
            list.push(
                json!({"host":host,"port":port,"user":"dockpilot-view","access":"Observe",
                "by_key":true,"trusted":pin,"trustOnly":true}),
            );
        }
    }
    list
}

fn remember(
    path: &Path,
    profile: Profile,
    fingerprint: &str,
    replaced: Option<&str>,
) -> Result<()> {
    let mut config = settings(path)?;
    let address = SocketAddr::new(profile.host, profile.port);
    let key = format!("[{}]:{}", address.ip(), address.port());
    if let Some(old) = replaced {
        ensure!(
            config.trusted.get(&key).map(String::as_str) == Some(old),
            MISMATCH
        );
        config.trusted.insert(key, fingerprint.to_owned());
    } else {
        let saved = config
            .trusted
            .entry(key)
            .or_insert_with(|| fingerprint.to_owned());
        ensure!(saved == fingerprint, MISMATCH);
    }
    // Upgrade v1 settings on the first successful login. Only account metadata
    // and the host pin go to disk. A profile name never selects a trust anchor.
    if config.profiles.is_empty()
        && let Some(last) = config.last.take()
    {
        config.profiles.push(last);
    }
    config.profiles.retain(|p| {
        (p.host, p.port, &p.user, p.access)
            != (profile.host, profile.port, &profile.user, profile.access)
    });
    config.profiles.insert(0, profile.clone());
    config.last = Some(profile);
    persist(path, &config)
}

pub(super) fn remove_profile(profile: &Value) -> Result<()> {
    let path = settings_path()?;
    let mut config = settings(&path)?;
    let removed: Profile = serde_json::from_value(profile.clone())?;
    let keep = |p: &Profile| {
        (p.host, p.port, &p.user, p.access)
            != (removed.host, removed.port, &removed.user, removed.access)
    };
    config.profiles.retain(keep);
    if config.last.as_ref().is_some_and(|p| !keep(p)) {
        config.last = config.profiles.first().cloned();
    }
    persist(&path, &config)
}

fn persist(path: &Path, config: &Settings) -> Result<()> {
    let dir = path.parent().context("Dossier de profil incorrect.")?;
    fs::create_dir_all(dir)?;
    let tmp = NamedTempFile::new_in(dir)?;
    serde_json::to_writer(tmp.as_file(), &config)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

struct HostCheck {
    expected: Option<String>,
    verify: Option<Box<dyn FnOnce(String) -> bool + Send>>,
    checked: Arc<OnceLock<Result<String, &'static str>>>,
}

impl client::Handler for HostCheck {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let digest = key.public_key().fingerprint(HashAlg::Sha256).to_string();
        let decision = if let Some(saved) = &self.expected {
            if saved == &digest {
                Ok(digest)
            } else {
                Err(MISMATCH)
            }
        } else if let Some(verify) = self.verify.take() {
            let shown = digest.clone();
            if task::spawn_blocking(move || verify(shown))
                .await
                .unwrap_or(false)
            {
                Ok(digest)
            } else {
                Err("Empreinte SSH non approuvée.")
            }
        } else {
            Err(MISMATCH)
        };
        let approved = decision.is_ok();
        let _ = self.checked.set(decision);
        Ok(approved)
    }
}

fn text<'a>(p: &'a Value, key: &str) -> Result<&'a str> {
    p[key].as_str().context("Paramètre manquant ou invalide.")
}

async fn login(
    mut p: Value,
    verify: impl FnOnce(String) -> bool + Send + 'static,
    path: &Path,
) -> Result<Session> {
    let secret = |p: &mut Value, field: &str| match p.get_mut(field).map(Value::take) {
        Some(Value::String(value)) => Zeroizing::new(value),
        _ => Zeroizing::default(),
    };
    let password = secret(&mut p, "password");
    let key_input = secret(&mut p, "keyPath");
    let elevation = Elevation::take(&mut p)?;
    let host: IpAddr = text(&p, "host")?.parse().context("Adresse IP invalide.")?;
    let port = p["port"]
        .as_u64()
        .filter(|v| (1..=65535).contains(v))
        .context("Port SSH invalide.")? as u16;
    let user = text(&p, "user")?;
    ensure!(
        !user.is_empty()
            && user.len() <= 64
            && user
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        "Identifiant SSH invalide."
    );

    let key = match text(&p, "method")? {
        "password" if !password.is_empty() => None,
        "key" => {
            let phrase = (!password.is_empty()).then(|| password.clone());
            let key = task::spawn_blocking(move || {
                #[cfg(target_os = "android")]
                {
                    ensure!(key_input.len() <= MIB, "Clé SSH trop volumineuse.");
                    russh::keys::decode_secret_key(&key_input, phrase.as_ref().map(|s| s.as_str()))
                        .map_err(|_| anyhow!("Clé SSH illisible ou phrase secrète incorrecte."))
                }
                #[cfg(not(target_os = "android"))]
                {
                    let file = PathBuf::from(key_input.as_str());
                    let info = fs::metadata(&file).context("Clé privée SSH inaccessible.")?;
                    ensure!(
                        info.is_file() && info.len() <= MIB as u64,
                        "Fichier de clé SSH invalide."
                    );
                    russh::keys::load_secret_key(file, phrase.as_ref().map(|s| s.as_str()))
                        .map_err(|_| anyhow!("Clé SSH illisible ou phrase secrète incorrecte."))
                }
            })
            .await??;
            Some(key)
        }
        _ => bail!("Indiquez un mot de passe ou une clé privée SSH."),
    };
    let checked = Arc::new(OnceLock::new());
    let expected = settings(path)?.trusted.remove(&format!("[{host}]:{port}"));
    // A biometric reconnect must never fall back to a first-use trust dialog.
    if let Some(pin) = p.get("pin") {
        ensure!(
            pin.is_string() && expected.as_deref() == pin.as_str(),
            MISMATCH
        );
    }
    let replaced = if let Some(key) = p.get("rotation") {
        ensure!(p.get("pin").is_none(), MISMATCH);
        let old = text(key, "old")?;
        let new = text(key, "new")?;
        ensure!(
            expected.as_deref() == Some(old) && old != new && new.starts_with("SHA256:"),
            MISMATCH
        );
        Some(old)
    } else {
        None
    };
    // The operator enters the independently obtained *new* key. Never send
    // credentials on a mismatch, even while the rotation dialog is armed.
    let expected = if replaced.is_some() {
        Some(text(&p["rotation"], "new")?.to_owned())
    } else {
        expected
    };
    let access: super::access::Mode =
        serde_json::from_value(p["access"].clone()).unwrap_or_default();
    let observer = access == super::access::Mode::Observe;
    ensure!(
        !observer || (user != "root" && elevation.is_none()),
        "La lecture seule exige un compte dédié sans droits Docker ou root."
    );
    let handler = HostCheck {
        expected,
        verify: Some(Box::new(verify)),
        checked: checked.clone(),
    };
    let mut config = client::Config::default();
    config.keepalive_interval = Some(Duration::from_secs(15));
    config.keepalive_max = 3;
    let socket = timeout(Duration::from_secs(15), TcpStream::connect((host, port)))
        .await
        .context("Le délai de connexion SSH est dépassé.")?
        .context("Connexion SSH impossible. Vérifiez l’adresse, le port et le réseau.")?;
    let mut session = timeout(
        Duration::from_secs(120),
        client::connect_stream(Arc::new(config), socket, handler),
    )
    .await
    .context("Délai de vérification du serveur dépassé.")?
    .map_err(|_| match checked.get() {
        Some(Err(message)) => anyhow!(*message),
        _ => anyhow!("Négociation SSH impossible. Vérifiez le service SSH."),
    })?;
    let Some(Ok(fingerprint)) = checked.get() else {
        bail!("Identité du serveur non vérifiée.")
    };
    let auth = timeout(Duration::from_secs(30), async {
        if let Some(key) = key {
            let alg = session.best_supported_rsa_hash().await?.flatten();
            session
                .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), alg))
                .await
        } else {
            session.authenticate_password(user, password.as_str()).await
        }
    })
    .await
    .context("Délai d’authentification SSH dépassé.")?
    .context("Authentification SSH interrompue.")?;
    ensure!(
        auth.success(),
        "Authentification SSH refusée. Vérifiez le compte et le mode de connexion."
    );
    remember(
        path,
        Profile {
            name: p["name"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(40)
                .collect(),
            host,
            port,
            user: user.to_owned(),
            access,
            by_key: p["method"] == "key",
            separate_password: p["separate_password"] == true,
        },
        fingerprint,
        replaced,
    )
    .context("Enregistrement du profil SSH impossible.")?;
    Ok(Session::new(
        session,
        elevation,
        fingerprint.clone(),
        user.to_owned(),
        observer,
    ))
}

// Ignore stderr: it can contain credentials, environment variables or YAML.
// The exit status is mandatory even if stdout looks complete after a disconnect.
async fn stream(
    ssh: &Session,
    cmd: &str,
    input: Vec<u8>,
    limit: u64,
    seconds: u64,
    output: &mut (impl AsyncWrite + Unpin),
) -> Result<()> {
    let mut ch = ssh.open(cmd, Input::Stream(input.len())).await?;
    let result = timeout(Duration::from_secs(seconds), async {
        if !input.is_empty() {
            ch.data_bytes(input).await?;
        }
        if !ssh.raw_stream {
            ch.eof().await?;
        }
        let mut size = 0u64;
        let mut status = None;
        while let Some(message) = ch.wait().await {
            match message {
                ChannelMsg::Data { data } => {
                    size += data.len() as u64;
                    ensure!(
                        size <= limit,
                        "Limite de transfert dépassée ({} Kio).",
                        limit / 1024
                    );
                    output.write_all(&data).await?;
                }
                ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                ChannelMsg::Failure | ChannelMsg::ExitSignal { .. } => {
                    bail!("Commande SSH interrompue.")
                }
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        match status {
            Some(0) => Ok(()),
            Some(44) => bail!("Chemin inexistant, protégé ou lien symbolique."),
            Some(code) => bail!("La commande distante a échoué (code {code})."),
            None => bail!("Canal SSH interrompu. Vérifiez l’état avant de réessayer."),
        }
    })
    .await;
    if !matches!(result, Ok(Ok(()))) {
        let _ = timeout(Duration::from_secs(2), ch.close()).await;
    }
    result.context("Délai dépassé. Vérifiez l’état du serveur avant de réessayer.")?
}

async fn run(
    ssh: &Session,
    cmd: &str,
    input: Vec<u8>,
    cap: usize,
    seconds: u64,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    stream(ssh, cmd, input, cap as u64, seconds, &mut out).await?;
    Ok(out)
}

// The guard runs for exactly one SSH session. Closing its stdin also triggers
// cleanup on an unexpected transport loss once sshd detects the disconnect.
const GUARD: &str = r#"set -eu
cd "$HOME"
umask 077
dir=$(mktemp -d .dockpilot-XXXXXXXXXXXX)
trap 'rm -f -- "$dir/agent"; rmdir -- "$dir"' EXIT
trap 'exit 1' HUP TERM INT
printf '%s\n' "$dir"
IFS= read -r _ || :"#;

fn checked_dir(value: &str) -> Result<&str> {
    let suffix = value
        .strip_prefix(".dockpilot-")
        .context("Dossier temporaire SSH incorrect.")?;
    ensure!(
        suffix.len() == 12 && suffix.bytes().all(|b| b.is_ascii_alphanumeric()),
        "Dossier temporaire SSH incorrect."
    );
    Ok(value)
}

async fn start_guard(ssh: &Session) -> Result<(SshChannel, String)> {
    let mut guard = ssh.open(GUARD, Input::Guard).await?;
    let mut name = Vec::new();
    while let Some(message) = guard.wait().await {
        match message {
            ChannelMsg::Data { data } => {
                name.extend_from_slice(&data);
                ensure!(name.len() < 128, "Dossier temporaire incorrect.");
                if name.ends_with(b"\n") {
                    let dir = checked_dir(std::str::from_utf8(&name)?.trim_end())?;
                    return Ok((guard, dir.to_owned()));
                }
            }
            ChannelMsg::Failure | ChannelMsg::Close | ChannelMsg::ExitStatus { .. } => break,
            _ => {}
        }
    }
    bail!("Création du dossier temporaire impossible.")
}

async fn stop_guard(mut guard: SshChannel) {
    let _ = timeout(Duration::from_secs(4), async {
        let _ = guard.data_bytes("close\n").await;
        let _ = guard.eof().await;
        while let Some(msg) = guard.wait().await {
            if matches!(msg, ChannelMsg::Close) {
                break;
            }
        }
    })
    .await;
    let _ = timeout(Duration::from_secs(1), guard.close()).await;
}

async fn deploy(
    ssh: Session,
    #[cfg(any(test, not(target_os = "android")))] agents: &Path,
) -> Result<SshRemote> {
    if ssh.observer {
        // The observer never uploads code or invokes a general-purpose shell.
        // An SSH ForceCommand can bind the account to this exact operation.
        const OBSERVER: &str = "exec /usr/bin/sudo -n -- /usr/local/sbin/dockpilot-observer";
        let handshake=run(&ssh,OBSERVER,br#"{"op":"observerHello"}"#.to_vec(),4096,15)
            .await.context("Lecture indisponible. Installez la commande DockPilot pour un compte d’observation dédié et vérifiez ses droits.")?;
        let hello: Value = serde_json::from_slice(&handshake)
            .context("Réponse de la commande de lecture invalide.")?;
        ensure!(
            hello["value"]["role"] == "observer" && hello["value"]["protocol"] == 1,
            "Agent de lecture incompatible. Vérifiez l’installation serveur."
        );
        return Ok(SshRemote {
            ssh,
            agent: OBSERVER.into(),
            guard: Mutex::new(None),
            terminal: Mutex::new(None),
            closed: AtomicBool::new(false),
            access: Access::new(true),
        });
    }
    let check =
        format!("{DOCKER} version --format '{{{{.Server.Version}}}}' >/dev/null && uname -m");
    let arch = run(&ssh, &check, vec![], 128, 15).await.map_err(|err| {
        if ssh.rejected() { err } else {
            err.context("SSH connecté, mais Docker est inaccessible. Vérifiez le moteur et les droits du compte.")
        }
    })?;
    let arch = match std::str::from_utf8(&arch)?.trim() {
        "x86_64" | "amd64" => "x86_64",
        "aarch64" | "arm64" => "aarch64",
        _ => bail!("Le serveur doit être sous Linux x86_64 ou ARM64."),
    };
    #[cfg(all(target_os = "android", not(test)))]
    let binary = crate::android::agent(arch)?;
    #[cfg(any(test, not(target_os = "android")))]
    let binary = {
        let file = agents.join(format!("dockpilot-agent-{arch}"));
        tokio::fs::read(file).await.context(
            "Auxiliaire Linux absent. Extrayez tout le ZIP, y compris le dossier agents.",
        )?
    };
    ensure!(!binary.is_empty(), "Auxiliaire Linux vide.");
    #[cfg(windows)]
    crate::integrity::verify(arch, &binary)?;
    let (guard, dir) = timeout(Duration::from_secs(15), start_guard(&ssh))
        .await?
        .context(
            "Impossible de créer un dossier privé temporaire dans le répertoire personnel SSH.",
        )?;
    let upload = format!(
        r#"set -euC
cd "$HOME"
umask 077
cat > {dir}/agent
test "$(wc -c < {dir}/agent)" -eq {}
chmod 700 {dir}/agent
test -x {dir}/agent"#,
        binary.len()
    );
    if let Err(e) = run(&ssh, &upload, binary, 1024, 180).await {
        stop_guard(guard).await;
        return Err(e.context("Transfert de l’auxiliaire impossible. Vérifiez les droits et l’espace disponible dans le répertoire personnel SSH."));
    }
    Ok(SshRemote {
        ssh,
        agent: format!(r#"cd "$HOME" && exec ./{dir}/agent"#),
        guard: Mutex::new(Some(guard)),
        terminal: Mutex::new(None),
        closed: AtomicBool::new(false),
        access: Access::new(false),
    })
}

pub async fn connect(
    p: Value,
    verify: impl FnOnce(String) -> bool + Send + 'static,
) -> Result<Remote> {
    let session = login(p, verify, &settings_path()?).await?;
    #[cfg(all(target_os = "android", not(test)))]
    return deploy(session).await.map(|r| Remote::Ssh(Box::new(r)));
    #[cfg(any(test, not(target_os = "android")))]
    {
        let exe = std::env::current_exe()?;
        let agents = exe
            .parent()
            .context("Dossier de l’application introuvable.")?
            .join("agents");
        deploy(session, &agents)
            .await
            .map(|r| Remote::Ssh(Box::new(r)))
    }
}

pub enum Remote {
    Ssh(Box<SshRemote>),
    Api(Arc<api::Client>),
}
pub struct SshRemote {
    ssh: Session,
    agent: String,
    guard: Mutex<Option<SshChannel>>,
    terminal: Mutex<Option<Terminal>>,
    closed: AtomicBool,
    access: Access,
}

struct Terminal {
    writer: ChannelWriteHalf<client::Msg>,
    reader: JoinHandle<()>,
}
impl Drop for Terminal {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

fn dimensions(p: &Value) -> Result<(u32, u32)> {
    let dim = |key: &str| {
        p[key]
            .as_u64()
            .filter(|n| (1..=2000).contains(n))
            .map(|n| n as u32)
            .context("Dimensions du terminal invalides.")
    };
    Ok((dim("cols")?, dim("rows")?))
}

impl SshRemote {
    #[cfg(test)]
    pub fn fingerprint(&self) -> &str {
        &self.ssh.fingerprint
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire) || self.ssh.client.is_closed()
    }

    pub async fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = timeout(
            Duration::from_secs(2),
            self.terminal("terminalClose", &Value::Null, Arc::new(|_| {})),
        )
        .await;
        if let Some(guard) = self.guard.lock().await.take() {
            stop_guard(guard).await;
        }
        self.ssh.forget().await;
        let _ = self
            .ssh
            .client
            .disconnect(Disconnect::ByApplication, "", "fr")
            .await;
    }

    async fn terminal(&self, op: &str, p: &Value, emit: Emit) -> Result<()> {
        let mut active = self.terminal.lock().await;
        if matches!(op, "terminalOpen" | "terminalClose") {
            if let Some(old) = active.take() {
                old.reader.abort();
                let _ = old.writer.close().await;
            }
            if op == "terminalClose" {
                return Ok(());
            }
            let id = files::container(p)?;
            let (cols, rows) = dimensions(p)?;
            let channel = self
                .ssh
                .open(
                    &format!("{DOCKER} exec -it {id} /bin/sh"),
                    Input::Terminal(cols, rows),
                )
                .await?;
            let (mut input, writer) = channel.split();
            let reader = tokio::spawn(async move {
                while let Some(msg) = input.wait().await {
                    match msg {
                        ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                            emit(Some(data.to_vec()))
                        }
                        ChannelMsg::Failure | ChannelMsg::Close => break,
                        _ => {}
                    }
                }
                emit(None)
            });
            *active = Some(Terminal { reader, writer });
        } else {
            let term = active
                .as_ref()
                .filter(|t| !t.reader.is_finished())
                .context("Terminal déconnecté.")?;
            match op {
                "terminalWrite" => {
                    let data = text(p, "data")?;
                    ensure!(data.len() <= MIB, "Entrée de terminal trop longue.");
                    term.writer.data(data.as_bytes()).await?;
                }
                "terminalResize" => {
                    let (cols, rows) = dimensions(p)?;
                    term.writer.window_change(cols, rows, 0, 0).await?;
                }
                _ => bail!("Action de terminal inconnue."),
            }
        }
        Ok(())
    }

    pub async fn call(&self, op: &str, p: Value, emit: Emit) -> Result<Value> {
        ensure!(!self.is_closed(), "Session SSH fermée.");
        let _request = self.access.authorize(op, &p)?;
        match op {
            "logs" | "files" | "preview" | "download" => files::service(&self.ssh, op, &p).await,
            "terminalOpen" | "terminalClose" | "terminalWrite" | "terminalResize" => {
                timeout(Duration::from_secs(20), self.terminal(op, &p, emit))
                    .await
                    .context("Terminal sans réponse.")??;
                Ok(Value::Null)
            }
            "inventory" | "config" | "storage" | "action" | "recreate" | "composeRead"
            | "composeApply" | "composeMigrate" | "history" | "live" | "collector"
            | "checkUpdates" | "alertSnapshot" | "updateContainer" | "sshRootStatus"
            | "sshRootSet" | "apiInstall" | "operations" | "incidents" | "recovery" => {
                let seconds = match op {
                    "composeApply" if p["action"] == "update" => 6 * 3600,
                    "composeApply" | "recreate" => 900,
                    "composeMigrate" if p["action"] == "preview" => 360,
                    "composeMigrate" | "updateContainer" | "recovery" => 6 * 3600,
                    "checkUpdates" => 110,
                    "sshRootSet" => 150,
                    "live" | "alertSnapshot" => 20,
                    _ => 120,
                };
                let input =
                    serde_json::to_vec(&json!({"op":op,"payload":p,"initialUser":self.ssh.user}))?;
                ensure!(input.len() <= 16 * MIB, "Requête trop volumineuse.");
                let result = run(&self.ssh, &self.agent, input, 32 * MIB, seconds).await?;
                let mut response: Value =
                    serde_json::from_slice(&result).context("Réponse de l’auxiliaire invalide.")?;
                if let Some(message) = response["error"].as_str() {
                    bail!("{}", files::redact(message));
                }
                Ok(response
                    .get_mut("value")
                    .context("Réponse de l’auxiliaire incomplète.")?
                    .take())
            }
            _ => bail!("Action inconnue."),
        }
    }
}
