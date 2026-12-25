//! Registry checks use Docker's credential store without changing local tags.
//! Only a separately confirmed, still-current pair of image IDs can trigger a pull.
use super::*;
use sha2::{Digest, Sha256};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener};

mod deploy;
mod registry;
#[cfg(test)]
mod tests;

const SERVICE: &str = "com.docker.compose.service";
const COMPOSE_IMAGE: &str = "com.docker.compose.image";
const NO_REGISTRY: &str = "Manifeste inaccessible. Vérifiez le tag et le réseau. Pour un dépôt privé, vérifiez docker login avec le compte utilisé sur le serveur.";
const STALE: &str = "L’image ou le conteneur a changé. Relancez la vérification.";

fn digest(s: &str) -> bool {
    s.strip_prefix("sha256:")
        .is_some_and(|id| id.len() == 64 && valid_id(id))
}

pub(super) fn reference(raw: &str) -> Result<String> {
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
pub(super) struct Platform {
    arch: String,
    variant: String,
}
impl Platform {
    fn local(local: &Value) -> Result<Self> {
        ensure!(
            local["Os"] == "linux",
            "Seules les images Linux sont prises en charge."
        );
        Self::new(text(&local["Architecture"]), text(&local["Variant"]))
    }

    fn new(arch: &str, variant: &str) -> Result<Self> {
        ensure!(
            !arch.is_empty()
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

    pub(super) fn active(info: &Value, local: &Value) -> Result<Self> {
        let mut platform = Self::local(local)?;
        let descriptor = &info["ImageManifestDescriptor"]["platform"];
        // Some Engine versions omit ARM variants from image inspection but
        // expose the selected child descriptor on the container instead.
        if platform.variant.is_empty() && !text(&descriptor["variant"]).is_empty() {
            platform = Self::new(&platform.arch, text(&descriptor["variant"]))?;
        }
        ensure!(
            platform.accepts(descriptor, true),
            "La plateforme de l’image locale ne correspond pas à celle du conteneur. Vérifiez le paramètre platform du service."
        );
        Ok(platform)
    }

    fn normalized<'a>(&self, variant: &'a str) -> &'a str {
        match (self.arch.as_str(), variant) {
            ("arm64", "" | "v8" | "v8.0") | ("amd64", "" | "v1") | ("arm", "" | "v7") => "",
            _ => variant,
        }
    }

    fn accepts(&self, platform: &Value, single: bool) -> bool {
        if platform.is_null() {
            return single;
        }
        let variant = text(&platform["variant"]);
        let os = text(&platform["os"]);
        let arch = text(&platform["architecture"]);
        platform.is_object()
            && (os == "linux" || (single && os.is_empty()))
            && (arch == self.arch || (single && arch.is_empty()))
            && ((single && variant.is_empty())
                || self.normalized(&self.variant) == self.normalized(variant))
    }

    pub(super) fn check_download(&self, image: &Value) -> Result<()> {
        let actual = Self::local(image)?;
        ensure!(
            self.arch == actual.arch
                && (actual.variant.is_empty()
                    || self.normalized(&self.variant) == self.normalized(&actual.variant)),
            "La plateforme téléchargée diffère de celle du conteneur."
        );
        Ok(())
    }

    pub(super) fn selector(&self) -> String {
        if self.variant.is_empty() {
            format!("linux/{}", self.arch)
        } else {
            format!("linux/{}/{}", self.arch, self.variant)
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub(super) struct Target {
    pub(super) config: String,
    pub(super) manifest: String,
}

impl Target {
    pub(super) fn matches(&self, info: &Value, image: &Value) -> bool {
        // With the containerd store Image can denote an index instead of a config.
        if info["Image"] == self.config {
            return true;
        }
        if self.manifest.is_empty() {
            return false;
        }
        // A multi-platform image can have digests for other architectures.
        // The container's explicit descriptor wins over those aliases.
        let active = text(&info["ImageManifestDescriptor"]["digest"]);
        if !active.is_empty() {
            return active == self.manifest;
        }
        image["Descriptor"]["digest"] == self.manifest
            || info["Image"] == self.manifest
            || items(&image["RepoDigests"]).iter().any(|d| {
                text(d)
                    .split_once('@')
                    .is_some_and(|(_, id)| id == self.manifest)
            })
    }
}

pub(super) fn resolve_target(
    reference: &str,
    platform: &Platform,
    until: Instant,
) -> Result<Target> {
    registry::lookup(reference, platform, until)
}

fn select(manifest: &Value, platform: &Platform) -> Result<Target> {
    let entries = manifest
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(manifest));
    let mut selected = None;
    for entry in entries {
        let descriptor = entry.get("Descriptor").unwrap_or(entry);
        if registry::artifact(descriptor)
            || !platform.accepts(&descriptor["platform"], !manifest.is_array())
        {
            continue;
        }
        let config = ["SchemaV2Manifest", "OCIManifest", "OCIImageManifest"]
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
    selected.with_context(|| format!("Aucun manifeste pour {} sur ce tag.", platform.selector()))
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

pub(super) fn local_image(id: &str, until: Instant) -> Result<Value> {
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

fn check(id: &str, until: Instant, batch: &registry::Batch) -> Value {
    let info = match inspect_container(id, until) {
        Ok(v) => v,
        Err(e) => return row(id, "", "", "error", &e.to_string(), ""),
    };
    let image = text(&info["Config"]["Image"]);
    let current = text(&info["Image"]);
    let result =
        |status: &str, msg: &str, target: &str| row(id, image, current, status, msg, target);
    if digest(image)
        || image
            .split_once('@')
            .is_some_and(|(path, hash)| digest(hash) && reference(path).is_ok())
    {
        return result(
            "pinned",
            "Image figée par digest. Modifiez la référence pour changer de version.",
            "",
        );
    }
    let reference = match reference(image) {
        Ok(r) => r,
        // A malformed reference can contain a pasted URL with credentials.
        Err(e) => return row(id, "", current, "unsupported", &e.to_string(), ""),
    };
    if let Err(e) = deploy::eligible(&info) {
        return result("unsupported", &e.to_string(), "");
    }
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
    let platform = match Platform::active(&info, &local) {
        Ok(v) => v,
        Err(e) => return result("error", &e.to_string(), ""),
    };
    let mut entry = match batch.lookup(&reference, &platform, || {
        resolve_target(&reference, &platform, until)
    }) {
        Ok(target) => {
            let mut r = if target.matches(&info, &local) {
                result("current", "Image à jour pour ce tag.", &target.config)
            } else {
                result(
                    "available",
                    "Une nouvelle image est disponible pour ce tag.",
                    &target.config,
                )
            };
            r["manifest"] = json!(target.manifest);
            r
        }
        Err(msg) => result("error", &msg, ""),
    };
    entry["reference"] = json!(reference);
    entry["platform"] = json!(platform.selector());
    entry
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
    let batch = &registry::Batch::default();
    let mut results = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(4) {
        thread::scope(|s| {
            let jobs: Vec<_> = chunk
                .iter()
                .map(|id| s.spawn(move || check(text(id), until, batch)))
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

// A service queued behind another update may have been renamed or stopped
// since its review. Older clients only confirmed the current image ID.
fn matches_review(p: &Value, info: &Value) -> bool {
    p.get("expectedName")
        .is_none_or(|v| v == text(&info["Name"]).trim_start_matches('/'))
        && p.get("expectedState")
            .is_none_or(|v| v == text(&info["State"]["Status"]))
}

// Floating Immich tags can cross major releases. Keep checks available
// but require coordination of the server and machine-learning services.
fn require_safe_tag(info: &Value, canonical: &str) -> Result<()> {
    let (repo, tag) = canonical.rsplit_once(':').context(STALE)?;
    ensure!(
        text(&info["Config"]["Labels"][PROJECT]).is_empty()
            || !matches!(
                repo,
                "ghcr.io/immich-app/immich-server" | "ghcr.io/immich-app/immich-machine-learning"
            )
            || !matches!(tag.split('-').next(), Some("release" | "latest")),
        "Ce tag Immich peut changer de version majeure. Utilisez la migration guidée du projet Compose."
    );
    Ok(())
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
    ensure!(info["Image"] == current && matches_review(p, &info), STALE);
    deploy::eligible(&info)?;
    deploy::check_network_users(&info, &engine("GET", "/containers/json?all=1", None, 8)?)?;
    let reference = reference(text(&info["Config"]["Image"]))?;
    require_safe_tag(&info, &reference)?;
    let tag_key = format!("dockpilot-tag-{:x}", Sha256::digest(reference.as_bytes()));
    let _tag_lock = UnixListener::bind_addr(&SocketAddr::from_abstract_name(tag_key.as_bytes())?)
        .context("Une autre mise à jour utilise déjà ce tag.")?;
    let old = local_image(current, until)?;
    ensure!(
        from_repository(&old, &reference),
        "Aucun digest local ne correspond à ce dépôt."
    );
    let platform = Platform::active(&info, &old)?;
    let target = resolve_target(&reference, &platform, until)?;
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
    let pulled = execute(command().args(["image", "inspect", &reference]), 10)
        .and_then(|raw| decode(raw.as_bytes()))
        .context(
            "Image téléchargée illisible. Le conteneur est inchangé. Vérifiez le tag local.",
        )?;
    let image = &pulled[0];
    let result = (|| {
        ensure!(digest(text(&image["Id"])), STALE);
        platform.check_download(image)?;
        deploy::check_network_users(&info, &engine("GET", "/containers/json?all=1", None, 8)?)?;
        let Some(plan) = compose::safety::Single::prepare(&info)? else {
            return deploy::replace(
                &deploy::Docker,
                &info,
                body,
                &target,
                image,
                &platform,
                || Ok(()),
            );
        };
        let mut saved = None;
        let result = deploy::replace(
            &deploy::Docker,
            &info,
            body,
            &target,
            image,
            &platform,
            || {
                saved = Some(plan.save(&info)?);
                Ok(())
            },
        );
        if let Some(path) = saved {
            let note = format!("Sauvegarde des données dans {}.", path.display());
            return result
                .map(|v| json!(format!("{} {note}", text(&v))))
                .map_err(|e| {
                    let message = format!("{e} {note}");
                    e.context(message)
                });
        }
        result
    })();
    // A later Compose "up" must not reintroduce a failed image. Only restore
    // the tag we actually moved and only if nobody has subsequently changed it.
    if result
        .as_ref()
        .is_err_and(|e| !e.is::<deploy::RecoveryRequired>())
        && previous.as_deref() == Some(current)
        && digest(text(&image["Id"]))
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
