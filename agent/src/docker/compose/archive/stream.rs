use super::*;
use std::io::{BufWriter, ErrorKind};
use std::os::fd::AsRawFd;

const TIMEOUT: &str = "Le délai de sauvegarde des données est dépassé.";
const INTEGRITY: &str = "Échec de la vérification SHA-256 de la sauvegarde.";
const TAR: &str = "GNU tar avec prise en charge des ACL et des attributs étendus est requis.";
const FAILED: &str = "Archive incomplète. Vérifiez les droits et les écritures concurrentes.";

fn tar() -> Command {
    let mut cmd = Command::new("tar");
    // Never inherit TAR_OPTIONS or run a command from a project's directory.
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .args([
            "--create",
            "--format=posix",
            "--numeric-owner",
            "--acls",
            "--xattrs",
            "--selinux",
            "--one-file-system",
            "--sparse",
        ]);
    cmd
}

pub(super) fn check_tar() -> Result<()> {
    ensure!(
        tar()
            .args(["--file=/dev/null", "--files-from=/dev/null"])
            .stdout(Stdio::null())
            .status()
            .context(TAR)?
            .success(),
        TAR
    );
    Ok(())
}

pub(super) fn verify(path: &Path, expected: &str, until: Instant) -> Result<()> {
    let mut input = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; MIB];
    loop {
        ensure!(Instant::now() < until, TIMEOUT);
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    ensure!(format!("{:x}", hash.finalize()) == expected, INTEGRITY);
    Ok(())
}

pub(super) fn write(
    path: &Path,
    source: &Source,
    dest: &Path,
    until: Instant,
) -> Result<(u64, String)> {
    let meta = scan::root(path)?;
    ensure!(source.identity == (meta.dev(), meta.ino()), REPLACED);
    let (parent, entry) = if source.directory {
        (path, std::ffi::OsStr::new("."))
    } else {
        (
            path.parent().context(UNSUPPORTED)?,
            path.file_name().context(UNSUPPORTED)?,
        )
    };
    let cwd = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(parent)?;
    if source.directory {
        let pinned = cwd.metadata()?;
        ensure!(source.identity == (pinned.dev(), pinned.ino()), REPLACED);
    }
    let file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(dest)?;
    let mut child = tar()
        .current_dir(format!("/proc/self/fd/{}", cwd.as_raw_fd()))
        .args(["--file=-", "--"])
        .arg(entry)
        .stdout(Stdio::piped())
        .spawn()
        .context(TAR)?;
    let result = capture(&mut child, &file, until);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let (bytes, hash) = result?;
    file.sync_all()?;
    ensure!(bytes >= 1024 && file.metadata()?.len() == bytes, FAILED);
    verify(dest, &hash, until)?;
    let post = scan::root(path)?;
    ensure!(source.identity == (post.dev(), post.ino()), REPLACED);
    Ok((bytes, hash))
}

fn capture(child: &mut std::process::Child, file: &File, until: Instant) -> Result<(u64, String)> {
    let mut input = child.stdout.take().context(FAILED)?;
    let mut out = BufWriter::with_capacity(MIB, file);
    let mut pipe = libc::pollfd {
        fd: input.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let mut hash = Sha256::new();
    let mut bytes = 0u64;
    let mut check = 0;
    let mut buf = vec![0; 128 * 1024];
    loop {
        ensure!(Instant::now() < until, TIMEOUT);
        // Keep the timeout effective even if tar stops producing output.
        // SAFETY: the single pollfd and its borrowed pipe are alive for poll.
        match unsafe { libc::poll(&mut pipe, 1, 1000) } {
            0 => continue,
            -1 => {
                let err = std::io::Error::last_os_error();
                if err.kind() == ErrorKind::Interrupted {
                    continue;
                }
                return Err(err.into());
            }
            _ => (),
        }
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if bytes + n as u64 > check {
            out.flush()?;
            let free = fs2::available_space(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
            let remaining = free.saturating_sub(RESERVE);
            ensure!(remaining >= n as u64, SPACE);
            check = bytes + remaining.min(8 * MIB as u64);
        }
        out.write_all(&buf[..n])?;
        hash.update(&buf[..n]);
        bytes += n as u64;
    }
    out.flush()?;
    while Instant::now() < until {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), FAILED);
            return Ok((bytes, format!("{:x}", hash.finalize())));
        }
        thread::sleep(Duration::from_millis(20));
    }
    bail!(TIMEOUT)
}
