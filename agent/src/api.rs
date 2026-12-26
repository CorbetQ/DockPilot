//! The TLS listener runs as dockpilot-api. It can only speak to a separate
//! systemd-activated --api-observe process, never to the SSH dispatcher.
mod auth;
use anyhow::{Context, Result, bail, ensure};
use auth::{Auth, AuthError};
use dockpilot_api::{self as wire, Reply, Request};
use rustls::{
    ServerConfig, ServerConnection,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::os::unix::{
    fs::{MetadataExt, OpenOptionsExt},
    net::UnixStream,
};
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::{fs, time::Duration};
use zeroize::{Zeroize, Zeroizing};

const STATE: &str = "/var/lib/dockpilot-api";
const SOCKET: &str = "/run/dockpilot-api-observer.sock";

fn address(input: &str) -> Result<SocketAddr> {
    let addr = input
        .parse::<SocketAddr>()
        .context("Adresse IP et port API requis.")?;
    ensure!(
        (1024..=65535).contains(&addr.port())
            && match addr.ip() {
                IpAddr::V4(ip) =>
                    ip.is_loopback() || ip.is_private() || u32::from(ip) >> 22 == 0x191,
                IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
            },
        "Choisissez une IP du LAN, du VPN privé ou de la boucle locale et un port supérieur à 1023."
    );
    Ok(addr)
}

fn identity(dir: &Path, file: &str) -> Result<Vec<u8>> {
    let path = dir.join(file);
    let handle = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let meta = handle.metadata()?;
    ensure!(
        meta.is_file()
            && meta.len() <= 16384
            && meta.nlink() == 1
            && meta.uid() == dir.metadata()?.uid()
            && meta.mode() & 0o077 == 0,
        "Identité API non protégée."
    );
    let mut out = Vec::new();
    handle.take(16384).read_to_end(&mut out)?;
    Ok(out)
}

fn init(dir: &Path) -> Result<Zeroizing<String>> {
    // Fail closed on partial installations. Never silently rotate an existing pin.
    let meta = dir.symlink_metadata()?;
    ensure!(
        meta.is_dir()
            && dir.canonicalize()? == dir
            && meta.mode() & 0o077 == 0
            && !dir.join("auth.json").try_exists()?,
        "Répertoire API non privé ou déjà initialisé."
    );
    let pair = rcgen::generate_simple_self_signed(vec![wire::TLS_NAME.into()])?;
    let key = Zeroizing::new(pair.signing_key.serialize_der());
    for (name, data) in [
        ("key.der", key.as_slice()),
        ("cert.der", pair.cert.der().as_ref()),
    ] {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join(name))?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    Auth::initialize(dir)
}

fn tls_config(dir: &Path) -> Result<ServerConfig> {
    let cert = CertificateDer::from(identity(dir, "cert.der")?);
    let key = PrivatePkcs8KeyDer::from(identity(dir, "key.der")?);
    Ok(
        ServerConfig::builder_with_provider(Arc::new(wire::provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key.into())?,
    )
}

pub(super) fn cli(cmd: &str) -> Result<()> {
    let dir = Path::new(STATE);
    let addr = || {
        address(
            &std::env::args()
                .nth(2)
                .context("Adresse IP et port manquants.")?,
        )
    };
    match cmd {
        "api-install" => {
            install(addr()?, &mut std::io::stdout())?;
        }
        "api-init" | "api-info" => {
            let password = if cmd == "api-init" {
                Some(init(dir)?)
            } else {
                None
            };
            let pin = wire::fingerprint(&identity(dir, "cert.der")?);
            #[derive(serde::Serialize)]
            struct Info<'a> {
                user: &'static str,
                pin: String,
                password: Option<&'a str>,
            }
            serde_json::to_writer(
                std::io::stdout(),
                &Info {
                    user: "admin",
                    pin,
                    password: password.as_ref().map(|s| s.as_str()),
                },
            )?;
            println!();
        }
        "api-serve" => {
            let auth = Arc::new(Mutex::new(Auth::load(dir)?));
            let tls = Arc::new(tls_config(dir)?);
            let listener = TcpListener::bind(addr()?)?;
            let count = Arc::new(AtomicUsize::new(0));
            struct Permit(Arc<AtomicUsize>);
            impl Drop for Permit {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::Relaxed);
                }
            }
            for client in listener.incoming() {
                let client = client?;
                if count.load(Ordering::Relaxed) >= 10 {
                    continue;
                }
                count.fetch_add(1, Ordering::Relaxed);
                let permit = Permit(count.clone());
                let (tls, auth) = (tls.clone(), auth.clone());
                std::thread::Builder::new().spawn(move || {
                    let _permit = permit;
                    if let Ok(conn) = ServerConnection::new(tls) {
                        let _ = wire::serve(client, conn, |req| dispatch(&auth, req, observe));
                    }
                })?;
            }
        }
        _ => bail!("Commande API inconnue."),
    }
    Ok(())
}

pub(super) fn provision(payload: &Value) -> Result<Value> {
    let addr = address(
        payload["address"]
            .as_str()
            .context("Adresse API requise.")?,
    )?;
    let mut out = Zeroizing::new(Vec::new());
    install(addr, &mut *out)?;
    let mut value: Value = serde_json::from_slice(&out)
        .context("Service installé. Vérifiez son identité sur le serveur.")?;
    value["address"] = json!(addr);
    Ok(value)
}
fn install(addr: SocketAddr, out: &mut impl Write) -> Result<()> {
    use std::process::{Command, Stdio};
    // SAFETY: geteuid has no preconditions.
    ensure!(
        unsafe { libc::geteuid() } == 0,
        "L’installation requiert les droits root."
    );
    let mut child = Command::new("/bin/sh")
        .args(["-eu", "-s", "--"])
        .arg(format!("/proc/{}/exe", std::process::id()))
        .arg(addr.to_string())
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().context("Installation indisponible.")?;
    input.write_all(include_bytes!("api/setup/install.sh"))?;
    drop(input);
    let result = child.wait_with_output()?;
    let data = Zeroizing::new(result.stdout);
    ensure!(
        result.status.success(),
        "Installation API incomplète. Consultez le guide du serveur."
    );
    out.write_all(&data)?;
    Ok(())
}

// The socket accepts exactly one JSON request per connection. It cannot
// select a command, transport, executable, user or arbitrary filesystem path.
fn observe(q: &wire::Query) -> Result<Vec<u8>> {
    let mut conn = UnixStream::connect(SOCKET)?;
    conn.set_write_timeout(Some(Duration::from_secs(3)))?;
    conn.set_read_timeout(Some(Duration::from_secs(120)))?;
    serde_json::to_writer(&conn, &json!({"op":q.op,"payload":q.payload}))?;
    conn.shutdown(std::net::Shutdown::Write)?;
    let mut bytes = Vec::new();
    (&mut conn)
        .take(wire::MAX_RESPONSE as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= wire::MAX_RESPONSE
            && serde_json::from_slice::<Value>(&bytes)?
                .get("value")
                .is_some(),
        "Observation indisponible."
    );
    Ok(bytes)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    user: String,
    password: String,
    #[serde(default)]
    new_password: Option<String>,
}
impl Drop for Login {
    fn drop(&mut self) {
        self.password.zeroize();
        self.new_password.zeroize();
    }
}

fn status(code: u16) -> Reply {
    (code, Zeroizing::new(b"{}".to_vec()))
}
fn denied(error: AuthError) -> Reply {
    status(match error {
        AuthError::ChangeRequired => 409,
        AuthError::Denied => 401,
        AuthError::RateLimited => 429,
        AuthError::WeakPassword => 400,
        AuthError::Internal => 503,
    })
}
fn dispatch(
    auth: &Mutex<Auth>,
    r: Request<'_>,
    read: impl FnOnce(&wire::Query) -> Result<Vec<u8>>,
) -> Reply {
    match r.path {
        "/v1/login" | "/v1/password" => {
            let Ok(credentials) = serde_json::from_slice::<Login>(r.body) else {
                return status(400);
            };
            let Ok(mut auth) = auth.lock() else {
                return status(503);
            };
            let Login {
                user,
                password,
                new_password,
            } = &credentials;
            if r.path == "/v1/password" {
                let Some(new) = new_password else {
                    return status(400);
                };
                return auth
                    .change(user, password, new)
                    .map_or_else(denied, |()| status(200));
            }
            if new_password.is_some() {
                return status(400);
            }
            auth.login(user, password).map_or_else(denied, |token| {
                // Generated tokens are hex, never copy them to logs or error values.
                (
                    200,
                    Zeroizing::new(format!("{{\"token\":\"{}\"}}", token.as_str()).into_bytes()),
                )
            })
        }
        "/v1/read" | "/v1/logout" => {
            let Some(token) = r.token else {
                return status(401);
            };
            let Ok(mut auth) = auth.lock() else {
                return status(503);
            };
            if !auth.valid(token) {
                return status(401);
            }
            if r.path == "/v1/logout" {
                auth.logout(token);
                return status(200);
            }
            drop(auth);
            let Ok(q) = serde_json::from_slice::<wire::Query>(r.body) else {
                return status(400);
            };
            if !wire::allows(&q.op, &q.payload) {
                return status(403);
            }
            read(&q).map_or_else(|_| status(503), |data| (200, Zeroizing::new(data)))
        }
        _ => status(404),
    }
}
#[cfg(test)]
mod tests;
