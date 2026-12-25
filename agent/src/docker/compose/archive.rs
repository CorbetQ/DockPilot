//! Cold backups. Only Docker inspections select sources. A plan contains no
//! files to send over SSH, and save() runs while the writers are stopped.
use super::*;
use sha2::{Digest, Sha256};
use std::os::unix::fs::FileTypeExt;

pub(super) mod recovery;
mod scan;
mod stream;
#[cfg(test)]
mod tests;

const UNSUPPORTED: &str = "Montage persistant non pris en charge. Utilisez un volume Docker local sans options ou un montage direct accessible sur le serveur.";
const REPLACED: &str =
    "La source de la sauvegarde a changé. Vérifiez le stockage avant de réessayer.";
const SPACE: &str =
    "Espace libre insuffisant pour la sauvegarde et la réserve de 256 Mio sur le serveur.";
const RESERVE: u64 = 256 * MIB as u64;

struct Source {
    directory: bool,
    identity: (u64, u64),
    mounts: Vec<Value>,
}

pub(in crate::docker) struct Plan {
    state: PathBuf,
    sources: BTreeMap<PathBuf, Source>,
    skipped: usize,
    bytes: u64,
    free: u64,
}

pub(in crate::docker) fn plan(containers: &[Value], state: &Path) -> Result<Plan> {
    prepare(containers, state, |name| {
        engine("GET", &format!("/volumes/{name}"), None, 5)
    })
}

fn prepare(
    containers: &[Value],
    state: &Path,
    volume: impl Fn(&str) -> Result<Value>,
) -> Result<Plan> {
    let until = Instant::now() + Duration::from_secs(45);
    let mut sources = BTreeMap::new();
    let mut skipped = 0;
    for info in containers {
        for m in info["Mounts"].as_array().context(UNSUPPORTED)? {
            let kind = text(&m["Type"]);
            if m["RW"] == false || kind == "tmpfs" {
                skipped += 1;
                continue;
            }
            ensure!(m["RW"] == true, UNSUPPORTED);
            let path = Path::new(text(&m["Source"]));
            let name = text(&m["Name"]);
            match kind {
                "bind" if fs::symlink_metadata(path).is_ok_and(|s| s.file_type().is_socket()) => {
                    // A direct Unix socket (often Docker itself) has no contents.
                    skipped += 1;
                    continue;
                }
                "bind" => (),
                "volume" if m["Driver"] == "local" && object_name(name) => {
                    // Local-driver volumes with options may point at a remote
                    // filesystem or disappear when their last user stops.
                    ensure!(Instant::now() < until, scan::TIMEOUT);
                    let details = volume(name)?;
                    ensure!(
                        details["Name"] == name
                            && details["Driver"] == "local"
                            && details["Mountpoint"] == m["Source"]
                            && details.get("Options").is_some_and(
                                |o| o.is_null() || o.as_object().is_some_and(|v| v.is_empty())
                            ),
                        UNSUPPORTED
                    );
                }
                _ => bail!(UNSUPPORTED),
            }
            scan::allowed(path, state, kind == "bind")?;
            let metadata = scan::root(path)?;
            ensure!(kind == "bind" || metadata.is_dir(), UNSUPPORTED);
            let source = sources.entry(path.to_owned()).or_insert_with(|| Source {
                directory: metadata.is_dir(),
                identity: (metadata.dev(), metadata.ino()),
                mounts: Vec::new(),
            });
            source.mounts.push(json!({
                "container":text(&info["Name"]),
                "destination":text(&m["Destination"]),
                "type":kind,
                "volume":name,
            }));
        }
    }
    if !sources.is_empty() {
        stream::check_tar()?;
    }
    let bytes = scan::size(&sources, state, until)?;
    let dir = state
        .ancestors()
        .find(|p| p.exists())
        .context(UNSUPPORTED)?;
    let free = fs2::available_space(dir)?;
    ensure!(bytes == 0 || free >= bytes.saturating_add(RESERVE), SPACE);
    Ok(Plan {
        state: state.into(),
        sources,
        skipped,
        bytes,
        free,
    })
}

impl Plan {
    pub(in crate::docker) fn summary(&self) -> Value {
        json!({"count":self.sources.len(), "skipped":self.skipped,
            "bytes":self.bytes,"free":self.free})
    }

    pub(in crate::docker) fn save(&self, dir: &Path) -> Result<()> {
        ensure!(
            dir.parent() == Some(&self.state)
                && dir.is_dir()
                && dir.metadata()?.mode() & 0o077 == 0,
            "Le dossier de sauvegarde doit être privé."
        );
        protected_dir(dir)?;
        let until = Instant::now() + Duration::from_secs(4 * 3600);
        // Databases may create or delete files as they shut down. Estimate
        // again on the cold tree, reserving room for normal server activity.
        let bytes = scan::size(&self.sources, dir, until)?;
        if bytes > 0 {
            ensure!(
                fs2::available_space(dir)? >= bytes.saturating_add(RESERVE),
                SPACE
            );
        }
        let mut archives = Vec::new();
        let mut sums = String::new();
        for (i, (path, source)) in self.sources.iter().enumerate() {
            let file = format!("data-{:03}.tar", i + 1);
            let (bytes, hash) = stream::write(path, source, &dir.join(&file), until)?;
            sums.push_str(&format!("{hash}  {file}\n"));
            archives.push(
                json!({"file":file,"source":path,"directory":source.directory,
                "bytes":bytes, "sha256":hash,"mounts":source.mounts}),
            );
        }
        let config = recovery::configuration(dir)?;
        for (file, hash) in &config {
            sums.push_str(&format!("{hash}  {file}\n"));
        }
        let manifest =
            json!({"version":1,"archives":archives,"skipped":self.skipped,"configuration":config});
        let data = serde_json::to_string_pretty(&manifest)?;
        let path = dir.join("data.json");
        write_file(&path, &data, None)?;
        let hash = format!("{:x}", Sha256::digest(data.as_bytes()));
        stream::verify(&path, &hash, until)?;
        sums.push_str(&format!("{hash}  data.json\n"));
        write_file(&dir.join("data.sha256"), &sums, None)?;
        File::open(dir)?.sync_all()?;
        Ok(())
    }
}
