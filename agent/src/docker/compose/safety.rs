//! Cold backups use the engine's *actual* mounts, never paths from the client.
//! While a project is stopped the original containers are still addressable
//! by ID. Resume only those we stopped, and never retry old writers once a
//! new application might have changed the database schema.
use super::*;
use sha2::{Digest, Sha256};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener};

const SERVICE: &str = "com.docker.compose.service";
const DRIFT: &str = "Les conteneurs ou les montages ont changé. Vérifiez le projet et réessayez.";
const SHARED: &str = "Un autre conteneur peut écrire dans ces données. Arrêtez-le ou utilisez la procédure du projet complet.";

fn writable(v: &Value) -> impl Iterator<Item = &Value> {
    items(&v["Mounts"])
        .iter()
        .filter(|m| m["RW"] != false && matches!(text(&m["Type"]), "volume" | "bind"))
}

fn overlaps(a: &Value, b: &Value) -> bool {
    if !text(&a["Name"]).is_empty() && a["Name"] == b["Name"] {
        return true;
    }
    let a = Path::new(text(&a["Source"]));
    let b = Path::new(text(&b["Source"]));
    // A socket is not an archived storage tree.
    if !a.is_absolute()
        || !b.is_absolute()
        || a.metadata().is_ok_and(|m| !m.is_dir() && !m.is_file())
    {
        return false;
    }
    if a.starts_with(b) || b.starts_with(a) {
        return true;
    }
    // A different container may reach the same directory through a symlink.
    if b.canonicalize()
        .is_ok_and(|p| p.starts_with(a) || a.starts_with(p))
    {
        return true;
    }
    a.metadata()
        .ok()
        .zip(b.metadata().ok())
        .is_some_and(|(x, y)| (x.dev(), x.ino()) == (y.dev(), y.ino()))
}

fn exclusive(containers: &[Value], rows: &Value) -> Result<()> {
    for row in rows.as_array().context(DRIFT)? {
        if containers.iter().any(|c| c["Id"] == row["Id"])
            || matches!(text(&row["State"]), "exited" | "created" | "dead")
        {
            continue;
        }
        ensure!(
            !writable(row).any(|other| containers
                .iter()
                .flat_map(writable)
                .any(|m| overlaps(m, other))),
            SHARED
        );
    }
    Ok(())
}

fn rows() -> Result<Value> {
    engine("GET", "/containers/json?all=1", None, 15)
}

fn clean_stop(info: &Value) -> Result<()> {
    let state = &info["State"];
    ensure!(
        state["Status"] == "exited"
            && state["Running"] == false
            && state["OOMKilled"] == false
            && matches!(state["ExitCode"].as_i64(), Some(0 | 143 | 130)),
        "Arrêt forcé ou anormal. Impossible de garantir la cohérence des données. Vérifiez les journaux du service."
    );
    Ok(())
}

fn guard_writers(previous: &[Value], name: Option<&str>, stopped: bool) -> Result<()> {
    let current = rows()?;
    exclusive(previous, &current)?;
    if let Some(name) = name {
        ensure!(
            items(&current)
                .iter()
                .filter(|c| c["Labels"][PROJECT] == name)
                .count()
                == previous.len(),
            DRIFT
        );
    }
    for old in previous {
        let now = inspect(text(&old["Id"]))?;
        ensure!(
            old["Id"] == now["Id"]
                && old["Image"] == now["Image"]
                && old["Name"] == now["Name"]
                && old["State"]["StartedAt"] == now["State"]["StartedAt"]
                && items(&old["Mounts"]).len() == items(&now["Mounts"]).len()
                && items(&old["Mounts"])
                    .iter()
                    .all(|m| items(&now["Mounts"]).contains(m)),
            DRIFT
        );
        if stopped && old["State"]["Status"] == "running" {
            clean_stop(&now)?;
        } else {
            ensure!(old["State"]["Status"] == now["State"]["Status"], DRIFT);
        }
    }
    Ok(())
}

fn private_dir(state: &Path, prefix: &str) -> Result<tempfile::TempDir> {
    let dir = tempfile::Builder::new().prefix(prefix).tempdir_in(state)?;
    fs::set_permissions(dir.path(), Permissions::from_mode(0o700))?;
    write_file(&dir.path().join(".pending"), "1", None)?;
    Ok(dir)
}

fn finish(dir: tempfile::TempDir, state: &Path) -> Result<PathBuf> {
    fs::remove_file(dir.path().join(".pending"))?;
    File::open(dir.path())?.sync_all()?;
    let saved = dir.keep();
    File::open(state)?.sync_all()?;
    Ok(saved)
}

pub(in crate::docker) struct Single {
    plan: archive::Plan,
    state: PathBuf,
}

impl Single {
    pub(in crate::docker) fn prepare(info: &Value) -> Result<Option<Self>> {
        if writable(info).next().is_none() {
            return Ok(None);
        }
        let root = Path::new(ROOT);
        let state = root.join("backups");
        protected_dir(root)?;
        protected_dir(&state)?;
        let containers = std::slice::from_ref(info);
        exclusive(containers, &rows()?)?;
        let plan = archive::plan(containers, &state)?;
        Ok((plan.summary()["count"] != 0).then_some(Self { plan, state }))
    }

    pub(in crate::docker) fn save(&self, info: &Value) -> Result<PathBuf> {
        let dir = private_dir(
            &self.state,
            &format!("update-{}-", &text(&info["Id"])[..12]),
        )?;
        let containers = std::slice::from_ref(info);
        guard_writers(containers, None, true)?;
        self.plan.save(dir.path())?;
        guard_writers(containers, None, true)?;
        finish(dir, &self.state)
    }
}

fn service(c: &Value) -> &str {
    text(&c["Config"]["Labels"][SERVICE])
}

// Reverse this order when stopping. A dependency that is already stopped
// must stay stopped. Compose's resolved model always uses object depends_on.
fn startup_order(containers: &[Value], model: &Value) -> Result<Vec<usize>> {
    let mut pending = Vec::new();
    for (i, c) in containers.iter().enumerate() {
        let spec = &model["services"][service(c)];
        ensure!(
            object_name(service(c))
                && spec.is_object()
                && !text(&c["Config"]["Labels"]["com.docker.compose.oneoff"])
                    .eq_ignore_ascii_case("true")
                && matches!(
                    text(&c["State"]["Status"]),
                    "running" | "exited" | "created"
                )
                && c["HostConfig"]["AutoRemove"] == false
                && spec.get("pre_stop").is_none()
                && spec.get("post_start").is_none(),
            "Service absent du projet, temporaire, instable ou avec des scripts de cycle de vie. Vérifiez le projet avant la sauvegarde."
        );
        if c["State"]["Status"] == "running" {
            pending.push(i);
        }
    }
    let mut ordered = Vec::new();
    while !pending.is_empty() {
        let index = pending
            .iter()
            .position(|&i| {
                let deps = &model["services"][service(&containers[i])]["depends_on"];
                !pending
                    .iter()
                    .any(|&p| deps.get(service(&containers[p])).is_some())
            })
            .context("Dépendances Compose circulaires. Sauvegarde annulée.")?;
        ordered.push(pending.remove(index));
    }
    Ok(ordered)
}

pub(super) struct Group {
    name: String,
    containers: Vec<Value>,
    order: Vec<usize>,
    plan: archive::Plan,
}

impl Group {
    pub(super) fn prepare(name: &str, model: &Value, state: &Path) -> Result<Self> {
        let rows = rows()?;
        let mut containers = Vec::new();
        for row in items(&rows).iter().filter(|r| r["Labels"][PROJECT] == name) {
            ensure!(
                containers.len() < 64,
                "Sauvegarde limitée à 64 conteneurs par projet."
            );
            let mut info = inspect(text(&row["Id"]))?;
            ensure!(
                info["Config"]["Labels"][PROJECT] == name && info["Mounts"].is_array(),
                DRIFT
            );
            if let Some(mounts) = info["Mounts"].as_array_mut() {
                mounts.sort_by(|a, b| text(&a["Destination"]).cmp(text(&b["Destination"])));
            }
            containers.push(info);
        }
        ensure!(
            !containers.is_empty(),
            "Aucun conteneur pour identifier les données à sauvegarder."
        );
        containers.sort_by(|a, b| text(&a["Id"]).cmp(text(&b["Id"])));
        exclusive(&containers, &rows)?;
        let plan = archive::plan(&containers, state)?;
        let order = if plan.summary()["count"] == 0 {
            Vec::new()
        } else {
            startup_order(&containers, model)?
        };
        Ok(Self {
            name: name.into(),
            containers,
            order,
            plan,
        })
    }

    pub(super) fn summary(&self) -> Value {
        let mut summary = self.plan.summary();
        summary["services"] = json!(
            self.order
                .iter()
                .rev()
                .map(|&i| service(&self.containers[i]))
                .collect::<Vec<_>>()
        );
        summary
    }

    pub(super) fn bind(&self, revision: &str) -> Result<String> {
        let mut h = Sha256::new();
        h.update(revision);
        for c in &self.containers {
            serde_json::to_writer(
                &mut h,
                &(
                    &c["Id"],
                    &c["Image"],
                    &c["State"]["StartedAt"],
                    &c["State"]["Status"],
                    &c["Mounts"],
                    &c["Name"],
                    service(c),
                ),
            )?;
        }
        serde_json::to_writer(&mut h, &(&self.order, &self.plan.summary()["count"]))?;
        Ok(format!("{:x}", h.finalize()))
    }

    /// Keep every affected ID locked until handoff to Compose finishes.
    pub(super) fn protect<T>(
        &self,
        state: &Path,
        project: &Project,
        env: Option<&str>,
        targets: &[&str],
        action: impl FnOnce(&Path, &mut Suspension<'_>) -> Result<T>,
    ) -> Result<T> {
        let mut locks = Vec::new();
        for c in &self.containers {
            let key = format!("dockpilot-update-{}", text(&c["Id"]));
            locks.push(
                UnixListener::bind_addr(&SocketAddr::from_abstract_name(key.as_bytes())?)
                    .context("Une autre mise à jour est déjà en cours dans le projet.")?,
            );
        }
        let dir = private_dir(
            state,
            if targets.is_empty() {
                "update-"
            } else {
                "migration-"
            },
        )?;
        save_configuration(dir.path(), project, env)?;
        let mut guard = Suspension {
            stopped: Vec::new(),
        };
        let result = (|| {
            guard_writers(&self.containers, Some(&self.name), false)?;
            for &i in self.order.iter().rev() {
                let info = &self.containers[i];
                let id = text(&info["Id"]);
                guard.stopped.push(info);
                execute(command().args(["stop", "--timeout", "90", id]), 110)
                    .context("Arrêt incomplet pendant la sauvegarde. Contrôlez le projet.")?;
                clean_stop(&inspect(id)?)?;
            }
            let check = || guard_writers(&self.containers, Some(&self.name), true);
            check()?;
            self.plan.save(dir.path())?;
            check()?;
            let saved = finish(dir, state)?;
            let perform = || {
                if !targets.is_empty() {
                    guard.resume_except(targets)?;
                }
                action(&saved, &mut guard)
            };
            perform().map_err(|e| anyhow!("{e} Sauvegarde dans {}.", saved.display()))
        })();
        result.map_err(|error| {
            if guard.resume_except(&[]).is_err() {
                anyhow!("{error} Reprise incomplète. Contrôlez les services avant de réessayer.")
            } else {
                error
            }
        })
    }
}

pub(super) fn save_configuration(dir: &Path, project: &Project, env: Option<&str>) -> Result<()> {
    save_json(
        &dir.join("project.json"),
        &json!({"files":project.files,"directory":project.cwd}),
    )?;
    for (i, content) in project.contents.iter().enumerate() {
        write_file(&dir.join(format!("{i}.yaml")), content, None)?;
    }
    if let Some(text) = env {
        write_file(&dir.join(".env"), text, None)?;
    }
    Ok(())
}

pub(super) struct Suspension<'a> {
    stopped: Vec<&'a Value>,
}

impl Suspension<'_> {
    pub(super) fn stopped(&self) -> bool {
        !self.stopped.is_empty()
    }

    // From here on only Compose may restart the writers.
    pub(super) fn handoff(&mut self) {
        self.stopped.clear();
    }

    fn resume_except(&mut self, exclude: &[&str]) -> Result<()> {
        let mut failed = false;
        for i in (0..self.stopped.len()).rev() {
            let info = self.stopped[i];
            if exclude.contains(&service(info)) {
                continue;
            }
            if restart(info).is_ok() {
                self.stopped.remove(i);
            } else {
                failed = true;
            }
        }
        ensure!(
            !failed,
            "Reprise d’un service impossible. Vérifiez l’état du projet."
        );
        Ok(())
    }
}

fn restart(info: &Value) -> Result<()> {
    let id = text(&info["Id"]);
    let now = inspect(id)?;
    if now["State"]["Status"] != "running" {
        ensure!(now["State"]["Status"] == "exited", DRIFT);
        execute(command().args(["start", id]), 45)?;
    }
    for _ in 0..120 {
        let current = inspect(id)?;
        ensure!(current["State"]["Status"] == "running", DRIFT);
        if matches!(
            text(&current["State"]["Health"]["Status"]),
            "" | "none" | "healthy"
        ) {
            return Ok(());
        }
        thread::sleep(Duration::from_secs(1));
    }
    bail!("Le service n’a pas retrouvé son état normal.")
}

impl Drop for Suspension<'_> {
    fn drop(&mut self) {
        let _ = self.resume_except(&[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_writable_aliases_and_nested_mounts_but_allows_readers() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("store");
        fs::create_dir(&root)?;
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias)?;
        let row = |path: &Path| json!({"Id":"other","State":"running","Mounts":[{"Type":"bind","RW":true,"Source":path}]});
        let mut own = row(&root);
        own["Id"] = json!("original");
        let project = [own];
        for p in [&root, &alias, tmp.path(), &root.join("nested")] {
            let other = row(p);
            assert!(exclusive(&project, &json!([other])).is_err());
        }
        let mut other = row(&root);
        other["Mounts"][0]["RW"] = json!(false);
        exclusive(&project, &json!([other]))?;
        other["Mounts"][0]["RW"] = json!(true);
        other["State"] = json!("exited");
        exclusive(&project, &json!([other]))?;
        exclusive(&project, &json!([row(&tmp.path().join("store2"))]))?;
        Ok(())
    }

    #[test]
    fn restart_dependencies_first_and_only_previously_running_services() -> Result<()> {
        let service = |name: &str, status: &str| {
            json!({
            "State":{"Status":status},"HostConfig":{"AutoRemove":false},
            "Config":{"Labels":{(SERVICE):name}}})
        };
        let containers = [
            service("app", "running"),
            service("unused", "exited"),
            service("db", "running"),
        ];
        let mut model =
            json!({"services":{"app":{"depends_on":{"db":{},"unused":{}}},"unused":{},"db":{}}});
        assert_eq!(startup_order(&containers, &model)?, [2, 0]);
        model["services"]["db"]["depends_on"] = json!({"app":{}});
        assert!(startup_order(&containers, &model).is_err());
        model["services"]["db"] = json!({"pre_stop":[{}]});
        assert!(startup_order(&containers, &model).is_err());
        Ok(())
    }

    #[test]
    fn aborts_on_an_unclean_shutdown() -> Result<()> {
        let mut v =
            json!({"State":{"Running":false,"Status":"exited","ExitCode":0,"OOMKilled":false}});
        clean_stop(&v)?;
        for (field, value) in [
            ("ExitCode", json!(137)),
            ("OOMKilled", json!(true)),
            ("Running", json!(true)),
            ("Status", json!("restarting")),
        ] {
            let old = v["State"][field].take();
            v["State"][field] = value;
            assert!(clean_stop(&v).is_err());
            v["State"][field] = old;
        }
        Ok(())
    }
}
