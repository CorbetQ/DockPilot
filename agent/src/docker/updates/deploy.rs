//! Replace exactly one container. Compose labels stay on the replacement.
//! Never apply unrelated YAML edits, change sibling replicas or remove a volume.
use super::*;

pub(super) fn eligible(info: &Value) -> Result<()> {
    let labels = &info["Config"]["Labels"];
    let host = &info["HostConfig"];
    let id = text(&info["Id"]);
    let name = text(&info["Name"]).trim_start_matches('/');
    ensure!(
        valid_id(id) && object_name(name) && host.is_object(),
        "Configuration Docker indisponible."
    );
    ensure!(
        !name.ends_with(&format!("-backup-{}", &id[..12])),
        "Sauvegarde locale de conteneur."
    );
    ensure!(
        matches!(
            text(&info["State"]["Status"]),
            "running" | "exited" | "created"
        ) && info["State"]["Paused"] != true
            && info["State"]["Restarting"] != true,
        "Le conteneur doit être démarré ou arrêté."
    );
    ensure!(
        host["AutoRemove"] == false
            && items(&host["VolumesFrom"]).is_empty()
            && text(&host["ContainerIDFile"]).is_empty()
            && items(&host["Links"]).is_empty()
            && ["NetworkMode", "PidMode", "IpcMode"]
                .iter()
                .all(|key| !text(&host[*key]).starts_with("container:")),
        "Conteneur temporaire ou lié à un autre conteneur. Utilisez son projet d’origine."
    );
    ensure!(
        labels.get("com.docker.swarm.service.id").is_none()
            && labels.get("io.kubernetes.pod.name").is_none()
            && !text(&labels["com.docker.compose.oneoff"]).eq_ignore_ascii_case("true"),
        "Utilisez l’orchestrateur de ce conteneur."
    );
    if labels.get(PROJECT).is_some() || labels.get(SERVICE).is_some() {
        ensure!(
            compose::valid_files(text(&labels[PROJECT]), &[])
                && object_name(text(&labels[SERVICE])),
            "Service Compose non identifiable."
        );
    }
    restart_arg(info)?;
    Ok(())
}

fn restart_arg(info: &Value) -> Result<String> {
    let policy = &info["HostConfig"]["RestartPolicy"];
    let name = text(&policy["Name"]);
    match name {
        "" | "no" => Ok("no".into()),
        "always" | "unless-stopped" => Ok(name.into()),
        "on-failure" => match policy["MaximumRetryCount"].as_u64().unwrap_or(0) {
            0 => Ok(name.into()),
            count => Ok(format!("{name}:{count}")),
        },
        _ => bail!("Politique de redémarrage non prise en charge."),
    }
}

pub(super) fn replacement(info: &Value, old: &Value) -> Result<Value> {
    let mut host = info["HostConfig"].clone();
    let mut config = info["Config"].clone();
    ensure!(
        host.is_object() && config.is_object() && old["Config"].is_object(),
        "Configuration Docker incomplète."
    );
    // Keep mount options, including subpaths, propagation, read-only and driver options.
    // Anonymous volumes (also those from Dockerfile VOLUME) must be named explicitly.
    let mut binds = items(&host["Binds"]).to_vec();
    for mount in items(&info["Mounts"]) {
        let dest = text(&mount["Destination"]);
        if mount["Type"] == "bind" {
            ensure!(
                Path::new(text(&mount["Source"])).exists(),
                "Source d’un montage absente ou inaccessible."
            );
            continue;
        }
        if mount["Type"] != "volume" {
            continue;
        }
        let source = text(&mount["Name"]);
        ensure!(
            object_name(source) && dest.starts_with('/') && !dest.contains(':'),
            "Impossible de garantir la conservation d’un volume."
        );
        if let Some(entry) = host["Mounts"]
            .as_array_mut()
            .and_then(|v| v.iter_mut().find(|m| m["Target"] == dest))
        {
            ensure!(entry["Type"] == "volume", "Type de montage ambigu.");
            entry["Source"] = json!(source);
            continue;
        }
        if let Some(entry) = binds.iter_mut().find(|b| {
            let b = text(b);
            b == dest
                || b.split_once(':').is_some_and(|(first, rest)| {
                    first == dest || rest.split(':').next() == Some(dest)
                })
        }) {
            if text(entry).split(':').next() == Some(dest) {
                *entry = json!(format!("{source}:{}", text(entry)));
            }
        } else {
            let mode = if mount["RW"] == false { "ro" } else { "rw" };
            binds.push(json!(format!("{source}:{dest}:{mode}")));
        }
    }
    if !binds.is_empty() {
        host["Binds"] = json!(binds);
    }
    standalone::remove_inherited_defaults(&mut config, &old["Config"]);
    // Docker cannot tell whether an image's default UID was also explicitly
    // requested by the operator. Preserve a specified identity across upgrades.
    if !text(&info["Config"]["User"]).is_empty() {
        config["User"] = info["Config"]["User"].clone();
    }
    Ok(standalone::creation_body(info, config, host))
}

fn same_container(before: &Value, now: &Value) -> bool {
    ["Id", "Image", "Name", "HostConfig", "Config"]
        .iter()
        .all(|k| before[*k] == now[*k])
        && items(&before["Mounts"]).len() == items(&now["Mounts"]).len()
        && items(&before["Mounts"])
            .iter()
            .all(|m| items(&now["Mounts"]).contains(m))
        && ["Status", "StartedAt", "Running", "Paused", "Restarting"]
            .iter()
            .all(|k| before["State"][*k] == now["State"][*k])
        && before["NetworkSettings"]["Networks"] == now["NetworkSettings"]["Networks"]
}

fn same_mounts(before: &Value, now: &Value) -> bool {
    let persistent = |m: &&Value| matches!(text(&m["Type"]), "volume" | "bind");
    if items(&before["Mounts"]).iter().filter(persistent).count()
        != items(&now["Mounts"]).iter().filter(persistent).count()
    {
        return false;
    }
    items(&before["Mounts"]).iter().filter(persistent).all(|m| {
        items(&now["Mounts"]).iter().any(|other| {
            m["Type"] == other["Type"]
                && m["Destination"] == other["Destination"]
                && m["RW"] == other["RW"]
                && if m["Type"] == "volume" {
                    m["Name"] == other["Name"]
                } else {
                    m["Source"] == other["Source"]
                }
        })
    })
}

pub(super) fn check_network_users(info: &Value, containers: &Value) -> Result<()> {
    let id = text(&info["Id"]);
    let name = text(&info["Name"]).trim_start_matches('/');
    let list = containers
        .as_array()
        .context("Dépendances réseau inconnues.")?;
    for row in list {
        let Some(source) = text(&row["HostConfig"]["NetworkMode"]).strip_prefix("container:")
        else {
            continue;
        };
        ensure!(
            source.trim_start_matches('/') != name && !(valid_id(source) && id.starts_with(source)),
            "Un autre conteneur utilise ce réseau via son identifiant. Mettez à jour le projet ensemble."
        );
    }
    Ok(())
}

pub(super) trait Runtime {
    fn inspect(&self, id: &str) -> Result<Value>;
    fn create(&self, name: &str, body: &Value, platform: &Platform) -> Result<String>;
    fn run(&self, args: &[&str]) -> Result<()>;
    fn wait(&self) {
        thread::sleep(Duration::from_secs(1));
    }
}

pub(super) struct Docker;
impl Runtime for Docker {
    fn inspect(&self, id: &str) -> Result<Value> {
        inspect_container(id, Instant::now() + Duration::from_secs(7))
    }
    fn create(&self, name: &str, body: &Value, platform: &Platform) -> Result<String> {
        // Do not let a multi-platform tag default back to the host platform
        // when replacing a container running under emulation.
        let response = engine(
            "POST",
            &format!(
                "/containers/create?name={name}&platform={}",
                platform.selector()
            ),
            Some(body),
            30,
        )?;
        Ok(text(&response["Id"]).to_owned())
    }
    fn run(&self, args: &[&str]) -> Result<()> {
        let mut cmd = command();
        cmd.arg("container").args(args);
        if args[0] == "stop" {
            cmd.args(["--timeout", "90"]);
        }
        execute(&mut cmd, if args[0] == "stop" { 110 } else { 15 })?;
        Ok(())
    }
}

fn healthy(docker: &impl Runtime, id: &str) -> Result<()> {
    // A restart loop can look like a running process on a single inspection.
    let until = Instant::now() + Duration::from_secs(75);
    for tick in 1..=75 {
        docker.wait();
        let state = docker.inspect(id)?;
        ensure!(
            state["State"]["Status"] == "running"
                && state["RestartCount"].as_u64().unwrap_or(0) == 0,
            "Le nouveau conteneur ne reste pas en marche."
        );
        let health = text(&state["State"]["Health"]["Status"]);
        ensure!(health != "unhealthy", "Échec du contrôle de santé.");
        if tick >= 3 && matches!(health, "" | "none" | "healthy") {
            return Ok(());
        }
        if Instant::now() >= until {
            break;
        }
    }
    bail!("Le contrôle de santé reste en attente.")
}

// From the first start request onward an error, even a lost reply from
// Docker, does not prove that the candidate did not migrate external data.
#[derive(Debug)]
pub(super) struct RecoveryRequired(String);
impl std::fmt::Display for RecoveryRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for RecoveryRequired {}

fn suspended(docker: &impl Runtime, id: &str) -> bool {
    docker.inspect(id).is_ok_and(|v| {
        v["Id"] == id
            && v["State"]["Running"] == false
            && v["State"]["Restarting"] != true
            && matches!(text(&v["State"]["Status"]), "exited" | "created")
            && restart_arg(&v).is_ok_and(|mode| mode == "no")
    })
}

pub(super) fn replace(
    docker: &impl Runtime,
    info: &Value,
    mut body: Value,
    target: &Target,
    pulled: &Value,
    platform: &Platform,
    backup_data: impl FnOnce() -> Result<()>,
) -> Result<Value> {
    eligible(info)?;
    let cid = text(&info["Id"]);
    let name = text(&info["Name"]).trim_start_matches('/');
    let running = info["State"]["Running"] == true;
    let compose = info["Config"]["Labels"].get(PROJECT).is_some();
    let policy = restart_arg(info)?;
    let backup = format!("{name}-backup-{}", &cid[..12]);
    let temp = format!("{name}-new-{}", &cid[..12]);
    if let Some(volumes) = pulled["Config"]["Volumes"].as_object() {
        ensure!(
            volumes.keys().all(|dest| items(&info["Mounts"])
                .iter()
                .any(|m| m["Destination"] == *dest)),
            "La nouvelle image ajoute un volume. Vérifiez les montages dans la configuration du service."
        );
    }
    if compose {
        body["Labels"][COMPOSE_IMAGE] = pulled["Id"].clone();
    }
    ensure!(same_container(info, &docker.inspect(cid)?), STALE);
    let next = docker
        .create(&temp, &body, platform)
        .context("Création impossible. Le conteneur initial est conservé.")?;
    ensure!(
        valid_id(&next) && next.len() == 64 && next != cid,
        "Docker n’a pas confirmé le conteneur créé. Vérifiez la liste."
    );
    let mut changed_policy = false;
    let mut stopped = false;
    let mut renamed = false;
    let mut started = false;
    let swap = (|| -> Result<()> {
        let candidate = docker.inspect(&next)?;
        // Refuse a registry race or a concurrent local retag before any downtime.
        ensure!(
            candidate["Image"] == pulled["Id"]
                && target.matches(&candidate, pulled)
                && platform.accepts(&candidate["ImageManifestDescriptor"]["platform"], true),
            STALE
        );
        ensure!(
            same_mounts(info, &candidate),
            "Montages différents. Mise à jour annulée."
        );
        ensure!(
            info["HostConfig"]["PublishAllPorts"] != true
                || info["Config"]["ExposedPorts"] == candidate["Config"]["ExposedPorts"],
            "La nouvelle image modifierait les ports publiés automatiquement."
        );
        ensure!(same_container(info, &docker.inspect(cid)?), STALE);
        if policy != "no" {
            changed_policy = true;
            docker
                .run(&["update", "--restart=no", cid])
                .context("Impossible de suspendre le redémarrage automatique.")?;
        }
        if running {
            stopped = true;
            docker
                .run(&["stop", cid])
                .context("Impossible d’arrêter le conteneur initial.")?;
        }
        backup_data()?;
        renamed = true;
        docker
            .run(&["rename", cid, &backup])
            .context("Impossible de renommer le conteneur initial.")?;
        docker
            .run(&["rename", &next, name])
            .context("Le nom du service est indisponible.")?;
        if running {
            started = true;
            docker
                .run(&["start", &next])
                .context("Le nouveau conteneur n’a pas démarré.")?;
            healthy(docker, &next)?;
        }
        Ok(())
    })();
    if let Err(failure) = swap {
        if started {
            // Keep both containers (including logs) and the original volumes.
            // Neither automatic restart nor reverting the tag is safe here.
            let _ = docker.run(&["update", "--restart=no", &next]);
            let _ = docker.run(&["stop", &next]);
            let state = if suspended(docker, &next) && suspended(docker, cid) {
                "Les deux versions sont arrêtées, redémarrage automatique désactivé."
            } else {
                "Suspension incomplète. Contrôlez immédiatement les deux conteneurs."
            };
            return Err(RecoveryRequired(format!(
                "{failure} {state} Retour automatique suspendu. Les données ont pu changer. Nouvelle version : {name}. Ancienne version : {backup}. Vérifiez les journaux et la compatibilité des données avant toute relance. Testez la copie dans Sauvegardes."
            )).into());
        }
        // Never use -v or delete an unknown resource. Continue all safe restoration
        // steps even if one of them fails, but never start two writers on one volume.
        let mut ok = true;
        let removed = docker.run(&["rm", &next]).is_ok();
        ok &= removed;
        if renamed
            && !docker
                .inspect(cid)
                .is_ok_and(|v| text(&v["Name"]).trim_start_matches('/') == name)
        {
            ok &= docker.run(&["rename", cid, name]).is_ok();
        }
        if changed_policy && removed {
            ok &= docker
                .run(&["update", &format!("--restart={policy}"), cid])
                .is_ok();
        }
        if stopped && removed {
            ok &= docker.run(&["start", cid]).is_ok();
        }
        // A successful CLI exit is not proof that the old writer restarted.
        // Verify identity and policy on the original ID before reporting recovery.
        if ok && (changed_policy || stopped || renamed) {
            ok = docker.inspect(cid).is_ok_and(|v| {
                v["Id"] == info["Id"]
                    && v["Image"] == info["Image"]
                    && v["Name"] == info["Name"]
                    && v["State"]["Running"] == info["State"]["Running"]
                    && v["State"]["Restarting"] != true
                    && restart_arg(&v).is_ok_and(|now| now == policy)
            });
        }
        ensure!(
            ok,
            "{failure} Restauration incomplète. Vérifiez le conteneur initial et sa sauvegarde avant de le relancer."
        );
        if !stopped && !renamed && !changed_policy {
            return Err(failure);
        }
        bail!("{failure} Conteneur initial restauré. Vérifiez les données des volumes.");
    }
    let status = if running {
        "Service redémarré et vérifié."
    } else {
        "Service laissé à l’arrêt."
    };
    if compose {
        // Leaving two containers with the same Compose identity would break later 'up'.
        if docker.run(&["rm", cid]).is_err() {
            return Ok(json!(format!(
                "{status} Ancien conteneur Compose à retirer manuellement sans supprimer les volumes : {backup}."
            )));
        }
        Ok(json!(format!(
            "Image du service Compose mise à jour. {status} Volumes conservés."
        )))
    } else {
        Ok(json!(format!(
            "Image mise à jour. {status} Sauvegarde arrêtée : {backup}."
        )))
    }
}
