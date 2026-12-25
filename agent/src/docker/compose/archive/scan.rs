use super::*;
use std::os::fd::AsRawFd;

pub(super) const TIMEOUT: &str =
    "Analyse du stockage trop longue. Vérifiez le volume et son accessibilité.";

pub(super) fn allowed(path: &Path, state: &Path, bind: bool) -> Result<()> {
    let components = path.components().count();
    let broad = matches!(
        path.to_str().unwrap_or_default(),
        "/var/lib" | "/var/www" | "/usr/local" | "/home" | "/opt/dockpilot"
    ) || (path.starts_with("/home") && components <= 3);
    ensure!(
        path.is_absolute()
            && components >= 3
            && !broad
            && !state.starts_with(path)
            && !path.starts_with(state)
            && ![
                "/dev",
                "/proc",
                "/sys",
                "/run",
                "/boot",
                "/etc",
                "/bin",
                "/lib",
                "/lib64",
                "/sbin",
                "/usr",
                "/var/run",
                "/var/lib/containerd",
                "/opt/dockpilot/state",
                "/opt/dockpilot/backups",
                "/opt/dockpilot/external",
                "/opt/dockpilot/recovery",
            ]
            .iter()
            .any(|dir| path.starts_with(dir))
            && (!bind || !path.starts_with("/var/lib/docker"))
            && !path.components().any(|part| matches!(
                part.as_os_str().to_str(),
                Some(".ssh" | ".gnupg" | ".docker" | ".aws" | ".kube")
            )),
        "Montage système, trop large ou récursif. Choisissez un dossier de données dédié."
    );
    Ok(())
}

pub(super) fn root(path: &Path) -> Result<fs::Metadata> {
    ensure!(
        path.canonicalize().is_ok_and(|p| p == path),
        "Source de sauvegarde inaccessible ou lien symbolique à la racine du montage."
    );
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.is_dir() || meta.is_file(), UNSUPPORTED);
    Ok(meta)
}

// Reaching a second mount can silently omit data with --one-file-system.
// Check mountinfo too, since nested bind mounts can share a device number.
fn nested_mount(path: &Path, mounts: &str) -> bool {
    let escaped = path
        .to_string_lossy()
        .replace('\\', "\\134")
        .replace(' ', "\\040")
        .replace('\t', "\\011")
        .replace('\n', "\\012");
    let prefix = format!("{escaped}/");
    mounts
        .lines()
        .filter_map(|line| line.split_ascii_whitespace().nth(4))
        .any(|mount| mount.starts_with(&prefix))
}

pub(super) fn size(
    sources: &BTreeMap<PathBuf, Source>,
    destination: &Path,
    until: Instant,
) -> Result<u64> {
    if sources.is_empty() {
        return Ok(0);
    }
    let mounts = fs::read_to_string("/proc/self/mountinfo")
        .context("Impossible de vérifier les sous-montages du serveur.")?;
    // Catch aliases via bind mounts in addition to lexical recursion.
    let mut forbidden = HashSet::new();
    for dir in destination.ancestors() {
        match dir.metadata() {
            Ok(m) => {
                forbidden.insert((m.dev(), m.ino()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    let mut bytes = 0u64;
    for (path, source) in sources {
        ensure!(
            !nested_mount(path, &mounts),
            "Sous-montage détecté dans les données. Séparez les montages à sauvegarder."
        );
        let meta = root(path)?;
        ensure!(source.identity == (meta.dev(), meta.ino()), REPLACED);
        bytes = bytes
            .saturating_add(10_240)
            .saturating_add(estimate(path, &meta, &forbidden, until, 0)?);
    }
    Ok(bytes)
}

// Include a conservative allowance for each tar header, padding and PAX
// metadata. The stream separately enforces a free-space floor during capture.
fn estimate(
    path: &Path,
    meta: &fs::Metadata,
    forbidden: &HashSet<(u64, u64)>,
    until: Instant,
    depth: usize,
) -> Result<u64> {
    ensure!(Instant::now() < until, TIMEOUT);
    ensure!(
        depth < 256 && !forbidden.contains(&(meta.dev(), meta.ino())),
        UNSUPPORTED
    );
    let mut bytes = 2048u64;
    if meta.is_file() || meta.is_symlink() {
        return Ok(bytes.saturating_add(meta.len()).saturating_add(511));
    }
    ensure!(
        meta.is_dir(),
        "Fichier spécial dans les données à sauvegarder."
    );
    // Do not descend through a symlink introduced while the project runs.
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)
        .context("Dossier de données inaccessible.")?;
    let opened = dir.metadata()?;
    ensure!(
        (opened.dev(), opened.ino()) == (meta.dev(), meta.ino()),
        REPLACED
    );
    for entry in fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))? {
        let entry = entry?;
        let child = match entry.metadata() {
            Ok(m) => m,
            // A live database may delete a temporary file during preview.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        ensure!(child.dev() == meta.dev(), UNSUPPORTED);
        bytes = bytes.saturating_add(estimate(
            &entry.path(),
            &child,
            forbidden,
            until,
            depth + 1,
        )?);
    }
    Ok(bytes)
}

#[test]
fn mountpoints_with_escaped_spaces() {
    let mounts = "13 12 0:27 / /srv/photo\\040app rw\n14 13 0:28 / /srv/photo\\040app/new rw";
    assert!(nested_mount(Path::new("/srv/photo app"), mounts));
    assert!(!nested_mount(Path::new("/srv/photo"), mounts));
    assert!(!nested_mount(Path::new("/srv/photo app/new"), mounts));
}
