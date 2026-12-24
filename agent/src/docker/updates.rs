//! Registry checks use Docker's credential store without changing local tags.
//! Only a separately confirmed, still-current pair of image IDs can trigger a pull.
use super::*;
use sha2::{Digest, Sha256};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener};

mod deploy;
#[cfg(test)]
mod tests;

const SERVICE: &str = "com.docker.compose.service";
const COMPOSE_IMAGE: &str = "com.docker.compose.image";
const NO_REGISTRY: &str =
    "Manifeste inaccessible. Vérifiez le tag, le réseau et la connexion Docker au registre.";
const STALE: &str = "L’image ou le conteneur a changé. Relancez la vérification.";

fn digest(s: &str) -> bool {
    s.strip_prefix("sha256:")
        .is_some_and(|id| id.len() == 64 && valid_id(id))
}

fn reference(raw: &str) -> Result<String> {
    let bad = "Référence de registre Docker non prise en charge.";
    ensure!(
        !raw.is_empty() && raw.len() <= 384 && !digest(raw) && !(raw.len() == 64 && valid_id(raw)),
        bad
    );
    let (repo, tag) = match raw.rsplit_once(':') {
        Some((base, tail)) if !tail.contains('/') => (base, tail),
        _ => (raw, "latest"),
    };
    ensure!(
        Regex::new(r"^[a-zA-Z0-9_][a-zA-Z0-9_.-]{0,127}$")?.is_match(tag),
        bad
    );
    let (host, path) = match repo.split_once('/') {
        Some((host, path)) if host.contains(['.', ':']) || host == "localhost" => (host, path),
        _ => ("docker.io", repo),
    };
    let host = match host {
        "index.docker.io" => "docker.io",
        host => host,
    };
    let re = Regex::new(
        r"^(?:[a-zA-Z0-9](?:[a-zA-Z0-9-]*[a-zA-Z0-9])?(?:\.[a-zA-Z0-9](?:[a-zA-Z0-9-]*[a-zA-Z0-9])?)*|\[[a-fA-F0-9:]+\])(?::([0-9]{1,5}))?$",
    )?;
    let caps = re.captures(host).context(bad)?;
    if let Some(port) = caps.get(1) {
        ensure!(port.as_str().parse::<u16>().is_ok_and(|n| n != 0), bad);
    }
    let component = Regex::new(r"^[a-z0-9]+(?:(?:[._]|__|-+)[a-z0-9]+)*$")?;
    ensure!(path.split('/').all(|part| component.is_match(part)), bad);
    let library = if host == "docker.io" && !path.contains('/') {
        "library/"
    } else {
        ""
    };
    Ok(format!("{host}/{library}{path}:{tag}"))
}

// A local build or a user-created alias must not silently become a pull from
// an unrelated repository that happens to have the same tag on Docker Hub.
fn from_repository(local: &Value, canonical: &str) -> bool {
    let Some((wanted, _)) = canonical.rsplit_once(':') else {
        return false;
    };
    items(&local["RepoDigests"]).iter().any(|entry| {
        let Some((repo, hash)) = text(entry).split_once('@') else {
            return false;
        };
        digest(hash)
            && reference(repo)
                .is_ok_and(|r| r.rsplit_once(':').is_some_and(|(path, _)| path == wanted))
    })
}

#[derive(Clone, Debug)]
struct Platform {
    arch: String,
    variant: String,
}
impl Platform {
    fn local(local: &Value) -> Result<Self> {
        let arch = text(&local["Architecture"]);
        let variant = text(&local["Variant"]);
        ensure!(
            local["Os"] == "linux"
                && !arch.is_empty()
                && [arch, variant]
                    .iter()
                    .all(|v| v.len() <= 32
                        && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.')),
            "Plateforme de l’image non prise en charge."
        );
        Ok(Self {
            arch: arch.into(),
            variant: variant.into(),
        })
    }

    fn accepts(&self, platform: &Value, single: bool) -> bool {
        if platform.is_null() || (single && text(&platform["architecture"]).is_empty()) {
            return single;
        }
        let variant = text(&platform["variant"]);
        let normalized = |v: &str| match (self.arch.as_str(), v) {
            ("arm64", "" | "v8" | "v8.0") => "v8".to_owned(),
            ("amd64", "" | "v1") => "v1".to_owned(),
            ("arm", "" | "v7") => "v7".to_owned(),
            _ => v.to_owned(),
        };
        platform["os"] == "linux"
            && platform["architecture"] == self.arch
            && normalized(&self.variant) == normalized(variant)
    }

    fn selector(&self) -> String {
        if self.variant.is_empty() {
            format!("linux/{}", self.arch)
        } else {
            format!("linux/{}/{}", self.arch, self.variant)
        }
    }
}

#[derive(PartialEq, Debug)]
struct Target {
    config: String,
    manifest: String,
}

impl Target {
    fn matches(&self, info: &Value, image: &Value) -> bool {
        // With the containerd store Image can denote an index instead of a config.
        info["Image"] == self.config
            || (!self.manifest.is_empty()
                && (info["ImageManifestDescriptor"]["digest"] == self.manifest
                    || image["Descriptor"]["digest"] == self.manifest
                    || info["Image"] == self.manifest
                    || items(&image["RepoDigests"]).iter().any(|d| {
                        text(d)
                            .split_once('@')
                            .is_some_and(|(_, id)| id == self.manifest)
                    })))
    }
}

fn select(manifest: &Value, platform: &Platform) -> Result<Target> {
    let entries = manifest
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(manifest));
    let mut selected = None;
    for entry in entries {
        let descriptor = &entry["Descriptor"];
        if !platform.accepts(&descriptor["platform"], !manifest.is_array()) {
            continue;
        }
        let config = ["SchemaV2Manifest", "OCIManifest"]
            .iter()
            .map(|&field| text(&entry[field]["config"]["digest"]))
            .chain(std::iter::once(text(&entry["config"]["digest"])))
            .find(|value| digest(value))
            .context(NO_REGISTRY)?;
        let hash = text(&descriptor["digest"]);
        ensure!(hash.is_empty() || digest(hash), NO_REGISTRY);
        let target = Target {
            config: config.into(),
            manifest: hash.into(),
        };
        ensure!(
            selected.as_ref().is_none_or(|old| old == &target),
            "Plusieurs images correspondent à la plateforme active."
        );
        selected = Some(target);
    }
    selected.context("Aucun manifeste pour la plateforme du conteneur.")
}

fn remaining(until: Instant, cap: u64) -> Result<u64> {
    let seconds = until
        .saturating_duration_since(Instant::now())
        .as_secs()
        .min(cap);
    ensure!(
        seconds > 0,
        "Vérification trop longue. Réessayez ce conteneur seul."
    );
    Ok(seconds)
}

fn registry(reference: &str, platform: &Platform, until: Instant) -> Result<Target> {
    let seconds = remaining(until, 26)?;
    let mut cmd = command();
    cmd.args(["manifest", "inspect", "--verbose"]);
    // Docker Engine accepts HTTP for loopback registries. The manifest CLI
    // needs an explicit flag. Never extend this exception to a DNS name or LAN.
    if reference.starts_with("127.0.0.1:") || reference.starts_with("[::1]:") {
        cmd.arg("--insecure");
    }
    let raw = execute(cmd.arg(reference), seconds).context(NO_REGISTRY)?;
    select(&decode(raw.as_bytes()).context(NO_REGISTRY)?, platform)
}

fn local_image(id: &str, until: Instant) -> Result<Value> {
    ensure!(digest(id), "Identifiant d’image manquant.");
    let image = engine(
        "GET",
        &format!("/images/{id}/json"),
        None,
        remaining(until, 5)?,
    )
    .context("Image active inaccessible sur le serveur.")?;
    ensure!(image["Id"] == id, STALE);
    Ok(image)
}

fn inspect_container(id: &str, until: Instant) -> Result<Value> {
    ensure!(valid_id(id), "Identifiant Docker invalide.");
    let info = engine(
        "GET",
        &format!("/containers/{id}/json"),
        None,
        remaining(until, 5)?,
    )
    .context("Conteneur introuvable. Actualisez la liste.")?;
    ensure!(
        text(&info["Id"]).starts_with(id)
            && text(&info["Id"]).len() == 64
            && valid_id(text(&info["Id"])),
        STALE
    );
    Ok(info)
}

fn row(id: &str, image: &str, current: &str, status: &str, message: &str, target: &str) -> Value {
    json!({"id":id,"image":image,"current":current,"status":status,"message":message,"target":target})
}

fn check(id: &str, until: Instant) -> Value {
    let info = match inspect_container(id, until) {
        Ok(v) => v,
        Err(e) => return row(id, "", "", "error", &e.to_string(), ""),
    };
    let image = text(&info["Config"]["Image"]);
    let current = text(&info["Image"]);
    let result =
        |status: &str, msg: &str, target: &str| row(id, image, current, status, msg, target);
    if digest(image) || image.split_once('@').is_some_and(|(_, hash)| digest(hash)) {
        return result(
            "pinned",
            "Image figée par digest. Modifiez la référence pour changer de version.",
            "",
        );
    }
    let reference = match reference(image).and_then(|r| deploy::eligible(&info).map(|_| r)) {
        Ok(r) => r,
        Err(e) => return result("unsupported", &e.to_string(), ""),
    };
    let local = match local_image(current, until) {
        Ok(v) => v,
        Err(e) => return result("error", &e.to_string(), ""),
    };
    if !from_repository(&local, &reference) {
        return result(
            "unsupported",
            "Aucun digest local ne correspond à ce dépôt.",
            "",
        );
    }
    let target = match Platform::local(&local).and_then(|p| registry(&reference, &p, until)) {
        Ok(v) => v,
        Err(e) => return result("error", &e.to_string(), ""),
    };
    if target.matches(&info, &local) {
        result("current", "Image à jour pour ce tag.", &target.config)
    } else {
        result(
            "available",
            "Une nouvelle image est disponible pour ce tag.",
            &target.config,
        )
    }
}

fn check_many(p: &Value) -> Result<Value> {
    let ids = items(&p["ids"]);
    ensure!(
        (1..=64).contains(&ids.len())
            && ids.iter().all(|i| valid_id(text(i)))
            && ids.iter().map(text).collect::<HashSet<_>>().len() == ids.len(),
        "Sélectionnez entre 1 et 64 conteneurs distincts."
    );
    let until = Instant::now() + Duration::from_secs(82);
    let mut results = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(4) {
        thread::scope(|s| {
            let jobs: Vec<_> = chunk
                .iter()
                .map(|id| s.spawn(move || check(text(id), until)))
                .collect();
            for (id, job) in chunk.iter().zip(jobs) {
                results.push(job.join().unwrap_or_else(|_| {
                    row(text(id), "", "", "error", "Vérification interrompue.", "")
                }));
            }
        });
    }
    Ok(json!({"updates":results}))
}

fn tag_id(reference: &str) -> Option<String> {
    execute(
        command().args(["image", "inspect", "--format", "{{.Id}}", reference]),
        8,
    )
    .ok()
    .map(|s| s.trim().to_owned())
    .filter(|s| digest(s))
}

fn update(p: &Value) -> Result<Value> {
    let (id, current, expected) = (text(&p["id"]), text(&p["current"]), text(&p["target"]));
    ensure!(
        valid_id(id) && p["confirm"] == id,
        "Confirmez précisément le conteneur à mettre à jour."
    );
    ensure!(
        digest(current) && digest(expected) && current != expected,
        "Identifiants d’images non valides."
    );
    let until = Instant::now() + Duration::from_secs(50);
    let info = inspect_container(id, until)?;
    let cid = text(&info["Id"]);
    // Linux abstract sockets serialize independent SSH sessions without lock files.
    let key = format!("dockpilot-update-{cid}");
    let _lock = UnixListener::bind_addr(&SocketAddr::from_abstract_name(key.as_bytes())?)
        .context("Une autre mise à jour est déjà en cours pour ce conteneur.")?;
    ensure!(info["Image"] == current, STALE);
    deploy::eligible(&info)?;
    deploy::check_network_users(&info, &engine("GET", "/containers/json?all=1", None, 8)?)?;
    let reference = reference(text(&info["Config"]["Image"]))?;
    let tag_key = format!("dockpilot-tag-{:x}", Sha256::digest(reference.as_bytes()));
    let _tag_lock = UnixListener::bind_addr(&SocketAddr::from_abstract_name(tag_key.as_bytes())?)
        .context("Une autre mise à jour utilise déjà ce tag.")?;
    let old = local_image(current, until)?;
    ensure!(
        from_repository(&old, &reference),
        "Aucun digest local ne correspond à ce dépôt."
    );
    let platform = Platform::local(&old)?;
    let target = registry(&reference, &platform, until)?;
    ensure!(
        expected == target.config && !target.matches(&info, &old),
        STALE
    );
    // Prepare everything possible before changing even the local tag.
    let body = deploy::replacement(&info, &old)?;
    let previous = tag_id(&reference);
    execute(
        command().args(["pull", "--platform", &platform.selector(), &reference]),
        300,
    )
    .context("Téléchargement impossible. Vérifiez le registre et les identifiants Docker.")?;
    let pulled = decode(execute(command().args(["image", "inspect", &reference]), 10)?.as_bytes())?;
    let image = &pulled[0];
    ensure!(
        digest(text(&image["Id"]))
            && platform.arch == image["Architecture"]
            && image["Os"] == "linux",
        STALE
    );
    let result = engine("GET", "/containers/json?all=1", None, 8)
        .and_then(|list| deploy::check_network_users(&info, &list))
        .and_then(|_| deploy::replace(&deploy::Docker, &info, body, &target, image));
    // A later Compose "up" must not reintroduce a failed image. Only restore
    // the tag we actually moved and only if nobody has subsequently changed it.
    if result.is_err()
        && previous.as_deref() == Some(current)
        && tag_id(&reference).as_deref() == image["Id"].as_str()
        && execute(command().args(["image", "tag", current, &reference]), 10).is_err()
    {
        return result.map_err(|e| anyhow!("{e} Vérifiez également le tag local de l’image."));
    }
    result
}

pub(super) fn handle(op: &str, p: &Value) -> Result<Value> {
    match op {
        "checkUpdates" => check_many(p),
        "updateContainer" => update(p),
        _ => bail!("Opération inconnue."),
    }
}
