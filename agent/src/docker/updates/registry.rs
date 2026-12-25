//! Metadata only. A scan never pulls layers, moves tags or reads the credential file.
use super::*;
use std::sync::{Arc, Mutex, OnceLock};

type Lookup = Result<Target, String>;
type Slot = Arc<OnceLock<Lookup>>;

// Keep failures as well as successes for this one batch. Never reuse this
// cache for a deployment, a manual retry or another user's SSH session.
#[derive(Default)]
pub(super) struct Batch(Mutex<BTreeMap<(String, String), Slot>>);

impl Batch {
    pub(super) fn lookup(
        &self,
        reference: &str,
        platform: &Platform,
        fetch: impl FnOnce() -> Result<Target>,
    ) -> Lookup {
        let key = (
            reference.to_owned(),
            format!(
                "{}/{}",
                platform.arch,
                platform.normalized(&platform.variant)
            ),
        );
        let slot = self
            .0
            .lock()
            .map_err(|_| "Vérification interrompue.")?
            .entry(key)
            .or_default()
            .clone();
        // The map lock is released before doing any I/O. Other tags can
        // progress in parallel while replicas wait on this specific key.
        slot.get_or_init(|| fetch().map_err(|e| e.to_string()))
            .clone()
    }
}

pub(super) fn artifact(entry: &Value) -> bool {
    entry["annotations"]["vnd.docker.reference.type"] == "attestation-manifest"
        || !text(&entry["artifactType"]).is_empty()
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Probe {
    Manifest,
    Buildx,
}

fn inspect(kind: Probe, reference: &str, until: Instant) -> Result<Value> {
    let seconds = remaining(until, 26)?;
    let mut cmd = command();
    match kind {
        Probe::Manifest => {
            cmd.args(["manifest", "inspect", "--verbose"]);
            // Docker Engine accepts HTTP for loopback registries. Never
            // extend this exception to a DNS name or LAN.
            if reference.starts_with("127.0.0.1:") || reference.starts_with("[::1]:") {
                cmd.arg("--insecure");
            }
        }
        Probe::Buildx => {
            cmd.args(["buildx", "imagetools", "inspect", "--raw"]);
        }
    }
    let raw = execute(cmd.arg(reference), seconds)?;
    decode(raw.as_bytes())
}

fn descriptor_digest<'a>(list: &'a Value, platform: &Platform) -> Result<&'a str> {
    let mut selected = None;
    for descriptor in items(&list["manifests"]) {
        if artifact(descriptor) || !platform.accepts(&descriptor["platform"], false) {
            continue;
        }
        let hash = text(&descriptor["digest"]);
        ensure!(digest(hash), NO_REGISTRY);
        ensure!(
            selected.is_none_or(|old| old == hash),
            "Plusieurs images correspondent à la plateforme active."
        );
        selected = Some(hash);
    }
    selected.with_context(|| format!("Aucun manifeste pour {} sur ce tag.", platform.selector()))
}

pub(super) fn resolve(
    reference: &str,
    platform: &Platform,
    mut inspect: impl FnMut(Probe, &str) -> Result<Value>,
) -> Result<Target> {
    // Older versions of 'docker manifest' may reject OCI indices containing
    // attestations. Buildx can read the original JSON without a local pull.
    let (kind, root) = match inspect(Probe::Manifest, reference) {
        Ok(v) => (Probe::Manifest, v),
        // Never propagate an error from a credential helper or CLI. Even
        // nested errors can contain private registry URLs or bearer tokens.
        Err(_) => (
            Probe::Buildx,
            inspect(Probe::Buildx, reference).map_err(|_| anyhow!(NO_REGISTRY))?,
        ),
    };
    if root.get("manifests").is_none() {
        return select(&root, platform);
    }
    let hash = descriptor_digest(&root, platform)?;
    // Use only the validated SHA-256 from the index. Never follow a URL or
    // repository supplied by a descriptor. Resolve just one level.
    let (repo, _) = reference.rsplit_once(':').context(NO_REGISTRY)?;
    let child = inspect(kind, &format!("{repo}@{hash}")).map_err(|_| {
        anyhow!("Le manifeste de la plateforme est inaccessible. Vérifiez le registre et relancez le contrôle.")
    })?;
    ensure!(
        child.get("manifests").is_none() && child.is_object(),
        NO_REGISTRY
    );
    let mut target = select(&child, platform)?;
    ensure!(target.manifest.is_empty() || target.manifest == hash, STALE);
    target.manifest = hash.to_owned();
    Ok(target)
}

pub(super) fn lookup(reference: &str, platform: &Platform, until: Instant) -> Result<Target> {
    // Both probes and any child manifest share the original per-tag deadline.
    let until = until.min(Instant::now() + Duration::from_secs(27));
    remaining(until, 26)?;
    let result = resolve(reference, platform, |kind, name| inspect(kind, name, until));
    if result.is_err() {
        // Distinguish an exhausted budget from a registry error without
        // inspecting or exposing the underlying command's output.
        remaining(until, 26)?;
    }
    result
}
