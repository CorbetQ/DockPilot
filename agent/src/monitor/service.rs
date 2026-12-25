//! Install only managed artifacts. Existing unrecognized files are never replaced.
//! The database lives outside the code directory and is retained on uninstall.
use super::{history, now_ms};
use anyhow::{Context, Result, bail, ensure};
use fs2::FileExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, File, Permissions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::NamedTempFile;

const MARK: &str = "# Managed by DockPilot monitor\n";
const SERVICE: &str = "dockpilot-monitor.service";
const TIMER: &str = "dockpilot-monitor.timer";
const BIN: &str = "dockpilot-agent";
const UNIT: &str = "[Unit]
Description=DockPilot Linux and Docker measurements
After=docker.service

[Service]
Type=oneshot
ExecStart=/usr/local/lib/dockpilot-monitor/dockpilot-agent collect
TimeoutStartSec=45
UMask=0077
NoNewPrivileges=yes
ProtectSystem=strict
ReadWritePaths=/var/lib/dockpilot-monitor
ProtectHome=yes
PrivateTmp=yes
RestrictAddressFamilies=AF_UNIX AF_NETLINK
CapabilityBoundingSet=
";
const SCHEDULE: &str = "[Unit]
Description=Collect DockPilot metrics every minute

[Timer]
OnActiveSec=60
OnUnitActiveSec=60
AccuracySec=1s

[Install]
WantedBy=timers.target
";

pub(super) struct Paths {
    pub(super) code: PathBuf,
    pub(super) state: PathBuf,
    pub(super) units: PathBuf,
    pub(super) owner: u32,
}

impl Paths {
    pub(super) fn system() -> Self {
        Self {
            code: "/usr/local/lib/dockpilot-monitor".into(),
            state: "/var/lib/dockpilot-monitor".into(),
            units: "/etc/systemd/system".into(),
            owner: 0,
        }
    }

    pub(super) fn db(&self) -> PathBuf {
        self.state.join("history.sqlite")
    }

    fn verify_dir(&self, path: &Path) -> Result<()> {
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.is_dir()
                && meta.uid() == self.owner
                && meta.mode() & 0o077 == 0
                && path.canonicalize()? == path,
            "Dossier du collecteur non sécurisé."
        );
        Ok(())
    }

    pub(super) fn check_state(&self) -> Result<()> {
        self.verify_dir(&self.state)?;
        if let Some(meta) = metadata(&self.db())? {
            ensure!(
                meta.is_file()
                    && meta.nlink() == 1
                    && meta.uid() == self.owner
                    && meta.mode() & 0o022 == 0,
                "Base de mesures non sécurisée."
            );
        }
        Ok(())
    }

    fn files(&self) -> [PathBuf; 6] {
        [
            self.code.join(BIN),
            self.code.join("dockpilot-agent.sha256"),
            self.units.join(SERVICE),
            self.units.join(TIMER),
            self.code.join("collector.py"),
            self.code.join("probe.sh"),
        ]
    }
}

pub(super) trait Manager {
    fn available(&self) -> bool;
    fn ctl(&self, args: &[&str]) -> Result<bool>;
    fn run(&self, args: &[&str]) -> Result<()> {
        ensure!(
            self.ctl(args)?,
            "systemd a refusé la commande. Vérifiez dockpilot-monitor.service."
        );
        Ok(())
    }
}

pub(super) struct Systemd;

impl Manager for Systemd {
    fn available(&self) -> bool {
        Path::new("/run/systemd/system").is_dir() && Path::new("/usr/bin/systemctl").is_file()
    }

    fn ctl(&self, args: &[&str]) -> Result<bool> {
        let mut child = Command::new("/usr/bin/systemctl")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let start = Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status.success());
            }
            if start.elapsed() > Duration::from_secs(50) {
                let _ = child.kill();
                let _ = child.wait();
                bail!("Délai de réponse de systemd dépassé.");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

pub(super) fn status(paths: &Paths, manager: &impl Manager) -> Value {
    let [bin, hash, service, timer, old, probe] = paths.files().map(|p| p.is_file());
    let legacy = old && probe && !bin;
    let installed = service && timer && ((bin && hash) || legacy);
    let active = installed
        && manager.available()
        && manager
            .ctl(&["is-active", "--quiet", TIMER])
            .unwrap_or(false);
    let latest = history::latest(&paths.db());
    let last = latest.as_ref().ok().copied().flatten();
    let fresh = last.is_some_and(|t| (0..=180_000).contains(&now_ms().saturating_sub(t)));
    let detail = if latest.is_err() {
        "La base de mesures est inaccessible."
    } else if !manager.available() {
        "Le suivi continu nécessite systemd. Le suivi en direct reste disponible."
    } else if !installed {
        "Collecteur absent. L’installation active une mesure par minute."
    } else if legacy {
        "Ancien collecteur détecté. La mise à jour conserve votre historique."
    } else if !active {
        "Collecteur installé, minuterie inactive."
    } else if !fresh {
        "Minuterie active, mais aucune mesure récente. Vérifiez dockpilot-monitor.service."
    } else {
        "Une mesure par minute, historique conservé 30 jours."
    };
    let mut result = json!({"installed":installed,"active":active,"fresh":fresh,"detail":detail});
    if let Some(ts) = last {
        result["last"] = json!(ts)
    }
    result
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn manifest(bin: &[u8]) -> Vec<u8> {
    format!("{MARK}{:x}\n", Sha256::digest(bin)).into_bytes()
}

fn prior(paths: &Paths, path: &Path, binary: bool) -> Result<Option<Vec<u8>>> {
    let Some(meta) = metadata(path)? else {
        return Ok(None);
    };
    let max = if binary { 256 * 1024 * 1024 } else { 256000 };
    ensure!(
        meta.is_file()
            && meta.nlink() == 1
            && meta.uid() == paths.owner
            && meta.mode() & 0o022 == 0
            && meta.len() <= max,
        "Fichier du collecteur non sécurisé."
    );
    let data = fs::read(path)?;
    ensure!(
        binary || data.starts_with(MARK.as_bytes()),
        "Un fichier existant est étranger à DockPilot."
    );
    Ok(Some(data))
}

fn replace(path: &Path, bytes: Option<&[u8]>, mode: u32) -> Result<()> {
    if let Some(bytes) = bytes {
        let mut temp = NamedTempFile::new_in(path.parent().unwrap())?;
        temp.write_all(bytes)?;
        temp.as_file()
            .set_permissions(Permissions::from_mode(mode))?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
    } else if metadata(path)?.is_some() {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub(super) fn configure(paths: &Paths, manager: &impl Manager, install: bool) -> Result<()> {
    // SAFETY: geteuid has no parameters or preconditions.
    ensure!(
        unsafe { libc::geteuid() } == paths.owner && manager.available(),
        "Le collecteur nécessite un accès root et systemd."
    );
    let binary = install
        .then(|| fs::read(std::env::current_exe()?))
        .transpose()?;
    apply(paths, manager, binary)
}

struct CollectorLock(File);

impl CollectorLock {
    fn acquire(path: &Path) -> Result<Self> {
        let dir = File::open(path)?;
        FileExt::try_lock_exclusive(&dir)
            .context("Une opération du collecteur est déjà en cours.")?;
        Ok(Self(dir))
    }
}

impl Drop for CollectorLock {
    fn drop(&mut self) {
        // A concurrent fork may keep this open file description alive until exec.
        // Explicitly release flock on every exit, including rollback and errors.
        let _ = FileExt::unlock(&self.0);
    }
}

#[test]
fn collector_lock_releases_even_with_an_inherited_descriptor() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let held = CollectorLock::acquire(dir.path())?;
    // dup shares the same open file description as a descriptor inherited by fork.
    let _inherited = held.0.try_clone()?;
    assert!(CollectorLock::acquire(dir.path()).is_err());
    drop(held);
    let _next = CollectorLock::acquire(dir.path())?;
    Ok(())
}

pub(super) fn apply(paths: &Paths, manager: &impl Manager, binary: Option<Vec<u8>>) -> Result<()> {
    let install = binary.is_some();
    if install {
        for dir in [&paths.code, &paths.state] {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        paths.check_state()?;
        history::latest(&paths.db())
            .context("Historique existant illisible. Installation annulée.")?;
    }
    paths.verify_dir(&paths.code)?;
    let _lock = CollectorLock::acquire(&paths.code)?;
    let targets = paths.files();
    let before: Vec<_> = targets
        .iter()
        .enumerate()
        .map(|(i, path)| prior(paths, path, i == 0))
        .collect::<Result<_>>()?;
    if let Some(bin) = &before[0] {
        ensure!(
            before[1].as_ref() == Some(&manifest(bin)),
            "Le binaire existant ne correspond pas au collecteur installé."
        );
    }
    let modes = [0o700, 0o600, 0o644, 0o644, 0o600, 0o600];
    let after = if let Some(bin) = binary {
        let stamp = manifest(&bin);
        [
            Some(bin),
            Some(stamp),
            Some(format!("{MARK}{UNIT}").into_bytes()),
            Some(format!("{MARK}{SCHEDULE}").into_bytes()),
            None,
            None,
        ]
    } else {
        std::array::from_fn(|_| None)
    };
    let enabled = before[3].is_some() && manager.ctl(&["is-enabled", "--quiet", TIMER])?;
    let active = before[3].is_some() && manager.ctl(&["is-active", "--quiet", TIMER])?;
    let mut written = 0;
    let result: Result<()> = (|| {
        if before[3].is_some() {
            manager.run(&["disable", "--now", TIMER])?;
        }
        if before[2].is_some() {
            manager.run(&["stop", SERVICE])?;
        }
        for i in 0..targets.len() {
            replace(&targets[i], after[i].as_deref(), modes[i])?;
            written += 1;
        }
        manager.run(&["daemon-reload"])?;
        if install {
            manager.run(&["start", SERVICE])?;
            manager.run(&["enable", "--now", TIMER])?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        // Preserve the previous timer's enablement, including a disabled timer.
        if written == targets.len() && install {
            let _ = manager.ctl(&["disable", "--now", TIMER]);
            let _ = manager.ctl(&["stop", SERVICE]);
        }
        for i in (0..written).rev() {
            replace(&targets[i], before[i].as_deref(), modes[i])
                .context("Restauration incomplète. Vérifiez les fichiers du collecteur.")?;
        }
        manager.run(&["daemon-reload"])?;
        if enabled {
            manager.run(&["enable", TIMER])?;
        }
        if active {
            manager.run(&["start", TIMER])?;
        }
        return Err(error);
    }
    Ok(())
}
