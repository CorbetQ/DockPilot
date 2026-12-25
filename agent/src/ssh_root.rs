//! A single, removable OpenSSH drop-in. The main configuration, credentials,
//! authorized keys and authentication policies are never rewritten.
mod system;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, bail, ensure};
use fs2::FileExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Write;
use std::net::IpAddr;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use tempfile::{NamedTempFile, TempPath};

const MANAGED: &str = "99-dockpilot-root.conf";
const MARK: &str = "# DockPilot OpenSSH root v1";
const UNKNOWN: &str = "Fichier OpenSSH étranger ou modifié. Aucune modification automatique.";
const UNSAFE: &str =
    "Configuration OpenSSH non standard ou non sécurisée. Vérifiez les fichiers et leurs droits.";
const STALE: &str = "La configuration SSH a changé. Actualisez son état puis réessayez.";
const OTHER: &str = "La règle modifierait d’autres paramètres SSH. Modification refusée.";

pub(super) fn handle(op: &str, payload: &Value) -> Result<Value> {
    let result = (|| {
        // SAFETY: geteuid has no parameters or preconditions.
        ensure!(
            unsafe { libc::geteuid() } == 0,
            "Cette fonction exige les droits root."
        );
        let (host, peer) = system::System::discover()?;
        let config = Config {
            dir: "/etc/ssh".into(),
            owner: 0,
        };
        manage(&config, &host, peer, op, payload)
    })();
    match result {
        Err(err) if op == "sshRootStatus" => Ok(json!({
            "managed":false, "enabled":false, "source":"", "scope":"", "mode":"unknown",
            "password":false, "pubkey":false, "targetMode":"", "standardLogin":false,
            "canEnable":false, "canRestore":false, "revision":"", "message":err.to_string()
        })),
        other => other,
    }
}

#[derive(Clone, Copy)]
struct Peer {
    source: IpAddr,
    local: IpAddr,
    port: u16,
    standard: bool,
}

fn acceptable(ip: IpAddr) -> bool {
    !ip.is_unspecified()
        && !ip.is_loopback()
        && !ip.is_multicast()
        && match ip {
            IpAddr::V4(v) => !v.is_link_local() && !v.is_broadcast(),
            IpAddr::V6(v) => !v.is_unicast_link_local() && v.to_ipv4_mapped().is_none(),
        }
}

trait Host {
    fn account(&self) -> &str;
    fn validate(&self) -> Result<()>;
    fn effective(&self, user: Option<&str>, peer: Peer) -> Result<Policy>;
    fn reload(&self) -> Result<()>;
    fn schedule_lease(&self, _token: u64) -> Result<()> {
        bail!("Retrait automatique indisponible. Aucune exception par mot de passe.")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Rule {
    source: IpAddr,
    mode: &'static str,
    lease: Option<u64>,
}

impl Rule {
    fn render(self) -> String {
        let mask = if self.source.is_ipv4() { 32 } else { 128 };
        let policy = match self.lease {
            // The password grant itself exists only on a volatile filesystem.
            // If rebooted before the timer fires, the empty include is harmless.
            Some(token) => format!("Include /run/dockpilot-root-{token}.conf"),
            None => format!("PermitRootLogin {}", self.mode),
        };
        format!(
            "{MARK}\nMatch User root Address {}/{mask}\n    {policy}\n",
            self.source
        )
    }

    fn parse(raw: &str) -> Result<Self> {
        let source: IpAddr = raw
            .lines()
            .nth(1)
            .and_then(|line| line.strip_prefix("Match User root Address "))
            .and_then(|s| s.split_once('/'))
            .and_then(|(ip, _)| ip.parse().ok())
            .context(UNKNOWN)?;
        ensure!(acceptable(source), UNKNOWN);
        if let Some(token) = raw
            .lines()
            .nth(2)
            .and_then(|line| line.strip_prefix("    Include /run/dockpilot-root-"))
            .and_then(|line| line.strip_suffix(".conf"))
            .and_then(|number| number.parse::<u64>().ok())
        {
            let rule = Self {
                source,
                mode: "yes",
                lease: Some(token),
            };
            ensure!(rule.render() == raw, UNKNOWN);
            return Ok(rule);
        }
        // Keep v1 indefinite grants removable, never create new ones.
        ["yes", "prohibit-password"]
            .into_iter()
            .map(|mode| Self {
                source,
                mode,
                lease: None,
            })
            .find(|rule| rule.render() == raw)
            .context(UNKNOWN)
    }
}

struct Config {
    dir: PathBuf,
    owner: u32,
}

// flock follows the open file description, which can briefly outlive this
// operation in another thread's forked subprocess. Unlock before closing our
// descriptor so an immediately following operation can reacquire the lock.
struct ConfigLock(File);
impl Drop for ConfigLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}

impl Config {
    fn snippets(&self) -> PathBuf {
        self.dir.join("sshd_config.d")
    }
    fn path(&self) -> PathBuf {
        self.snippets().join(MANAGED)
    }

    fn lock(&self) -> Result<ConfigLock> {
        for path in [&self.dir, &self.snippets()] {
            let meta = path.symlink_metadata().context(UNSAFE)?;
            ensure!(
                meta.is_dir()
                    && meta.uid() == self.owner
                    && meta.mode() & 0o022 == 0
                    && path.canonicalize()? == *path,
                UNSAFE
            );
        }
        let dir = File::open(self.snippets())?;
        FileExt::try_lock_exclusive(&dir).context("Une opération OpenSSH est déjà en cours.")?;
        Ok(ConfigLock(dir))
    }

    fn read(&self, path: &Path) -> Result<String> {
        let meta = path.symlink_metadata().context(UNSAFE)?;
        ensure!(
            meta.is_file()
                && meta.uid() == self.owner
                && meta.mode() & 0o022 == 0
                && meta.nlink() == 1
                && meta.len() <= 1024 * 1024,
            UNSAFE
        );
        fs::read_to_string(path).context(UNSAFE)
    }

    fn rule(&self) -> Result<Option<Rule>> {
        match self.path().symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => bail!(UNKNOWN),
            Ok(_) => Rule::parse(&self.read(&self.path())?).map(Some),
        }
    }

    // Only the standard, unconditional Include is accepted. Refuse nested
    // includes and existing Match overrides of PermitRootLogin.
    fn base_hash(&self) -> Result<[u8; 32]> {
        let main = self.dir.join("sshd_config");
        let mut files = vec![main.clone()];
        for entry in fs::read_dir(self.snippets())? {
            let path = entry?.path();
            if path != self.path() && path.extension().is_some_and(|ext| ext == "conf") {
                files.push(path);
            }
        }
        ensure!(files.len() <= 128, UNSAFE);
        files.sort();
        let mut hash = Sha256::new();
        let mut included = false;
        let glob = self.snippets().join("*.conf");
        for file in files {
            let raw = self.read(&file)?;
            hash.update(file.as_os_str().as_encoded_bytes());
            hash.update([0]);
            hash.update(raw.as_bytes());
            hash.update([0]);
            let mut in_match = false;
            for line in raw.lines() {
                let line = line.split('#').next().unwrap_or("").trim();
                let (key, value) = line
                    .split_once(|c: char| c.is_ascii_whitespace() || c == '=')
                    .unwrap_or((line, ""));
                if key.eq_ignore_ascii_case("Match") {
                    in_match = true;
                }
                if key.eq_ignore_ascii_case("Include") {
                    let path = value
                        .trim()
                        .trim_start_matches('=')
                        .trim()
                        .trim_matches('"');
                    ensure!(
                        file == main && !in_match && !included && Path::new(path) == glob,
                        UNSAFE
                    );
                    included = true;
                }
                ensure!(
                    !(in_match && key.eq_ignore_ascii_case("PermitRootLogin")),
                    UNSAFE
                );
            }
        }
        ensure!(
            included,
            "Inclusion globale de /etc/ssh/sshd_config.d/*.conf requise."
        );
        Ok(hash.finalize().into())
    }

    // On activation the backup is absence: refuse to overwrite any existing
    // entry. On restore, atomically move our own file outside the *.conf glob
    // and retain it until validation and reload have both succeeded.
    fn switch(&self, before: Option<Rule>, after: Option<Rule>) -> Result<Option<TempPath>> {
        ensure!(self.rule()? == before, STALE);
        let mut temp = NamedTempFile::new_in(self.snippets())?;
        match (before, after) {
            (None, Some(rule)) => {
                temp.write_all(rule.render().as_bytes())?;
                temp.as_file().sync_all()?;
                temp.persist_noclobber(self.path()).context(STALE)?;
                Ok(None)
            }
            (Some(_), None) => {
                let backup = temp.into_temp_path();
                fs::rename(self.path(), &backup)?;
                Ok(Some(backup))
            }
            _ => bail!(STALE),
        }
    }
}

#[derive(PartialEq, Eq)]
struct Policy(String);

impl Policy {
    fn field(&self, key: &str) -> Option<&str> {
        self.0
            .lines()
            .filter_map(|line| line.split_once(' '))
            .find_map(|(k, v)| (k == key).then_some(v))
    }
    fn mode(&self) -> Result<&'static str> {
        match self.field("permitrootlogin") {
            Some("yes") => Ok("yes"),
            Some("no") => Ok("no"),
            Some("prohibit-password" | "without-password") => Ok("prohibit-password"),
            Some("forced-commands-only") => Ok("forced-commands-only"),
            _ => bail!(UNSAFE),
        }
    }
    fn permits(&self, method: &str) -> bool {
        self.field(&format!("{method}authentication")) == Some("yes")
            && self.field("authenticationmethods").is_some_and(|s| {
                s.split_ascii_whitespace()
                    .any(|m| m == "any" || m == method)
            })
    }
    fn restricted(&self) -> bool {
        self.field("usedns") != Some("no")
            || self.field("forcecommand") != Some("none")
            || self.field("chrootdirectory") != Some("none")
            || ["allowusers", "denyusers", "allowgroups", "denygroups"]
                .iter()
                .any(|k| self.field(k).is_some())
    }
    fn rest(&self) -> impl Iterator<Item = &str> {
        self.0
            .lines()
            .filter(|l| !l.starts_with("permitrootlogin "))
    }
}

struct State {
    base: [u8; 32],
    rule: Option<Rule>,
    global: Policy,
    source: Policy,
    peer: Peer,
}

impl State {
    fn read(config: &Config, host: &impl Host, peer: Peer) -> Result<Self> {
        let base = config.base_hash()?;
        let rule = config.rule()?;
        host.validate()?;
        let global = host.effective(None, peer)?;
        let source = host.effective(Some("root"), peer)?;
        Ok(Self {
            base,
            rule,
            global,
            source,
            peer,
        })
    }

    fn status(&self) -> Result<Value> {
        let source = self.peer.source;
        let mode = self.source.mode()?;
        let password = self.global.permits("password") && self.source.permits("password");
        let pubkey = self.global.permits("pubkey") && self.source.permits("pubkey");
        let enabled =
            (mode == "yes" && (pubkey || password)) || (mode == "prohibit-password" && pubkey);
        let target = if pubkey { "prohibit-password" } else { "" };
        let managed = self.rule.is_some();
        let scope = self.rule.map(|r| r.source.to_string()).unwrap_or_default();
        let temporary = self.peer.standard
            && !managed
            && mode != "yes"
            && mode != "forced-commands-only"
            && password
            && !self.source.restricted()
            && !self.global.restricted();
        let (can_enable, message) = if !self.peer.standard {
            (
                false,
                "Connectez-vous avec un compte standard puis sudo ou su pour conserver un accès de secours.",
            )
        } else if managed {
            (
                false,
                "Règle DockPilot présente. La restauration retire uniquement cette règle.",
            )
        } else if self.source.restricted()
            || self.global.restricted()
            || mode == "forced-commands-only"
        {
            (
                false,
                "Règles d’accès SSH particulières. Gestion manuelle requise.",
            )
        } else if mode == "yes" || mode == target {
            (
                false,
                "L’accès direct est déjà autorisé par la configuration SSH.",
            )
        } else if target.is_empty() {
            (
                false,
                "Aucune méthode simple par clé autorisée. Les exigences d’authentification seront conservées.",
            )
        } else {
            (
                true,
                "Clé publique uniquement. Une clé autorisée pour root doit déjà exister.",
            )
        };
        let mut revision = Sha256::new();
        revision.update(self.base);
        revision.update(self.rule.map(Rule::render).unwrap_or_default());
        revision.update(&self.global.0);
        revision.update(&self.source.0);
        revision.update(format!(
            "{source} {} {} {}",
            self.peer.local, self.peer.port, self.peer.standard
        ));
        Ok(json!({
            "mode":mode,"source":source.to_string(),"scope":scope,"password":password,"pubkey":pubkey,
            "enabled":enabled,"managed":managed,"standardLogin":self.peer.standard,
            "targetMode":if can_enable {target} else {""},
            "canTemporaryPassword":temporary,
            "temporary":self.rule.is_some_and(|r|r.lease.is_some()),
            "canEnable":can_enable,"canRestore":managed && self.peer.standard,
            "revision":format!("{:x}",revision.finalize()),"message":message
        }))
    }
}

struct Probes {
    root: Policy,
    other_ip: Policy,
    other_user: Policy,
}

impl Probes {
    fn read(host: &impl Host, peer: Peer, address: IpAddr) -> Result<Self> {
        let target = Peer {
            source: address,
            ..peer
        };
        let mut alt: IpAddr = if address.is_ipv4() {
            "192.0.2.1"
        } else {
            "2001:db8::1"
        }
        .parse()?;
        if alt == address {
            alt = if address.is_ipv4() {
                "192.0.2.2"
            } else {
                "2001:db8::2"
            }
            .parse()?;
        }
        Ok(Self {
            root: host.effective(Some("root"), target)?,
            other_ip: host.effective(
                Some("root"),
                Peer {
                    source: alt,
                    ..peer
                },
            )?,
            // Check the actual recovery account, including any Match Group
            // restrictions, from the current session's address.
            other_user: host.effective(Some(host.account()), peer)?,
        })
    }
}

fn manage(
    config: &Config,
    host: &impl Host,
    peer: Peer,
    op: &str,
    payload: &Value,
) -> Result<Value> {
    ensure!(
        acceptable(peer.source),
        "Adresse du client SSH locale ou ambiguë."
    );
    let dir = config.lock()?;
    let before = State::read(config, host, peer)?;
    let status = before.status()?;
    if op == "sshRootStatus" {
        return Ok(status);
    }
    ensure!(
        op == "sshRootSet" && peer.standard,
        "Compte standard avec élévation root requis."
    );
    let enable = payload["enabled"]
        .as_bool()
        .context("Action SSH invalide.")?;
    let temporary = enable && payload["temporaryPassword"] == true;
    ensure!(
        payload["confirm"]
            == if temporary {
                "ENABLE ROOT FOR 15 MIN"
            } else if enable {
                "ENABLE ROOT"
            } else {
                "RESTORE"
            },
        "Confirmation SSH requise."
    );
    ensure!(payload["revision"] == status["revision"], STALE);
    ensure!(
        status[if temporary {
            "canTemporaryPassword"
        } else if enable {
            "canEnable"
        } else {
            "canRestore"
        }] == true,
        "Modification SSH indisponible."
    );
    let mode = if temporary {
        "yes"
    } else {
        "prohibit-password"
    };
    let lease = if temporary {
        // Distinct filenames isolate a new lease from any old pending timer.
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
        Some(u64::try_from(stamp.as_nanos())?)
    } else {
        None
    };
    let next = enable.then_some(Rule {
        source: peer.source,
        mode,
        lease,
    });
    let target = next.or(before.rule).context(STALE)?.source;
    let probes = Probes::read(host, peer, target)?;
    ensure!(config.base_hash()? == before.base, STALE);
    if let Some(token) = lease {
        // Schedule removal before writing the persistent include. Refuse on
        // unsupported hosts, even if an administrator confirms the action.
        host.schedule_lease(token)?;
    }
    let backup = config.switch(before.rule, next)?;
    let mut attempted = false;
    let change = (|| {
        dir.0.sync_all()?;
        let after = State::read(config, host, peer)?;
        ensure!(after.base == before.base && after.rule == next, STALE);
        let now = Probes::read(host, peer, target)?;
        ensure!(
            before.global == after.global
                && probes.other_ip == now.other_ip
                && probes.other_user == now.other_user
                && probes.root.rest().eq(now.root.rest())
                && (target == peer.source || before.source == after.source),
            OTHER
        );
        if enable {
            ensure!(
                now.root.mode()? == mode && after.source.mode()? == mode,
                OTHER
            );
        }
        let result = after.status()?;
        ensure!(
            config.base_hash()? == before.base && config.rule()? == next,
            STALE
        );
        attempted = true;
        host.reload()?;
        Ok(result)
    })();
    if let Err(failure) = change {
        let rollback = (|| -> Result<()> {
            ensure!(config.rule()? == next, STALE);
            if let Some(backup) = backup {
                backup.persist_noclobber(config.path())?;
            } else {
                fs::remove_file(config.path())?;
            }
            dir.0.sync_all()?;
            ensure!(
                config.rule()? == before.rule && config.base_hash()? == before.base,
                STALE
            );
            host.validate()?;
            if attempted {
                host.reload()?;
            }
            Ok(())
        })();
        ensure!(
            rollback.is_ok(),
            "Restauration SSH incertaine. Gardez cette session et vérifiez la configuration sur le serveur."
        );
        return Err(failure);
    }
    change
}
