//! Elevate each SSH channel separately. The user must already be authorized.
//! Only authenticate once the expected privileged prompt has arrived. Do not send
//! the request body until a root-only shell has acknowledged the privilege check.
use super::{HostCheck, SshChannel, files::quote};
use anyhow::{Context, Result, bail, ensure};
use russh::{ChannelMsg, Pty, client};
use serde_json::Value;
use std::time::Duration;
use tokio::{sync::Mutex, time::timeout};
use zeroize::Zeroizing;

const PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";
const SUDO_PROMPT: &str = "[DockPilot-sudo]";
const READY: &[u8] = b"\x1eDockPilot-root\x1f";
const AUTH_FAILED: &str =
    "Passage root refusé. Vérifiez le mode, les droits et le mot de passe, puis reconnectez-vous.";

pub(super) enum Elevation {
    Sudo(Zeroizing<String>),
    Su(Zeroizing<String>),
}

#[derive(Clone, Copy)]
pub(super) enum Input {
    Stream(usize),
    Guard,
    Terminal(u32, u32),
}

pub(super) struct Session {
    pub client: client::Handle<HostCheck>,
    pub raw_stream: bool,
    pub user: String,
    pub observer: bool,
    #[cfg(any(test, target_os = "android"))]
    pub fingerprint: String,
    // Serialize the short authentication phase only. After one failure invalidate
    // credentials so background requests cannot repeatedly try a rejected password.
    auth: Option<Mutex<Option<Elevation>>>,
}

impl Elevation {
    pub(super) fn take(params: &mut Value) -> Result<Option<Self>> {
        let secret = match params.get_mut("elevationPassword").map(Value::take) {
            None | Some(Value::Null) => Zeroizing::new(String::new()),
            Some(Value::String(s)) => Zeroizing::new(s),
            _ => bail!("Mot de passe d’élévation invalide."),
        };
        ensure!(
            secret.len() <= 255 && !secret.chars().any(char::is_control),
            "Mot de passe d’élévation trop long ou contenant un caractère de contrôle."
        );
        let mode = match params.get("elevation") {
            None => "none",
            Some(value) => value.as_str().context("Mode d’élévation invalide.")?,
        };
        match mode {
            "none" => Ok(None),
            "sudo" => Ok(Some(Self::Sudo(secret))),
            "su" if !secret.is_empty() => Ok(Some(Self::Su(secret))),
            "su" => bail!("Indiquez le mot de passe root pour su."),
            _ => bail!("Mode d’élévation inconnu."),
        }
    }

    fn pty(&self, input: Input) -> bool {
        matches!(self, Self::Su(_)) || matches!(input, Input::Terminal(..))
    }

    fn command(&self, cmd: &str, input: Input) -> String {
        // su may require a controlling TTY. After authentication disable all PTY
        // transformations. Give the agent exactly its input length via a pipe:
        // EOF on a raw PTY would otherwise hang, and binary bytes are significant.
        let pty = self.pty(input);
        let raw = if pty {
            "stty raw -echo || exit 125"
        } else {
            ":"
        };
        let run = match input {
            Input::Stream(0) if pty => format!("exec </dev/null 2>/dev/null\n{cmd}"),
            Input::Stream(n) if pty => format!("exec 2>/dev/null\nhead -c {n} | (\n{cmd}\n)"),
            _ => cmd.to_owned(),
        };
        // Require a root-owned, non-writable parent of the private upload
        // directory. Never run privileged utilities with the SSH user's PATH,
        // HOME (including Docker plugins and credentials), or current directory.
        let shell = format!(
            r#"test "$(id -u)" = 0 && test ! -L /root && cd /root || exit 125
case "$(stat -c '%u:%a' /root)" in 0:*[0145][0145]) ;; *) exit 125 ;; esac
umask 077
{raw}
printf '\036DockPilot-root\037'
IFS= read -r ack && test "$ack" = DP || exit 125
{run}"#
        );
        let env = format!("/usr/bin/env -i PATH={PATH} LC_ALL=C TERM=xterm-256color");
        let root = format!(
            "{env} HOME=/root USER=root LOGNAME=root /bin/sh -c {}",
            quote(&shell)
        );
        match self {
            Self::Sudo(password) => {
                let mode = if password.is_empty() {
                    "-n".into()
                } else {
                    format!("-S -p '{SUDO_PROMPT}'")
                };
                format!("exec {env} /usr/bin/sudo -k {mode} -u root -- {root}")
            }
            Self::Su(_) => format!(
                "exec {env} /bin/su - root -c {}",
                quote(&format!("exec {root}"))
            ),
        }
    }

    async fn handshake(&self, ch: &mut SshChannel, input: Input) -> Result<()> {
        let (prompt, secret) = match self {
            Self::Sudo(password) => (SUDO_PROMPT, password),
            Self::Su(password) => ("Password:", password),
        };
        let mut sent = false;
        let mut received = 0usize;
        let mut pending = Zeroizing::new(Vec::new());
        while let Some(msg) = ch.wait().await {
            let (bytes, stderr) = match msg {
                ChannelMsg::Data { data } => (data, false),
                ChannelMsg::ExtendedData { data, ext: 1 } => (data, true),
                ChannelMsg::Success | ChannelMsg::WindowAdjusted { .. } => continue,
                _ => break,
            };
            received += bytes.len();
            ensure!(received <= 16384, AUTH_FAILED);
            pending.extend_from_slice(&bytes);
            if pending.ends_with(READY) {
                // This gate prevents the first output bytes (including binary
                // downloads) being consumed together with a handshake packet.
                ch.data_bytes("DP\n").await?;
                return Ok(());
            }
            let line = pending
                .rsplit(|c| matches!(*c, b'\r' | b'\n'))
                .next()
                .unwrap_or_default();
            if (self.pty(input) || stderr) && line.trim_ascii() == prompt.as_bytes() {
                ensure!(!sent && !secret.is_empty(), AUTH_FAILED);
                sent = true;
                ch.data(secret.as_bytes()).await?;
                ch.data_bytes("\n").await?;
                pending.clear();
            }
        }
        bail!(AUTH_FAILED)
    }
}

impl Session {
    pub(super) fn new(
        client: client::Handle<HostCheck>,
        auth: Option<Elevation>,
        _fingerprint: String,
        user: String,
        observer: bool,
    ) -> Self {
        let raw_stream = matches!(auth, Some(Elevation::Su(_)));
        Self {
            client,
            raw_stream,
            user,
            observer,
            #[cfg(any(test, target_os = "android"))]
            fingerprint: _fingerprint,
            auth: auth.map(|auth| Mutex::new(Some(auth))),
        }
    }

    pub(super) async fn forget(&self) {
        if let Some(auth) = &self.auth {
            auth.lock().await.take();
        }
    }

    pub(super) fn rejected(&self) -> bool {
        self.auth
            .as_ref()
            .is_some_and(|mutex| mutex.try_lock().is_ok_and(|auth| auth.is_none()))
    }

    pub(super) async fn open(&self, cmd: &str, input: Input) -> Result<SshChannel> {
        let lock = match &self.auth {
            Some(mutex) => Some(mutex.lock().await),
            None => None,
        };
        let auth = match lock.as_deref() {
            Some(value) => Some(value.as_ref().context(AUTH_FAILED)?),
            None => None,
        };
        let mut ch = timeout(Duration::from_secs(15), self.client.channel_open_session())
            .await
            .context("Délai d’ouverture du canal SSH dépassé.")?
            .context("Canal SSH indisponible.")?;
        let pty = match input {
            Input::Terminal(cols, rows) => Some((cols, rows)),
            _ if auth.is_some_and(|a| a.pty(input)) => Some((80, 24)),
            _ => None,
        };
        if let Some((cols, rows)) = pty {
            let modes: &[(Pty, u32)] = if auth.is_some() {
                &[(Pty::ECHO, 0), (Pty::ECHONL, 0)]
            } else {
                &[]
            };
            ch.request_pty(true, "xterm-256color", cols, rows, 0, 0, modes)
                .await?;
        }
        if let Some(mut slot) = lock {
            // Return the secret to the session only on success. A cancellation
            // during authentication must not allow another automatic attempt.
            let auth = slot.take().context(AUTH_FAILED)?;
            let result = timeout(Duration::from_secs(20), async {
                ch.exec(true, auth.command(cmd, input)).await?;
                auth.handshake(&mut ch, input).await
            })
            .await;
            if !matches!(result, Ok(Ok(()))) {
                let _ = timeout(Duration::from_secs(1), ch.close()).await;
                bail!(AUTH_FAILED);
            }
            *slot = Some(auth);
        } else {
            ch.exec(true, cmd).await?;
        }
        Ok(ch)
    }
}
