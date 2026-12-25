//! A preview binds a proposed Compose edit to the current deployment and the
//! exact remote manifests. Rebuild that plan on apply; never run text or YAML
//! supplied by the UI. No automatic downgrade once an application could have
//! started a database migration.
use super::*;
use sha2::{Digest, Sha256};

mod config;
mod procedures;
mod runtime;
#[cfg(test)]
mod tests;

const STALE: &str = "Le projet, les services ou les images ont changé. Préparez un nouveau plan.";
const SIDE_EFFECT: &str = "La modification affecte d’autres paramètres ou services. Vérifiez le fichier Compose et les variables partagées.";

pub(super) fn dotenv(project: &Project) -> Result<Option<String>> {
    let path = project.cwd.join(".env");
    match fs::symlink_metadata(&path) {
        Ok(_) => Ok(Some(read_file(&path).context(
            "Fichier .env non standard. Vérifiez son emplacement et ses droits.",
        )?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => bail!("Accès au fichier .env refusé."),
    }
}

pub(super) fn model(project: &Project, name: &str, env: Option<&Path>) -> Result<Value> {
    let mut cmd = project.command(name);
    if let Some(path) = env {
        cmd.arg("--env-file").arg(path);
    }
    let raw = execute(cmd.args(["config", "--format", "json"]), 20).context(
        "Configuration Compose invalide. Vérifiez les fichiers et les variables sur le serveur.",
    )?;
    decode(raw.as_bytes())
}

fn staged_model(name: &str, project: &Project, plan: &config::Plan) -> Result<Value> {
    check_texts(&plan.contents, project.files.len())?;
    check_yaml(&plan.contents)?;
    let tmp = tempfile::Builder::new()
        .prefix("dockpilot-check-")
        .tempdir()?;
    fs::set_permissions(tmp.path(), Permissions::from_mode(0o700))?;
    let mut files = vec![];
    for (i, s) in plan.contents.iter().enumerate() {
        let path = tmp.path().join(format!("{i}.yaml"));
        write_file(&path, s, None)?;
        files.push(path);
    }
    let env = tmp.path().join(".env");
    if let Some(text) = &plan.dotenv {
        write_file(&env, text, None)?;
    }
    model(
        &Project {
            files,
            cwd: project.cwd.clone(),
            contents: vec![],
        },
        name,
        plan.dotenv.as_ref().map(|_| env.as_path()),
    )
}

// --env-file controls Compose interpolation. A service with env_file: .env
// still sees the original file when rendering a staged preview, and the new
// value once the write is committed. Permit exactly this one extra change.
fn ensure_delta(before: &Value, after: &Value, plan: &config::Plan, target: &str) -> Result<()> {
    let mut expected = before.clone();
    for (service, image) in &plan.images {
        let spec = &mut expected["services"][service];
        ensure!(spec.is_object(), SIDE_EFFECT);
        spec["image"] = json!(image);
        let variable = &after["services"][service]["environment"]["IMMICH_VERSION"];
        if plan.immich
            && plan.dotenv.is_some()
            && variable == target
            && spec["environment"]["IMMICH_VERSION"].is_string()
        {
            spec["environment"]["IMMICH_VERSION"] = variable.clone();
        }
    }
    ensure!(*after == expected, SIDE_EFFECT);
    Ok(())
}

fn database(model: &Value) -> String {
    model["services"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
        .find_map(|s| {
            let image = text(&s["image"]);
            let base = image.split('@').next()?;
            let normalized = updates::reference(base).ok()?;
            let repo = normalized.rsplit_once(':')?.0;
            (repo.ends_with("/postgres") || repo.ends_with("/pgvecto-rs")).then(|| base.to_owned())
        })
        .unwrap_or_default()
}

fn review(model: &Value, plan: &config::Plan, changes: &[runtime::Change], target: &str) -> Value {
    let mut warnings = Vec::new();
    let mut cache = false;
    let mut version = "";
    let mut images = vec![];
    for c in changes {
        if !plan.immich || c.to.starts_with("ghcr.io/immich-app/immich-server:") {
            version = &c.version;
            cache = items(&model["services"][&c.service]["volumes"])
                .iter()
                .any(|v| v["target"] == "/cache" && v["read_only"] != true);
        }
        images.push(json!({"service":c.service,"from":c.from,"to":c.to,"digest":c.target.config}));
    }
    let db = if plan.immich {
        database(model)
    } else {
        String::new()
    };
    if plan.immich {
        if !db.to_ascii_lowercase().contains("vectorchord") {
            warnings.push(
                "Confirmez que VectorChord 0.4 ou plus récent est actif sur la base de données.",
            );
        }
        if !cache {
            warnings.push("Montage /cache absent ou en lecture seule. Immich recommande un SSD local pour le cache.");
        }
    } else if version.is_empty() || config::version(target).is_none() {
        warnings.push("Comparaison automatique impossible. Vérifiez l’ordre des versions et les paliers obligatoires.");
    }
    json!({"target":target,"immich":plan.immich,"version":version,"images":images,
        "envChanged":plan.dotenv.is_some(),"warnings":warnings,"database":db,"cache":cache})
}

// The approval token is only an optimistic concurrency check. The project,
// resolved values and hashes of running containers never leave the server.
fn token(
    req: &Request,
    p: &Value,
    project: &Project,
    env: Option<&str>,
    model: &Value,
    plan: &config::Plan,
    changes: &[runtime::Change],
) -> Result<String> {
    let mut hash = Sha256::new();
    let revision = (
        "dockpilot-migrate-v1",
        &req.name,
        &req.files,
        &p["service"],
        &p["target"],
        &project.cwd,
        &project.contents,
        env,
        model,
        &plan.contents,
        &plan.dotenv,
        &plan.images,
    );
    // Keep length/field boundaries unambiguous without logging expanded secrets.
    serde_json::to_writer(&mut hash, &revision)?;
    for c in changes {
        serde_json::to_writer(
            &mut hash,
            &(
                &c.service,
                &c.id,
                &c.image,
                &c.started,
                &c.version,
                &c.target.config,
                &c.target.manifest,
            ),
        )?;
    }
    Ok(format!("{:x}", hash.finalize()))
}

struct Edit<'a> {
    path: PathBuf,
    old: &'a str,
    new: &'a str,
}

fn commit(
    saved: &Path,
    project: &Project,
    env: Option<&str>,
    plan: &config::Plan,
    validate: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let mut edits = vec![];
    for (i, path) in project.files.iter().enumerate() {
        let old = &project.contents[i];
        let new = &plan.contents[i];
        if old != new {
            edits.push(Edit {
                path: path.clone(),
                old,
                new,
            });
        }
    }
    if let Some(new) = plan.dotenv.as_deref() {
        let old = env.context(STALE)?;
        edits.push(Edit {
            path: project.cwd.join(".env"),
            old,
            new,
        });
    }
    ensure!(!edits.is_empty(), STALE);
    let mut written = 0;
    let result = (|| -> Result<()> {
        for edit in &edits {
            write_file(&edit.path, edit.new, Some(edit.old))?;
            written += 1;
        }
        validate()
    })();
    if let Err(e) = result {
        // Never overwrite concurrent user changes, including while rolling
        // back. This path is only reached before the first compose up.
        let mut complete = true;
        for edit in edits[..written].iter().rev() {
            complete &= write_file(&edit.path, edit.old, Some(edit.new)).is_ok();
        }
        ensure!(
            complete,
            "Restauration incomplète. Aucun démarrage demandé. Contrôlez les fichiers et la sauvegarde {}.",
            saved.display()
        );
        bail!("{e} Aucun déploiement lancé.");
    }
    Ok(())
}

fn validate_request(req: &Request, p: &Value) -> Result<bool> {
    let apply = match req.action.as_str() {
        "preview" => false,
        "apply" => true,
        _ => bail!("Étape de migration inconnue."),
    };
    let service = text(&p["service"]);
    let target = text(&p["target"]);
    ensure!(
        !req.files.is_empty()
            && object_name(service)
            && service.len() <= 128
            && object_name(target)
            && target.len() <= 128
            && req.contents.is_empty()
            && req.originals.is_empty(),
        "Sélectionnez un service Compose et un tag de version précis."
    );
    if apply {
        let t = text(&p["token"]);
        ensure!(
            t.len() == 64
                && valid_id(t)
                && req.confirm.as_ref() == Some(&req.name)
                && p["backupConfirmed"] == true
                && p["checksConfirmed"] == true,
            "Vérifiez le plan, vos sauvegardes et les prérequis, puis confirmez le nom du projet."
        );
    }
    Ok(apply)
}

pub(super) fn handle(req: &Request, p: &Value, root: &Path) -> Result<Value> {
    let apply = validate_request(req, p)?;
    let name = &req.name;
    let state = root.join("state").join(name);
    let manifest = state.join("project.json");
    let _project_lock = if apply {
        for path in [root, &root.join("state"), &state] {
            protected_dir(path)?;
        }
        let lock = File::open(&state)?;
        FileExt::try_lock_exclusive(&lock)
            .context("Ce projet est déjà en cours de modification.")?;
        Some(lock)
    } else {
        None
    };
    let project = Project::load(req, root, &manifest)?;
    let env = dotenv(&project)?;
    let original = model(&project, name, None)?;
    let service = text(&p["service"]);
    let raw = text(&p["target"]);
    let plan = config::plan(&project.contents, env.as_deref(), &original, service, raw)?;
    ensure!(
        (1..=2).contains(&plan.images.len())
            && plan.images.contains_key(service)
            && plan.images.keys().all(|s| object_name(s) && s.len() <= 128),
        "Services Compose non identifiables."
    );
    let target = if plan.immich {
        format!("v{}", raw.trim_start_matches('v'))
    } else {
        raw.to_owned()
    };
    let staged = staged_model(name, &project, &plan)?;
    ensure_delta(&original, &staged, &plan, &target)?;
    let changes = runtime::resolve(name, &project, &original, &plan)?;
    let group = safety::Group::prepare(name, &original, &state)?;
    let revision = group.bind(&token(
        req,
        p,
        &project,
        env.as_deref(),
        &original,
        &plan,
        &changes,
    )?)?;
    if !apply {
        let mut response = review(&original, &plan, &changes, &target);
        response["token"] = json!(revision);
        response["yamlChanged"] = json!(plan.contents != project.contents);
        response["dataBackup"] = group.summary();
        let change = changes
            .iter()
            .find(|c| c.service == service)
            .context(STALE)?;
        response["procedures"] = procedures::fetch(&change.from, &change.version, &target);
        return Ok(response);
    }
    ensure!(p["token"] == revision, STALE);
    let _locks = runtime::lock(&changes)?;
    // Acquire and verify every image before allowing a single project write.
    for change in &changes {
        change.pull()?;
    }
    ensure!(
        Project::load(req, root, &manifest)? == project
            && dotenv(&project)? == env
            && model(&project, name, None)? == original,
        STALE
    );
    runtime::recheck(name, &changes, &original, false)?;
    let targets = changes
        .iter()
        .map(|c| c.service.as_str())
        .collect::<Vec<_>>();
    group.protect(&state, &project, env.as_deref(), &targets, |backup, guard| {
        // Copying a photo library may take hours. Check the original files
        // and the exact downloaded manifests again before the first edit.
        ensure!(Project::load(req, root, &manifest)? == project
            && dotenv(&project)? == env && model(&project, name, None)? == original, STALE);
        runtime::recheck(name, &changes, &original, guard.stopped())?;
        commit(backup, &project, env.as_deref(), &plan, || {
            ensure!(
                Project::load(req, root, &manifest)?.contents == plan.contents
                    && dotenv(&project)?.as_ref() == plan.dotenv.as_ref().or(env.as_ref()),
                STALE
            );
            ensure_delta(&original, &model(&project, name, None)?, &plan, &target)?;
            runtime::recheck(name, &changes, &original, guard.stopped())?;
            save_json(
                &manifest,
                &json!({"name":name,"files":project.files,"directory":project.cwd}),
            )
        })?;
        guard.handoff();
        runtime::deploy(&project, name, &changes).context(
            "Déploiement possiblement partiel. Vérifiez les services, la base et les journaux avant toute autre action. Pas de retour automatique après démarrage."
        )?;
        Ok(json!({"message":format!("Migration vers {target} effectuée. Services en marche. Vérifiez le fonctionnement de l’application."),"backup":backup}))
    })
}
