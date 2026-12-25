//! Validate the running services and immutable image identities. Neither the
//! caller nor the local classifier can supply a repository, digest or command.
use super::*;
use semver::Version;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener};

const SERVICE: &str = "com.docker.compose.service";
const HASH: &str = "com.docker.compose.config-hash";

pub(super) struct Change {
    pub service: String,
    pub from: String,
    pub to: String,
    pub version: String,
    pub id: String,
    pub image: String,
    pub started: String,
    pub target: updates::Target,
    pub(super) platform: updates::Platform,
}

fn image_version(local: &Value, tag: &str, immich: bool) -> Result<Option<Version>> {
    let labels = &local["Config"]["Labels"];
    let mut candidates = vec![
        text(&labels["org.opencontainers.image.version"]),
        text(&labels["org.opencontainers.image.ref.name"]),
    ];
    if immich {
        for entry in items(&local["Config"]["Env"]) {
            if let Some(("IMMICH_SOURCE_REF" | "IMMICH_BUILD", value)) = text(entry).split_once('=')
            {
                candidates.push(value);
            }
        }
    }
    let from_label = candidates
        .iter()
        .map(|s| s.strip_prefix("refs/tags/").unwrap_or(s))
        .find_map(config::version);
    let from_tag = config::version(tag);
    if immich && let Some(version) = &from_label {
        ensure!(
            from_tag.as_ref().is_none_or(|v| v == version)
                && tag
                    .strip_prefix('v')
                    .and_then(|v| v.parse::<u64>().ok())
                    .is_none_or(|v| v == version.major),
            "La version Immich de l’image contredit son tag. Vérifiez le déploiement actif."
        );
    }
    Ok(from_label.or(from_tag))
}

pub(super) fn source_version(local: &Value, from: &str, to: &str, immich: bool) -> Result<String> {
    let tag = from.rsplit_once(':').context(STALE)?.1;
    let target = config::version(to.rsplit_once(':').context(STALE)?.1);
    let current = image_version(local, tag, immich)?;
    if immich {
        let v3_alias = tag == "v3" || tag.starts_with("v3-");
        if current.is_none() && v3_alias && target.as_ref().is_some_and(|v| v.major == 4) {
            return Ok("v3".to_owned());
        }
        let major = current
            .as_ref()
            .map(|v| v.major)
            .or_else(|| tag.strip_prefix('v')?.split('-').next()?.parse().ok());
        ensure!(
            !major.is_some_and(|m| m < 3),
            "Passez d’abord à Immich v3 en suivant le guide officiel, puis vérifiez le service avant de migrer vers v4."
        );
        ensure!(
            current.as_ref().is_some_and(|v| (3..=4).contains(&v.major))
                && target.as_ref().is_some_and(|v| v.major == 4),
            "La version active d’Immich doit être vérifiable (v3 ou v4 précise). Vérifiez le tag et les métadonnées de l’image."
        );
    }
    if let (Some(a), Some(b)) = (&current, &target) {
        ensure!(
            a < b,
            "La version cible doit être plus récente que la version active."
        );
    }
    Ok(current.map_or_else(String::new, |v| v.to_string()))
}

fn active(name: &str, service: &str, rows: &Value) -> Result<Value> {
    let mut selected = items(rows)
        .iter()
        .filter(|row| row["Labels"][PROJECT] == name && row["Labels"][SERVICE] == service);
    let id = selected
        .next()
        .context("Un service à migrer est absent. Vérifiez le projet Compose.")?;
    ensure!(
        selected.next().is_none(),
        "Plusieurs répliques ou tâches pour un même service. Utilisez la procédure du projet."
    );
    let info = inspect(text(&id["Id"]))?;
    let labels = &info["Config"]["Labels"];
    ensure!(
        labels[PROJECT] == name
            && labels[SERVICE] == service
            && !text(&labels["com.docker.compose.oneoff"]).eq_ignore_ascii_case("true")
            && info["State"]["Status"] == "running"
            && info["HostConfig"]["AutoRemove"] == false
            && matches!(
                text(&info["State"]["Health"]["Status"]),
                "" | "none" | "healthy"
            ),
        "Les services concernés doivent être en marche et stables. Vérifiez leur état et leurs journaux."
    );
    Ok(info)
}

pub(super) fn model_guard(service: &Value, info: &Value, config_hash: &str) -> Result<()> {
    ensure!(
        info["Config"]["Labels"][HASH] == config_hash
            && config_hash.len() == 64
            && valid_id(config_hash),
        "Le conteneur ne correspond plus au fichier Compose. Vérifiez les changements non déployés et la version de Compose."
    );
    ensure!(
        service.get("build").is_none()
            && service.get("post_start").is_none()
            && service.get("pre_stop").is_none()
            && service.get("provider").is_none()
            && service.get("scale").is_none_or(|v| v == 1)
            && service["deploy"].get("replicas").is_none_or(|v| v == 1),
        "Construction, répliques ou scripts de cycle de vie détectés. Utilisez la procédure du projet."
    );
    ensure!(
        items(&info["Mounts"])
            .iter()
            .filter(|v| v["Type"] == "bind")
            .all(|m| Path::new(text(&m["Source"])).exists()),
        "Un montage est introuvable. Vérifiez le stockage avant toute migration."
    );
    Ok(())
}

// Some Compose v2 versions hash env_file paths for "config --hash" but
// remove them when creating containers. Only accept the alternative hash if
// reloading the expanded, private model yields the exact same configuration.
fn resolved_hashes(name: &str, project: &Project, model: &Value) -> Result<String> {
    let dir = tempfile::Builder::new()
        .prefix("dockpilot-model-")
        .tempdir()?;
    fs::set_permissions(dir.path(), Permissions::from_mode(0o700))?;
    let path = dir.path().join("model.json");
    write_file(
        &path,
        &serde_json::to_string(model)?.replace('$', "$$"),
        None,
    )?;
    let expanded = Project {
        files: vec![path],
        cwd: project.cwd.clone(),
        contents: vec![],
    };
    ensure!(super::model(&expanded, name, None)? == *model, STALE);
    execute(expanded.command(name).args(["config", "--hash", "*"]), 20)
}

pub(super) fn resolve(
    name: &str,
    project: &Project,
    model: &Value,
    plan: &config::Plan,
) -> Result<Vec<Change>> {
    let hashes = execute(project.command(name).args(["config", "--hash", "*"]), 20).context(
        "Vérification de la configuration indisponible. Mettez à jour Docker Compose v2.",
    )?;
    let hashes = hashes
        .lines()
        .filter_map(|s| s.split_once(' '))
        .collect::<BTreeMap<_, _>>();
    let rows = engine("GET", "/containers/json?all=1", None, 10)?;
    let until = Instant::now() + Duration::from_secs(75);
    let mut changes = Vec::new();
    let mut fallback = None;
    for (service, to) in &plan.images {
        let spec = &model["services"][service];
        let info = active(name, service, &rows)?;
        let mut hash = hashes.get(service.as_str()).copied().unwrap_or_default();
        if info["Config"]["Labels"][HASH] != hash {
            let alternative =
                fallback.get_or_insert_with(|| resolved_hashes(name, project, model).ok());
            if let Some(other) = alternative.as_ref().and_then(|output| {
                output
                    .lines()
                    .filter_map(|row| row.split_once(' '))
                    .find_map(|(key, value)| (key == service).then_some(value))
            }) {
                hash = other;
            }
        }
        model_guard(spec, &info, hash)?;
        let from = text(&spec["image"]);
        let previous = updates::reference(from)?;
        let canonical = updates::reference(to)?;
        ensure!(
            previous == updates::reference(text(&info["Config"]["Image"]))?
                && previous.rsplit_once(':').map(|r| r.0)
                    == canonical.rsplit_once(':').map(|r| r.0)
                && previous != canonical,
            STALE
        );
        let image = text(&info["Image"]);
        let local = updates::local_image(image, until)?;
        let version = source_version(&local, &previous, &canonical, plan.immich)?;
        let platform = updates::Platform::active(&info, &local)?;
        let target = updates::resolve_target(&canonical, &platform, until).with_context(|| {
            format!(
                "Image cible de {service} introuvable pour {}. Vérifiez la version et l’accès au registre.",
                platform.selector()
            )
        })?;
        changes.push(Change {
            service: service.clone(),
            from: from.to_owned(),
            to: to.clone(),
            version,
            id: text(&info["Id"]).to_owned(),
            image: image.to_owned(),
            started: text(&info["State"]["StartedAt"]).to_owned(),
            target,
            platform,
        });
    }
    Ok(changes)
}

// Use the same non-blocking locks as the individual update path.
pub(super) fn lock(changes: &[Change]) -> Result<Vec<UnixListener>> {
    let mut locks = Vec::new();
    for c in changes {
        let tag = updates::reference(&c.to)?;
        let key = format!("dockpilot-tag-{:x}", Sha256::digest(tag.as_bytes()));
        locks.push(
            UnixListener::bind_addr(&SocketAddr::from_abstract_name(key.as_bytes())?)
                .context("Une autre mise à jour est déjà en cours. Réessayez plus tard.")?,
        );
    }
    Ok(locks)
}

// Compose up --wait treats an explicit healthcheck with no test (as in
// Immich) differently from an absent healthcheck. Detect a missing inherited
// test while the original containers and configuration are still intact.
pub(super) fn check_health_source(service: &Value, image: &Value) -> Result<()> {
    let check = &service["healthcheck"];
    if check.is_object() && check["disable"] != true && check["test"].is_null() {
        let test = &image["Config"]["Healthcheck"]["Test"];
        ensure!(
            matches!(text(&test[0]), "CMD" | "CMD-SHELL") && !text(&test[1]).is_empty(),
            "La configuration attend un contrôle de santé absent de l’image cible. Vérifiez le tag et le champ healthcheck avant de déployer."
        );
    }
    Ok(())
}

impl Change {
    pub fn pull(&self) -> Result<()> {
        let image = updates::reference(&self.to)?;
        execute(command().args(["pull", "--platform", &self.platform.selector(), &image]), 300)
            .context("Téléchargement impossible. Fichiers et services inchangés. Vérifiez la version et les droits du registre.")?;
        Ok(())
    }

    fn verify_download(&self, service: &Value) -> Result<()> {
        let image = updates::reference(&self.to)?;
        let pulled = decode(execute(command().args(["image", "inspect", &image]), 8)?.as_bytes())?;
        let actual = &pulled[0];
        self.platform.check_download(actual)?;
        check_health_source(service, actual)?;
        let identity = json!({"Image":actual["Id"]});
        ensure!(
            self.target.matches(&identity, actual),
            "L’image téléchargée ne correspond pas au plan. Aucun service modifié. Recommencez la vérification."
        );
        Ok(())
    }
}

pub(super) fn recheck(name: &str, changes: &[Change], model: &Value, stopped: bool) -> Result<()> {
    let rows = engine("GET", "/containers/json?all=1", None, 10)?;
    for change in changes {
        let info = if stopped {
            let current = inspect(&change.id)?;
            ensure!(
                current["State"]["Status"] == "exited" && current["State"]["Running"] == false,
                STALE
            );
            current
        } else {
            active(name, &change.service, &rows)?
        };
        ensure!(
            info["Id"] == change.id
                && info["Image"] == change.image
                && info["State"]["StartedAt"] == change.started,
            STALE
        );
        change.verify_download(&model["services"][&change.service])?;
    }
    Ok(())
}

pub(super) fn deploy(project: &Project, name: &str, changes: &[Change]) -> Result<()> {
    execute(
        project
            .command(name)
            .env("COMPOSE_REMOVE_ORPHANS", "false")
            .args([
                "up",
                "-d",
                "--no-deps",
                "--no-build",
                "--pull",
                "never",
                "--wait",
                "--wait-timeout",
                "120",
            ])
            .args(changes.iter().map(|c| &c.service)),
        180,
    )?;
    // Some images have no healthcheck. Reject a rapid restart loop as well.
    thread::sleep(Duration::from_secs(4));
    let rows = engine("GET", "/containers/json?all=1", None, 10)?;
    for c in changes {
        let info = active(name, &c.service, &rows)?;
        let local = updates::local_image(
            text(&info["Image"]),
            Instant::now() + Duration::from_secs(8),
        )?;
        ensure!(
            info["Id"] != c.id
                && updates::reference(text(&info["Config"]["Image"]))?
                    == updates::reference(&c.to)?
                && c.target.matches(&info, &local)
                && info["RestartCount"] == 0,
            STALE
        );
    }
    Ok(())
}
