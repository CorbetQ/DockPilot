//! No client-supplied address or environment variable is trusted. The session
//! must descend from the current systemd listener and its worker must own one
//! established inbound TCP connection matching a listener of that daemon.
use super::{Host, Peer, Policy};
use anyhow::{Context, Result, bail, ensure};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SSHD: &str = "/usr/sbin/sshd";
const SYSTEMCTL: &str = "/usr/bin/systemctl";
const CONFIG: &str = "/etc/ssh/sshd_config";
const CONNECTION: &str =
    "Impossible d’identifier une seule connexion SSH entrante. Aucune modification.";
const SERVICE: &str = "Service OpenSSH standard géré par systemd requis.";
const VALIDATION: &str = "Configuration refusée par OpenSSH. Vérifiez sshd -t sur le serveur.";

pub(super) struct System {
    unit: &'static str,
    pid: u32,
    account: String,
}

fn trusted(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0)
}

// Never forward diagnostic text from systemd, PAM or sshd to the client.
fn execute(bin: &str, args: &[&str], seconds: u64) -> Result<String> {
    let mut child = Command::new(bin)
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .current_dir("/")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().context(SERVICE)?;
    let reader = std::thread::spawn(move || {
        let mut output = String::new();
        stdout
            .take(1024 * 1024 + 1)
            .read_to_string(&mut output)
            .map(|_| output)
    });
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), SERVICE);
            break;
        }
        if started.elapsed() > Duration::from_secs(seconds) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Commande OpenSSH trop longue.");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = reader.join().map_err(|_| anyhow::anyhow!(SERVICE))??;
    ensure!(output.len() <= 1024 * 1024, SERVICE);
    Ok(output)
}

fn unit_pid(unit: &str) -> Result<u32> {
    let status = execute(
        SYSTEMCTL,
        &[
            "--no-pager",
            "show",
            "--property=MainPID,ActiveState,CanReload",
            unit,
        ],
        4,
    )?;
    ensure!(
        status.lines().any(|l| l == "ActiveState=active")
            && status.lines().any(|l| l == "CanReload=yes"),
        SERVICE
    );
    let pid = status
        .lines()
        .find_map(|l| l.strip_prefix("MainPID="))
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|p| *p > 1)
        .context(SERVICE)?;
    Ok(pid)
}

fn default_invocation(command: &str) -> bool {
    let head = command.split("[listener]").next().unwrap_or("").trim();
    let mut words = head
        .strip_prefix("sshd: ")
        .unwrap_or(head)
        .split(|c: char| c == '\0' || c.is_ascii_whitespace())
        .filter(|v| !v.is_empty());
    matches!(words.next(), Some(SSHD | "sshd"))
        && words.all(|v| matches!(v, "-D" | "-e" | "-4" | "-6"))
}

fn socket_ids(pid: u32) -> Result<HashSet<u64>> {
    let mut sockets = HashSet::new();
    for fd in fs::read_dir(format!("/proc/{pid}/fd"))? {
        let Ok(dest) = fd?.path().read_link() else {
            continue;
        };
        if let Some(inode) = dest
            .to_str()
            .and_then(|s| s.strip_prefix("socket:["))
            .and_then(|s| s.strip_suffix(']'))
            .and_then(|s| s.parse().ok())
        {
            sockets.insert(inode);
        }
    }
    Ok(sockets)
}

fn endpoint(raw: &str) -> Option<SocketAddr> {
    let (hex, port) = raw.split_once(':')?;
    if !matches!(hex.len(), 8 | 32) || !hex.is_ascii() {
        return None;
    }
    // Linux /proc/net/tcp6 prints each 32-bit word in host byte order.
    let mut octets = [0; 16];
    for start in (0..hex.len()).step_by(8) {
        let word = u32::from_str_radix(&hex[start..start + 8], 16).ok()?;
        octets[start / 2..start / 2 + 4].copy_from_slice(&word.to_ne_bytes());
    }
    let ip = if hex.len() == 8 {
        IpAddr::from([octets[0], octets[1], octets[2], octets[3]])
    } else {
        IpAddr::from(octets).to_canonical()
    };
    Some(SocketAddr::new(ip, u16::from_str_radix(port, 16).ok()?))
}

#[derive(Default)]
struct Sockets {
    listening: Vec<SocketAddr>,
    connections: Vec<(SocketAddr, SocketAddr)>,
}

impl Sockets {
    fn parse(
        &mut self,
        data: impl BufRead,
        listeners: &HashSet<u64>,
        workers: &HashSet<u64>,
    ) -> Result<()> {
        for line in data.lines().skip(1) {
            let line = line?;
            let mut fields = line.split_ascii_whitespace().skip(1);
            let local = fields.next().context(CONNECTION)?;
            let remote = fields.next().context(CONNECTION)?;
            let state = fields.next().context(CONNECTION)?;
            let node: u64 = fields.nth(5).context(CONNECTION)?.parse()?;
            if state == "0A" && listeners.contains(&node) {
                self.listening.push(endpoint(local).context(CONNECTION)?);
            } else if state == "01" && workers.contains(&node) {
                self.connections.push((
                    endpoint(local).context(CONNECTION)?,
                    endpoint(remote).context(CONNECTION)?,
                ));
            }
        }
        Ok(())
    }

    fn peer(&self, standard: bool) -> Result<Peer> {
        let mut inbound = self.connections.iter().filter(|(local, _)| {
            self.listening.iter().any(|listener| {
                listener.port() == local.port()
                    && (listener.ip().is_unspecified() || listener.ip() == local.ip())
            })
        });
        let (local, remote) = inbound.next().context(CONNECTION)?;
        ensure!(
            inbound.next().is_none()
                && super::acceptable(remote.ip())
                && !local.ip().is_unspecified()
                && local.port() > 0
                && remote.port() > 0,
            CONNECTION
        );
        Ok(Peer {
            source: remote.ip(),
            local: local.ip(),
            port: local.port(),
            standard,
        })
    }
}

fn peer(listener: u32) -> Result<(Peer, u32)> {
    let mut pid = std::process::id();
    let mut login_uid = 0;
    let mut workers = HashSet::new();
    for _ in 0..48 {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
        pid = stat
            .rsplit_once(')')
            .and_then(|(_, fields)| fields.split_ascii_whitespace().nth(1))
            .and_then(|n| n.parse().ok())
            .filter(|p| *p > 1)
            .context(CONNECTION)?;
        if pid == listener {
            break;
        }
        let proc = format!("/proc/{pid}");
        let Ok(exe) = fs::read_link(format!("{proc}/exe")) else {
            continue;
        };
        if !matches!(
            exe.to_str(),
            Some(
                SSHD | "/usr/lib/openssh/sshd-session"
                    | "/usr/libexec/openssh/sshd-session"
                    | "/usr/lib/ssh/sshd-session"
                    | "/usr/libexec/sshd-session"
            )
        ) {
            continue;
        }
        ensure!(trusted(&exe), CONNECTION);
        let status = fs::read_to_string(format!("{proc}/status"))?;
        let uid: u32 = status
            .lines()
            .find_map(|line| line.strip_prefix("Uid:"))
            .and_then(|s| s.split_ascii_whitespace().nth(1))
            .context(CONNECTION)?
            .parse()?;
        if uid != 0 {
            ensure!(login_uid == 0 || login_uid == uid, CONNECTION);
            login_uid = uid;
        }
        workers.extend(socket_ids(pid)?);
    }
    ensure!(pid == listener && !workers.is_empty(), CONNECTION);
    let listeners = socket_ids(listener)?;
    let mut sockets = Sockets::default();
    for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let table = match File::open(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            result => result?,
        };
        sockets.parse(BufReader::new(table), &listeners, &workers)?;
    }
    Ok((sockets.peer(login_uid != 0)?, login_uid))
}

impl System {
    pub(super) fn discover() -> Result<(Self, Peer)> {
        ensure!(
            trusted(Path::new(SSHD)) && trusted(Path::new(SYSTEMCTL)),
            SERVICE
        );
        let (unit, pid) = ["ssh.service", "sshd.service"]
            .into_iter()
            .find_map(|u| unit_pid(u).ok().map(|pid| (u, pid)))
            .context(SERVICE)?;
        let exe = fs::read_link(format!("/proc/{pid}/exe")).context(SERVICE)?;
        let args = fs::read_to_string(format!("/proc/{pid}/cmdline")).context(SERVICE)?;
        ensure!(exe == Path::new(SSHD) && default_invocation(&args), SERVICE);
        let (connection, uid) = peer(pid).context(CONNECTION)?;
        ensure!(trusted(Path::new("/usr/bin/id")), SERVICE);
        let account = execute("/usr/bin/id", &["-nu", &uid.to_string()], 4)
            .context(CONNECTION)?
            .trim()
            .to_owned();
        ensure!(
            !account.is_empty()
                && account.len() <= 64
                && account
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
            CONNECTION
        );
        Ok((Self { unit, pid, account }, connection))
    }
}

impl Host for System {
    fn account(&self) -> &str {
        &self.account
    }

    fn validate(&self) -> Result<()> {
        execute(SSHD, &["-t", "-f", CONFIG], 4).context(VALIDATION)?;
        Ok(())
    }

    fn effective(&self, user: Option<&str>, peer: Peer) -> Result<Policy> {
        let context = format!(
            "user={},host={},addr={},laddr={},lport={}",
            user.unwrap_or("root"),
            peer.source,
            peer.source,
            peer.local,
            peer.port
        );
        let mut args = vec!["-T", "-f", CONFIG];
        if user.is_some() {
            args.extend(["-C", &context]);
        }
        execute(SSHD, &args, 4).map(Policy).context(VALIDATION)
    }

    fn schedule_lease(&self, token: u64) -> Result<()> {
        const UNAVAILABLE: &str =
            "Retrait automatique non garanti sur ce serveur. Aucune exception par mot de passe.";
        const RUN: &str = "/usr/bin/systemd-run";
        for binary in [RUN, "/usr/bin/stat", "/bin/sh", "/usr/bin/rm"] {
            ensure!(trusted(Path::new(binary)), UNAVAILABLE);
        }
        let dir = fs::symlink_metadata("/run")?;
        ensure!(
            dir.is_dir() && dir.uid() == 0 && dir.mode() & 0o022 == 0,
            UNAVAILABLE
        );
        ensure!(
            execute("/usr/bin/stat", &["-f", "-c", "%T", "/run"], 3)?.trim() == "tmpfs",
            UNAVAILABLE
        );
        let unit = format!("dockpilot-root-{token}");
        let path = format!("/run/{unit}.conf");
        // Arguments contain only a server-generated integer and one of the
        // two fixed systemd units discovered above. A failed reload is retried.
        let cleanup = format!(
            "/usr/bin/rm -f -- {path} && {SSHD} -t -f {CONFIG} && exec {SYSTEMCTL} --no-ask-password reload {}",
            self.unit
        );
        execute(
            RUN,
            &[
                "--quiet",
                "--collect",
                "--no-ask-password",
                &format!("--unit={unit}"),
                "--on-active=15min",
                "--timer-property=AccuracySec=1s",
                "--property=Restart=on-failure",
                "--property=RestartSec=30s",
                "/bin/sh",
                "-c",
                &cleanup,
            ],
            8,
        )
        .context(UNAVAILABLE)?;
        let timer = format!("{unit}.timer");
        ensure!(
            execute(SYSTEMCTL, &["is-active", &timer], 4)?.trim() == "active",
            UNAVAILABLE
        );
        let mut grant = tempfile::NamedTempFile::new_in("/run")?;
        use std::io::Write;
        grant.write_all(b"PermitRootLogin yes\n")?;
        grant.as_file().sync_all()?;
        grant.persist_noclobber(path).context(UNAVAILABLE)?;
        Ok(())
    }

    fn reload(&self) -> Result<()> {
        ensure!(unit_pid(self.unit)? == self.pid, SERVICE);
        execute(
            SYSTEMCTL,
            &["--no-pager", "--no-ask-password", "reload", self.unit],
            8,
        )
        .context("Rechargement du service OpenSSH refusé.")?;
        std::thread::sleep(Duration::from_millis(200));
        ensure!(unit_pid(self.unit)? == self.pid, SERVICE);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_standard_daemon_options() {
        assert!(default_invocation(
            "sshd: /usr/sbin/sshd -D [listener] 0 of 10-100 startups"
        ));
        assert!(default_invocation("/usr/sbin/sshd\0-D\0-e\0"));
        assert!(!default_invocation("/usr/sbin/sshd -f /other"));
        assert!(!default_invocation(
            "sshd: /usr/sbin/sshd -o PermitRootLogin=no [listener]"
        ));
    }

    #[test]
    #[cfg(target_endian = "little")]
    fn read_matching_established_socket_and_refuse_ambiguity() -> Result<()> {
        let table = "header\n0: 00000000:0016 00000000:0000 0A 0:0 0:0 0 0 0 42\n1: 0A0200C0:0016 090200C0:1234 01 0:0 0:0 0 0 0 51\n2: 0A0200C0:0016 0B0200C0:1234 01 0:0 0:0 0 0 0 52\n";
        let mut s = Sockets::default();
        s.parse(table.as_bytes(), &HashSet::from([42]), &HashSet::from([51]))?;
        let peer = s.peer(true)?;
        assert_eq!(peer.source.to_string(), "192.0.2.9");
        assert_eq!(peer.local.to_string(), "192.0.2.10");
        assert_eq!(peer.port, 22);
        let mut ambiguous = Sockets::default();
        ambiguous.parse(
            table.as_bytes(),
            &HashSet::from([42]),
            &HashSet::from([51, 52]),
        )?;
        assert!(ambiguous.peer(true).is_err());
        assert_eq!(
            endpoint("0000000000000000FFFF0000090200C0:0016")
                .unwrap()
                .to_string(),
            "192.0.2.9:22"
        );
        assert_eq!(
            endpoint("B80D0120000000000000000001000000:0016")
                .unwrap()
                .to_string(),
            "[2001:db8::1]:22"
        );
        Ok(())
    }
}
