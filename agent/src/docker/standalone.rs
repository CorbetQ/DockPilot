use super::*;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

#[derive(Deserialize, Serialize)]
pub(super) struct Config {
    image: String,
    environment: Vec<String>,
    ports: Vec<String>,
    volumes: Vec<String>,
    restart: String,
    cpus: f64,
    memory: f64,
}

fn basic_mount(m: &Value) -> bool {
    matches!(text(&m["Type"]), "volume" | "bind")
}

pub(super) fn config(info: &Value) -> Result<Config> {
    let c = &info["Config"];
    let h = &info["HostConfig"];
    let labels = &c["Labels"];
    ensure!(
        labels.get(PROJECT).is_none() && labels.get("com.docker.swarm.service.id").is_none(),
        "Ce conteneur est géré par Compose ou Swarm. Modifiez le projet d’origine."
    );
    ensure!(
        h["AutoRemove"] != true
            && items(&h["VolumesFrom"]).is_empty()
            && text(&h["ContainerIDFile"]).is_empty(),
        "Recréation indisponible pour les conteneurs temporaires ou dépendants d’un autre conteneur."
    );
    let mut ports = vec![];
    if let Some(bindings) = h["PortBindings"].as_object() {
        for (target, entries) in bindings {
            for binding in items(entries) {
                let ip = text(&binding["HostIp"]);
                let prefix = if ip.contains(':') {
                    format!("[{ip}]:")
                } else if ip.is_empty() {
                    String::new()
                } else {
                    format!("{ip}:")
                };
                let port = text(&binding["HostPort"]);
                let port = if port.is_empty() { "0" } else { port };
                ports.push(format!("{prefix}{port}:{target}"));
            }
        }
    }
    let mut volumes = vec![];
    for m in items(&info["Mounts"]).iter().filter(|v| basic_mount(v)) {
        let src = m["Name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| text(&m["Source"]));
        let dest = text(&m["Destination"]);
        ensure!(
            !src.contains(':') && !dest.contains(':'),
            "Chemin de montage non pris en charge."
        );
        let mode = if m["RW"] == true { "rw" } else { "ro" };
        volumes.push(format!("{src}:{dest}:{mode}"));
    }
    let policy = &h["RestartPolicy"];
    let mut restart = policy["Name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("no")
        .to_string();
    if restart == "on-failure" && policy["MaximumRetryCount"].as_u64().unwrap_or_default() > 0 {
        restart.push_str(&format!(":{}", policy["MaximumRetryCount"]));
    }
    let environment: Vec<_> = items(&c["Env"])
        .iter()
        .map(|s| text(s).to_string())
        .collect();
    ensure!(
        environment
            .iter()
            .chain(&volumes)
            .all(|s| !s.contains(['\r', '\n'])),
        "Cette configuration contient des valeurs multilignes non modifiables."
    );
    let mut cpus = h["NanoCpus"].as_f64().unwrap_or_default() / 1e9;
    if cpus == 0. {
        let quota = h["CpuQuota"].as_f64().unwrap_or_default().max(0.);
        cpus = quota
            / h["CpuPeriod"]
                .as_f64()
                .filter(|v| *v > 0.)
                .unwrap_or(100000.);
    }
    Ok(Config {
        image: text(&c["Image"]).to_string(),
        environment,
        ports,
        volumes,
        restart,
        cpus,
        memory: h["Memory"].as_f64().unwrap_or_default() / MIB as f64,
    })
}

pub(super) fn parse_ports(lines: &[String]) -> Result<Value> {
    let template = Regex::new(
        r"^(?:(\[[0-9a-fA-F:.]+\]|[0-9.]+):)?([0-9]{1,5}):([0-9]{1,5})(?:/(tcp|udp|sctp))?$",
    )?;
    let mut ports: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for line in lines {
        let m = template
            .captures(line)
            .context("Port invalide. Exemple attendu 8080:80/tcp.")?;
        let host = m[2].parse::<u16>().context("Port hôte invalide.")?;
        let target = m[3].parse::<u16>().context("Port du conteneur invalide.")?;
        ensure!(
            target > 0,
            "Le port du conteneur doit être compris entre 1 et 65535."
        );
        let ip = if let Some(value) = m.get(1) {
            value
                .as_str()
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .context("Adresse de publication invalide.")?
                .to_string()
        } else {
            String::new()
        };
        let host_port = if host == 0 {
            String::new()
        } else {
            host.to_string()
        };
        let key = format!("{target}/{}", m.get(4).map(|p| p.as_str()).unwrap_or("tcp"));
        ports
            .entry(key)
            .or_default()
            .push(json!({"HostIp":ip,"HostPort":host_port}));
    }
    Ok(json!(ports))
}

fn apply_mounts(h: &mut Value, old: &[String], new: &[String]) -> Result<()> {
    // Preserve driver options and bind propagation; explicitly reattach anonymous volumes.
    let mut keep: Vec<_> = items(&h["Mounts"])
        .iter()
        .filter(|m| !basic_mount(m))
        .cloned()
        .collect();
    let mut seen: HashSet<_> = keep
        .iter()
        .map(|m| text(&m["Target"]).to_string())
        .collect();
    let mut binds = vec![];
    let pattern = Regex::new(r"^(/[^:]*|[A-Za-z0-9][A-Za-z0-9_.-]*):(/[^:]+)(?::(ro|rw))?$")?;
    for value in new {
        let m = pattern
            .captures(value)
            .context("Montage invalide. Utilisez volume:/data:rw ou /source:/destination:ro.")?;
        let (src, dest) = (&m[1], &m[2]);
        ensure!(
            seen.insert(dest.into())
                && dest
                    .split('/')
                    .skip(1)
                    .all(|s| !matches!(s, "" | "." | "..")),
            "Chemin de montage en double ou invalide."
        );
        if old.contains(value) {
            if let Some(original) = items(&h["Mounts"])
                .iter()
                .find(|entry| entry["Target"] == dest)
            {
                let mut retained = original.clone();
                retained["Source"] = json!(src);
                keep.push(retained);
                continue;
            }
            if let Some(original) = items(&h["Binds"])
                .iter()
                .filter_map(Value::as_str)
                .find(|b| b.split(':').take(2).eq([src, dest]))
            {
                binds.push(original.to_string());
                continue;
            }
        }
        ensure!(
            !src.starts_with('/') || Path::new(src).exists(),
            "Le chemin source du montage n’existe pas."
        );
        let mode = m.get(3).map(|v| v.as_str()).unwrap_or("rw");
        binds.push(format!("{src}:{dest}:{mode}"));
    }
    h["Binds"] = json!(binds);
    h["Mounts"] = json!(keep);
    Ok(())
}

pub(super) fn prepare(info: &Value, cfg: &Config, old: &Config) -> Result<Value> {
    ensure!(
        cfg.environment
            .iter()
            .chain(&cfg.ports)
            .chain(&cfg.volumes)
            .all(|s| !s.contains(['\0', '\r', '\n'])),
        "Valeur de configuration invalide."
    );
    ensure!(
        cfg.environment
            .iter()
            .all(|s| s.split_once('=').is_some_and(|(k, _)| !k.is_empty())),
        "Chaque variable doit respecter le format NOM=valeur."
    );
    ensure!(
        Regex::new(r"^[A-Za-z0-9\[][A-Za-z0-9_.:/@+\[\]-]*$")?.is_match(&cfg.image),
        "Nom d’image invalide."
    );
    ensure!(
        Regex::new(r"^(no|unless-stopped|always|on-failure(?::[0-9]{1,6})?)$")?
            .is_match(&cfg.restart),
        "Politique de redémarrage invalide."
    );
    ensure!(
        (0.0..4294967296.).contains(&cfg.cpus)
            && (cfg.memory == 0. || (6.0..4294967296.).contains(&cfg.memory)),
        "Limites invalides. Utilisez au moins 6 Mo de RAM ou 0 pour désactiver la limite."
    );
    let mut h = info["HostConfig"].clone();
    let mut body = info["Config"].clone();
    ensure!(
        h.is_object() && body.is_object(),
        "Configuration Docker indisponible."
    );
    apply_mounts(&mut h, &old.volumes, &cfg.volumes)?;
    let (name, retries) = cfg.restart.split_once(':').unwrap_or((&cfg.restart, "0"));
    h["RestartPolicy"] = json!({"Name":name,"MaximumRetryCount":retries.parse::<u32>()?});
    h["PortBindings"] = parse_ports(&cfg.ports)?;
    for port in h["PortBindings"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys())
    {
        body["ExposedPorts"][port] = json!({});
    }
    if cfg.cpus != old.cpus {
        h["NanoCpus"] = json!((cfg.cpus * 1e9).round() as i64);
        h["CpuPeriod"] = json!(0);
        h["CpuQuota"] = json!(0);
    }
    if cfg.memory != old.memory {
        h["Memory"] = json!((cfg.memory * MIB as f64).round() as i64);
        h["MemorySwap"] = json!(0);
    }
    body["Image"] = json!(cfg.image);
    body["Env"] = json!(cfg.environment);
    Ok(creation_body(info, body, h))
}

pub(super) fn creation_body(info: &Value, mut body: Value, h: Value) -> Value {
    if text(&info["Id"]).get(..12) == body["Hostname"].as_str() {
        body["Hostname"] = json!("");
    }
    body["HostConfig"] = h;
    let mut networks = json!({});
    if let Some(entries) = info["NetworkSettings"]["Networks"].as_object() {
        for (name, details) in entries {
            if matches!(name.as_str(), "host" | "bridge" | "none") {
                continue;
            }
            let mut props = json!({});
            for key in ["IPAMConfig", "Links", "Aliases", "DriverOpts", "GwPriority"] {
                if let Some(v) = details.get(key) {
                    props[key] = v.clone();
                }
            }
            networks[name] = props;
        }
    }
    body["NetworkingConfig"] = json!({"EndpointsConfig":networks});
    body
}

pub(super) fn remove_inherited_defaults(body: &mut Value, defaults: &Value) {
    for key in [
        "Cmd",
        "Entrypoint",
        "WorkingDir",
        "Healthcheck",
        "StopSignal",
        "User",
    ] {
        if body[key] == defaults[key]
            && let Some(map) = body.as_object_mut()
        {
            map.remove(key);
        }
    }
}

fn recreate(info: &Value, cfg: &Config, old: &Config) -> Result<()> {
    ensure!(
        matches!(
            text(&info["State"]["Status"]),
            "running" | "exited" | "created"
        ),
        "Le conteneur doit être démarré ou arrêté avant de le recréer."
    );
    let cid = text(&info["Id"]);
    let name = text(&info["Name"]).trim_start_matches('/');
    ensure!(object_name(name) && valid_id(cid), "Conteneur invalide.");
    let running = info["State"]["Running"] == true;
    let backup = format!("{name}-backup-{}", &cid[..12]);
    let mut body = prepare(info, cfg, old)?;
    if cli(&["image", "inspect", "--format", "{{.Id}}", &cfg.image]).is_err() {
        execute(command().args(["pull", &cfg.image]), 300)
            .context("Téléchargement de l’image impossible.")?;
    }
    if cfg.image != old.image {
        let image = text(&info["Image"]);
        let defaults = decode(cli(&["image", "inspect", image])?.as_bytes())?;
        // Drop inherited defaults to let Docker select those of the new image.
        remove_inherited_defaults(&mut body, &defaults[0]["Config"]);
    }
    // Create before stopping anything. No environment secret is ever part of argv.
    let path = format!("/containers/create?name={name}-new-{}", &cid[..12]);
    let response = engine("POST", &path, Some(&body), 60)
        .context("Création impossible. Le conteneur initial est conservé.")?;
    let new_id = text(&response["Id"]);
    ensure!(
        valid_id(new_id),
        "Docker n’a pas confirmé le nouveau conteneur. Vérifiez la liste."
    );
    let mut renamed = false;
    let mut policy = false;
    let swap = (|| -> Result<()> {
        if old.restart != "no" {
            cli(&["container", "update", "--restart=no", cid])?;
            policy = true;
        }
        if running {
            cli(&["container", "stop", cid])?;
        }
        cli(&["container", "rename", cid, &backup])?;
        renamed = true;
        cli(&["container", "rename", new_id, name])?;
        if running {
            cli(&["container", "start", new_id])?;
            thread::sleep(Duration::from_secs(1));
            ensure!(
                inspect(new_id)?["State"]["Status"] == "running",
                "Le service s’est arrêté."
            );
        }
        Ok(())
    })();
    if swap.is_err() {
        let rollback = (|| -> Result<()> {
            cli(&["container", "stop", new_id])?;
            cli(&["container", "rm", new_id])?;
            if renamed {
                cli(&["container", "rename", cid, name])?;
            }
            if policy {
                cli(&[
                    "container",
                    "update",
                    &format!("--restart={}", old.restart),
                    cid,
                ])?;
            }
            if running {
                cli(&["container", "start", cid])?;
            }
            Ok(())
        })();
        rollback.context(
            "Échec de la restauration automatique. Vérifiez le conteneur et sa sauvegarde.",
        )?;
        bail!("Démarrage impossible. Le conteneur initial a été restauré.");
    }
    Ok(())
}

pub(super) fn handle(op: &str, p: &Value) -> Result<Value> {
    let info = inspect(text(&p["id"]))?;
    let old = config(&info)?;
    if op == "config" {
        return Ok(json!(old));
    }
    let cfg: Config = serde_json::from_value(p["config"].clone())
        .context("Configuration du conteneur incomplète.")?;
    recreate(&info, &cfg, &old)?;
    Ok(Value::Null)
}
