mod archive;
mod migration;
pub(super) mod safety;
mod verify;

use super::*;
use fs2::FileExt;
use serde::Deserialize;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, fchown};
use std::path::PathBuf;
use tempfile::NamedTempFile;

#[derive(Deserialize)]
struct Request {
    name: String,
    files: Vec<String>,
    #[serde(default)]
    action: String,
    #[serde(default)]
    contents: Vec<String>,
    #[serde(default)]
    originals: Vec<String>,
    confirm: Option<String>,
}

pub(super) fn valid_files(name: &str, files: &[String]) -> bool {
    name.len() <= 128
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
        && files.len() <= 16
        && files.iter().collect::<HashSet<_>>().len() == files.len()
        && files.iter().all(|s| {
            s.starts_with('/')
                && s.len() <= 4096
                && !s.contains(|c: char| c.is_control() || c == ',')
                && s.split('/').skip(1).all(|p| !matches!(p, "" | "." | ".."))
                && !matches!(s.split('/').nth(1), Some("proc" | "dev" | "sys" | "run"))
                && Path::new(s)
                    .extension()
                    .and_then(|v| v.to_str())
                    .is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml")
                    })
        })
}

fn check_texts(texts: &[String], count: usize) -> Result<()> {
    ensure!(
        texts.len() == count
            && texts.iter().all(|s| !s.contains('\0'))
            && texts.iter().map(|s| s.len()).sum::<usize>() <= 4 * MIB,
        "Fichiers Compose incomplets ou projet trop volumineux (4 Mo maximum)."
    );
    Ok(())
}

pub(super) fn check_yaml(contents: &[String]) -> Result<()> {
    // Refuse to turn untrusted container labels into an arbitrary YAML reader.
    // Parse before returning any content and report only a location on errors.
    for (i, s) in contents.iter().enumerate() {
        let doc = serde_yaml::from_str::<serde_yaml::Value>(s).map_err(|e| {
            let line = e.location().map_or(1, |p| p.line());
            anyhow!("YAML invalide dans le fichier {}, ligne {line}.", i + 1)
        })?;
        let map = doc
            .as_mapping()
            .context("Le fichier indiqué ne correspond pas à un projet Compose.")?;
        ensure!(
            i > 0 || map.contains_key("services") || map.contains_key("include"),
            "Aucun service ou fichier inclus dans la configuration Compose."
        );
        for key in map.keys() {
            let k = key.as_str().unwrap_or_default();
            ensure!(
                k.starts_with("x-")
                    || matches!(
                        k,
                        "version"
                            | "name"
                            | "services"
                            | "include"
                            | "networks"
                            | "volumes"
                            | "configs"
                            | "secrets"
                            | "models"
                            | "<<"
                    ),
                "Le fichier indiqué ne correspond pas à un projet Compose."
            );
        }
    }
    Ok(())
}

fn protected_dir(path: &Path) -> Result<()> {
    if !path.exists() {
        DirBuilder::new()
            .mode(0o700)
            .create(path)
            .context("Impossible de créer le répertoire DockPilot.")?;
    }
    let m = fs::symlink_metadata(path)?;
    // SAFETY: geteuid has no preconditions or side effects.
    let uid = unsafe { libc::geteuid() };
    ensure!(
        m.is_dir() && path.canonicalize()? == path && m.uid() == uid && (m.mode() & 0o022) == 0,
        "Le dossier DockPilot doit appartenir au compte SSH et être protégé en écriture."
    );
    Ok(())
}

pub(super) fn read_file(path: &Path) -> Result<String> {
    ensure!(
        path.canonicalize().is_ok_and(|p| p == path),
        "Fichier manquant ou lien symbolique refusé."
    );
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .context("Fichier inaccessible. Vérifiez les droits du compte SSH.")?;
    let m = file.metadata()?;
    ensure!(
        m.is_file() && m.nlink() == 1 && m.len() <= 8 * MIB as u64,
        "Fichier non standard, lié ou trop volumineux."
    );
    let mut data = String::new();
    file.take(8 * MIB as u64 + 1)
        .read_to_string(&mut data)
        .context("Fichier UTF-8 requis.")?;
    ensure!(data.len() <= 8 * MIB, "Fichier trop volumineux.");
    Ok(data)
}

pub(super) fn write_file(path: &Path, text: &str, original: Option<&str>) -> Result<()> {
    let dir = path.parent().context("Répertoire manquant.")?;
    ensure!(dir.canonicalize()? == dir, "Lien symbolique refusé.");
    let mut staged = NamedTempFile::new_in(dir)?;
    staged.write_all(text.as_bytes())?;
    if let Some(old) = original {
        ensure!(
            read_file(path)? == old,
            "Fichier modifié sur le serveur. Rechargez le projet."
        );
        let meta = fs::symlink_metadata(path)?;
        ensure!(meta.is_file(), "Lien symbolique refusé.");
        fchown(staged.as_file(), Some(meta.uid()), Some(meta.gid()))?;
        staged
            .as_file()
            .set_permissions(Permissions::from_mode(meta.mode() & 0o777))?;
        staged.as_file().sync_all()?;
        staged
            .persist(path)
            .map_err(|_| anyhow!("Remplacement du fichier impossible."))?;
    } else {
        staged.as_file().sync_all()?;
        staged
            .persist_noclobber(path)
            .map_err(|_| anyhow!("Le fichier existe déjà ou ne peut pas être créé."))?;
    }
    Ok(())
}

fn save_json(path: &Path, data: &Value) -> Result<()> {
    let value = serde_json::to_string(data)?;
    ensure!(
        value.len() <= 8 * MIB,
        "Sauvegarde trop volumineuse (8 Mo maximum)."
    );
    let original = path.exists().then(|| read_file(path)).transpose()?;
    write_file(path, &value, original.as_deref())
}

pub(super) fn add_saved(root: &Path, groups: &mut BTreeMap<String, Value>) {
    let dir = root.join("state");
    if !dir.canonicalize().is_ok_and(|p| p == dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if groups.contains_key(&name) || !valid_files(&name, &[]) {
            continue;
        }
        let path = entry.path().join("project.json");
        let Ok(raw) = read_file(&path) else {
            continue;
        };
        let Ok(saved) = serde_json::from_str::<Request>(&raw) else {
            continue;
        };
        if name == saved.name && !saved.files.is_empty() && valid_files(&name, &saved.files) {
            groups.insert(name, json!(saved.files));
        }
    }
}

#[derive(PartialEq)]
struct Project {
    files: Vec<PathBuf>,
    cwd: PathBuf,
    contents: Vec<String>,
}

impl Project {
    fn load(req: &Request, root: &Path, manifest: &Path) -> Result<Self> {
        let name = &req.name;
        let containers = engine("GET", "/containers/json?all=1", None, 20)?;
        let mut live = HashSet::new();
        let mut directories = HashSet::new();
        for row in items(&containers) {
            let labels = &row["Labels"];
            if labels[PROJECT] != name.as_str() {
                continue;
            }
            live.insert(text(&labels[FILES]));
            let work = text(&labels[WORKDIR]);
            if !work.is_empty() {
                directories.insert(work);
            }
        }
        let stored = if manifest.exists() {
            decode(read_file(manifest)?.as_bytes())?
        } else {
            Value::Null
        };
        if req.files.is_empty() {
            let cwd = root.join("projects").join(name);
            let dest = cwd.join("compose.yaml");
            ensure!(
                live.is_empty() && stored.is_null() && !dest.exists(),
                "Un projet de ce nom existe déjà."
            );
            return Ok(Self {
                files: vec![dest],
                cwd,
                contents: vec![],
            });
        }
        let matches = if live.is_empty() {
            stored["name"] == name.as_str() && stored["files"] == json!(req.files)
        } else {
            live.len() == 1 && live.contains(req.files.join(",").as_str())
        };
        ensure!(
            matches,
            "Les chemins du projet ne correspondent plus à Docker. Actualisez la liste."
        );
        ensure!(
            directories.len() <= 1,
            "Répertoire de travail Compose ambigu."
        );
        let files: Vec<_> = req.files.iter().map(PathBuf::from).collect();
        let cwd = directories
            .into_iter()
            .next()
            .or_else(|| stored["directory"].as_str())
            .map(PathBuf::from)
            .unwrap_or_else(|| files[0].parent().unwrap_or(Path::new("/")).to_owned());
        ensure!(
            cwd.is_absolute() && cwd.is_dir() && cwd.canonicalize()? == cwd,
            "Répertoire Compose introuvable ou lié."
        );
        let mut contents = vec![];
        let mut total = 0;
        for path in &files {
            let content = read_file(path)?;
            total += content.len();
            ensure!(total <= 4 * MIB, "Projet trop volumineux (4 Mo maximum).");
            contents.push(content);
        }
        check_yaml(&contents)?;
        Ok(Self {
            files,
            cwd,
            contents,
        })
    }

    fn command(&self, name: &str) -> Command {
        let mut cmd = command();
        cmd.current_dir(&self.cwd)
            .args(["compose", "--project-name", name, "--project-directory"])
            .arg(&self.cwd);
        for path in &self.files {
            cmd.arg("--file").arg(path);
        }
        cmd
    }

    fn run(&self, name: &str, args: &[&str]) -> Result<String> {
        let message = match args[0] {
            "config" => {
                "Configuration Compose invalide. Vérifiez les services, les fichiers et les variables."
            }
            "pull" => "Téléchargement impossible. Vérifiez le registre et les versions.",
            "up" => "Déploiement interrompu. Vérifiez les services et leurs journaux.",
            _ => "Arrêt incomplet. Vérifiez les services du projet.",
        };
        execute(self.command(name).args(args), 420).context(message)
    }

    fn staged(&self, contents: &[String]) -> Result<(tempfile::TempDir, Self)> {
        check_texts(contents, self.files.len())?;
        check_yaml(contents)?;
        let tmp = tempfile::Builder::new().prefix("dockpilot-").tempdir()?;
        fs::set_permissions(tmp.path(), Permissions::from_mode(0o700))?;
        let mut files = vec![];
        for (i, s) in contents.iter().enumerate() {
            let f = tmp.path().join(format!("{i}.yaml"));
            write_file(&f, s, None)?;
            files.push(f);
        }
        let cwd = if self.cwd.is_dir() {
            self.cwd.clone()
        } else {
            tmp.path().to_owned()
        };
        Ok((
            tmp,
            Self {
                files,
                cwd,
                contents: vec![],
            },
        ))
    }
}

fn remove_unused_volume(name: &str, alias: &str, volume: &Value) -> Result<()> {
    let key = text(&volume["name"]);
    ensure!(
        object_name(key) && matches!(volume["external"], Value::Null | Value::Bool(false)),
        "Volume externe."
    );
    let inspect = decode(cli(&["volume", "inspect", key])?.as_bytes())?;
    let v = &inspect[0];
    ensure!(
        v["Name"] == key
            && v["Driver"] == "local"
            && (v["Options"].is_null()
                || v["Options"].as_object().is_some_and(|map| map.is_empty()))
            && v["Labels"][PROJECT] == name
            && v["Labels"]["com.docker.compose.volume"] == alias,
        "Volume non attribuable au projet."
    );
    ensure!(
        cli(&[
            "container",
            "ls",
            "-aq",
            "--filter",
            &format!("volume={key}")
        ])?
        .trim()
        .is_empty(),
        "Volume encore utilisé."
    );
    // Engine performs a final in-use check, including stopped containers.
    cli(&["volume", "rm", key])?;
    Ok(())
}

pub(super) fn handle(op: &str, p: &Value, root: &Path) -> Result<Value> {
    if op == "recovery" {
        return archive::recovery::handle(root, p);
    }
    let req: Request =
        serde_json::from_value(p.clone()).context("Paramètres Compose incomplets.")?;
    let name = &req.name;
    ensure!(
        valid_files(name, &req.files),
        "Nom ou chemins Compose invalides."
    );
    if op == "composeMigrate" {
        return migration::handle(&req, p, root);
    }
    let new = req.files.is_empty();
    let action = req.action.as_str();
    if op == "composeRead" {
        ensure!(!new, "Aucun fichier Compose vérifiable pour ce projet.");
    } else {
        ensure!(
            matches!(action, "validate" | "deploy")
                || (!new && matches!(action, "update" | "down" | "purge" | "restore")),
            "Action Compose inconnue."
        );
        ensure!(
            action != "purge" || req.confirm.as_ref() == Some(name),
            "Confirmez le nom exact du projet."
        );
        check_texts(&req.contents, req.files.len().max(1))?;
        check_texts(&req.originals, req.files.len())?;
        if matches!(action, "validate" | "deploy" | "update") {
            check_yaml(&req.contents)?;
        }
    }
    let state = root.join("state").join(name);
    let manifest = state.join("project.json");
    let backup = state.join("previous.json");
    let project = Project::load(&req, root, &manifest)?;
    if op == "composeRead" {
        return Ok(json!({"contents":project.contents}));
    }
    ensure!(
        req.originals == project.contents,
        "Le projet a changé sur le serveur. Rechargez les fichiers."
    );
    cli(&["compose", "version", "--short"])
        .context("Le module Docker Compose v2 est requis sur le serveur.")?;
    let descriptor = json!({"name":name,"files":project.files,"directory":project.cwd});
    ensure!(
        serde_json::to_vec(&descriptor)?.len() < 8192,
        "Chemins Compose trop longs."
    );
    if action == "validate" {
        let (_temporary, staged) = project.staged(&req.contents)?;
        staged.run(name, &["config", "--quiet"])?;
        return Ok(json!("Configuration Compose valide."));
    }
    for path in [root, &root.join("state"), &state] {
        protected_dir(path)?;
    }
    if new {
        protected_dir(&root.join("projects"))?;
        protected_dir(&project.cwd)?;
    }
    // Serialize writes from independent SSH sessions and check optimistic
    // concurrency once more after acquiring the lock.
    let lock = File::open(&state)?;
    FileExt::try_lock_exclusive(&lock).context("Ce projet est déjà en cours de modification.")?;
    ensure!(
        Project::load(&req, root, &manifest)? == project,
        "Projet modifié. Rechargez les fichiers."
    );
    if matches!(action, "down" | "purge") {
        let model = if action == "purge" {
            decode(
                project
                    .run(name, &["config", "--format", "json"])?
                    .as_bytes(),
            )?
        } else {
            Value::Null
        };
        save_json(&manifest, &descriptor)?;
        project.run(name, &["down"])?;
        if action == "down" {
            return Ok(json!("Projet arrêté. Fichiers et volumes conservés."));
        }
        let (mut removed, mut kept) = (0, 0);
        if let Some(volumes) = model["volumes"].as_object() {
            for (alias, volume) in volumes {
                if remove_unused_volume(name, alias, volume).is_ok() {
                    removed += 1
                } else {
                    kept += 1
                }
            }
        }
        return Ok(json!(format!(
            "Projet arrêté. Volumes supprimés : {removed}. Conservés ou absents : {kept}."
        )));
    }
    let desired = if action == "restore" {
        ensure!(backup.exists(), "Aucune sauvegarde de ce projet.");
        let previous = decode(read_file(&backup)?.as_bytes())?;
        ensure!(
            previous["files"] == json!(req.files),
            "La sauvegarde ne correspond plus aux fichiers du projet."
        );
        serde_json::from_value(previous["contents"].clone()).context("Sauvegarde illisible.")?
    } else {
        req.contents.clone()
    };
    let (_temporary, staged) = project.staged(&desired)?;
    let mut plan = verify::Plan::prepare(&staged, name, action == "update")?;
    if !new && project.contents != desired {
        save_json(
            &backup,
            &json!({"files":req.files,"contents":project.contents}),
        )?;
    }
    let mut apply = |mut guard: Option<&mut safety::Suspension<'_>>| -> Result<()> {
        let mut changed = vec![];
        let mut launched = false;
        let result = (|| -> Result<()> {
            for (i, f) in project.files.iter().enumerate() {
                let original = project.contents.get(i).map(String::as_str);
                if original != Some(desired[i].as_str()) {
                    write_file(f, &desired[i], original)?;
                    changed.push(i);
                }
            }
            save_json(&manifest, &descriptor)?;
            plan.recheck(&project, name, action == "update")?;
            let mut up = vec!["up", "-d"];
            if action == "update" {
                up.extend(["--pull", "never"]);
                guard.as_mut().context("Sauvegarde manquante.")?.handoff();
            }
            launched = true;
            project.run(name, &up)?;
            plan.wait(&project, name)
        })();
        // Preserve the deployed files once a new writer may have run.
        if launched {
            return result.map_err(|e|anyhow!("{e} Vérifiez les données avant toute reprise. Aucun retour automatique après lancement."));
        }
        if result.is_err() && !new && !changed.is_empty() {
            for i in changed {
                write_file(&project.files[i], &project.contents[i], Some(&desired[i])).context(
                    "Restauration incomplète. Vérifiez les fichiers et la sauvegarde du projet.",
                )?;
            }
            bail!(
                "Échec du déploiement. Fichiers restaurés. Vérifiez les services avant de réessayer."
            );
        }
        result
    };
    if action == "update" {
        let env = migration::dotenv(&project)?;
        let model = migration::model(&project, name, None)?;
        let group = safety::Group::prepare(name, &model, &state)?;
        return group.protect(&state, &project, env.as_deref(), &[], |saved, guard| {
            ensure!(
                Project::load(&req, root, &manifest)? == project
                    && migration::dotenv(&project)? == env
                    && migration::model(&project, name, None)? == model,
                "Le projet a changé pendant la sauvegarde."
            );
            apply(Some(guard))?;
            Ok(json!(format!(
                "Images actualisées et services vérifiés. Sauvegarde dans {}.",
                saved.display()
            )))
        });
    }
    apply(None)?;
    Ok(json!(match action {
        "restore" => "Configuration restaurée et services vérifiés.",
        _ => "Projet déployé et services vérifiés.",
    }))
}
