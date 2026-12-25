//! Offline workspace. All state, including edits and rollbacks, dies with this instance.
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Local, SecondsFormat};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const GIB: u64 = 1 << 30;
const MEMBERS: [(&str, &str, &str, u16, u16, f64, u64); 12] = [
    (
        "nginx-proxy",
        "jc21/nginx-proxy-manager:latest",
        "proxy",
        81,
        81,
        2.5,
        125,
    ),
    (
        "home-assistant",
        "ghcr.io/home-assistant/home-assistant:stable",
        "maison",
        8123,
        8123,
        8.,
        1024,
    ),
    (
        "jellyfin",
        "jellyfin/jellyfin:latest",
        "media",
        8096,
        8096,
        4.,
        728,
    ),
    ("nextcloud", "nextcloud:apache", "cloud", 8080, 80, 3.2, 912),
    (
        "postgres",
        "postgres:16-alpine",
        "cloud",
        5432,
        5432,
        1.3,
        512,
    ),
    (
        "grafana",
        "grafana/grafana:latest",
        "monitoring",
        3000,
        3000,
        1.1,
        257,
    ),
    ("redis", "redis:7-alpine", "cloud", 6379, 6379, 0.2, 55),
    (
        "portainer",
        "portainer/portainer-ce:latest",
        "",
        9443,
        9443,
        1.2,
        120,
    ),
    (
        "prometheus",
        "prom/prometheus:latest",
        "monitoring",
        9090,
        9090,
        0.9,
        326,
    ),
    (
        "uptime-kuma",
        "louislam/uptime-kuma:1",
        "monitoring",
        3001,
        3001,
        1.,
        154,
    ),
    (
        "immich",
        "ghcr.io/immich-app/immich-server:v3",
        "media",
        2283,
        2283,
        1.4,
        824,
    ),
    (
        "vaultwarden",
        "vaultwarden/server:latest",
        "",
        8082,
        80,
        2.,
        120,
    ),
];

pub struct Demo {
    containers: Vec<Value>,
    files: BTreeMap<String, String>,
    backups: BTreeMap<String, String>,
    configs: BTreeMap<String, Value>,
    volumes: BTreeSet<String>,
    installed: bool,
    updated: BTreeSet<String>,
    next: u64,
}

impl Default for Demo {
    fn default() -> Self {
        let mut containers = Vec::new();
        let mut projects: BTreeMap<String, Value> = BTreeMap::new();
        for (i, &(name, image, project, host, port, _, _)) in MEMBERS.iter().enumerate() {
            let running = name != "vaultwarden";
            containers.push(json!({
                "name":name,"image":image,"project":project,"service":name,"id":format!("{:012}",i+1),
                "state":if running {"running"}else{"exited"},
                "status":if running {format!("Actif depuis {} jours",i+2)}else{"Arrêté".to_owned()},
                "ports":[{"host":host,"container":port,"protocol":"tcp"}],"mounts":["/config","/data"]
            }));
            if !project.is_empty() {
                let doc = projects
                    .entry(project.to_owned())
                    .or_insert_with(|| json!({"services":{}}));
                doc["services"][name] = json!({"image":image,"ports":[format!("{host}:{port}")],"restart":"unless-stopped"});
            }
        }
        projects.get_mut("cloud").unwrap()["services"]["nextcloud"]["environment"] = json!({
            "POSTGRES_HOST":"postgres", "TZ":"Europe/Paris",
            "PHP_UPLOAD_LIMIT":"512M","POSTGRES_PASSWORD":"${DB_PASSWORD}"
        });
        projects.get_mut("cloud").unwrap()["services"]["postgres"]["environment"] =
            json!(["POSTGRES_DB=cloud", "POSTGRES_PASSWORD=${DB_PASSWORD}"]);
        let files: BTreeMap<_, _> = projects
            .into_iter()
            .map(|(name, doc)| {
                (
                    name,
                    serde_yaml::to_string(&doc).expect("static demo project"),
                )
            })
            .collect();
        Self {
            containers,
            backups: files.clone(),
            volumes: files.keys().cloned().collect(),
            files,
            configs: BTreeMap::new(),
            installed: true,
            updated: Default::default(),
            next: MEMBERS.len() as u64 + 1,
        }
    }
}

fn noise(n: f64) -> f64 {
    ((n * 732.56).sin() * 953.8).abs().fract()
}

fn port(raw: &Value) -> Option<Value> {
    let parse = |v: &Value| {
        v.as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .or_else(|| v.as_str()?.parse().ok())
    };
    if raw.is_object() {
        return Some(
            json!({"host":parse(&raw["published"])?,"container":parse(&raw["target"])?,
            "protocol":raw["protocol"].as_str().unwrap_or("tcp")}),
        );
    }
    let raw = raw.as_str()?;
    let (ports, protocol) = raw.split_once('/').unwrap_or((raw, "tcp"));
    let mut fields = ports.rsplit(':');
    let container = fields.next()?.parse::<u16>().ok()?;
    let host = fields.next()?.parse::<u16>().ok()?;
    Some(json!({"host":host,"container":container,"protocol":protocol}))
}

fn ports(items: &Value) -> Vec<Value> {
    items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(port)
        .collect()
}

impl Demo {
    fn sample(&self, time: i64, id: Option<&str>) -> Value {
        let k = time as f64 / 60000.;
        let factor = 0.4 + noise((k / 2.).floor());
        let mut containers = json!({});
        for c in self.containers.iter().filter(|c| c["state"] == "running") {
            let (usage, mb) = MEMBERS
                .iter()
                .find(|m| c["name"] == m.0)
                .map(|m| (m.5, m.6))
                .unwrap_or((2., 120));
            let key = c["id"].as_str().unwrap_or_default();
            containers[key] = json!({"cpu":usage*factor,"ram":mb<<20,"ramTotal":16*GIB,
                "rx":18432.*factor,"tx":12000.*factor,"read":5322,"write":2435});
        }
        let mut sample = json!({
            "time":time,"cpu":21.+(k/3.).sin()*8.+noise((k*2.).floor())*15.+24.*(k/1.8).sin().max(0.).powi(8),
            "ram":((8.2+(k/7.).sin()*0.5+noise((k*2.).floor())*0.45)*GIB as f64) as u64,
            "ramTotal":16*GIB,"disk":418*GIB,"diskTotal":1024*GIB,"rx":2.1e6*factor,
            "tx":750000.*factor,"read":2e6*factor,"write":87500.*factor,"temp":44,"uptime":1326045
        });
        if let Some(id) = id.filter(|id| !id.is_empty()) {
            for field in ["cpu", "ram", "ramTotal", "rx", "tx", "read", "write"] {
                sample[field] = containers[id][field].clone()
            }
        }
        sample["containers"] = containers;
        sample
    }

    fn inventory(&self) -> Value {
        let projects: Vec<_> = self
            .files
            .keys()
            .map(|name| {
                let members = self
                    .containers
                    .iter()
                    .filter(|c| c["project"] == name.as_str());
                let total = members.clone().count();
                let active = members.filter(|c| c["state"] == "running").count();
                let status = if active == 0 {
                    "Arrêté".to_string()
                } else {
                    format!("{active}/{total} en marche")
                };
                json!({"name":name,"files":[format!("/opt/{name}/compose.yaml")],"status":status})
            })
            .collect();
        json!({"hostname":"HomeServer","os":"Ubuntu 24.04 LTS","engine":"29.1.3","compose":"2.40.3",
               "containers":self.containers,"projects":projects})
    }

    fn storage(&self) -> Value {
        let images: Vec<_> = self
            .containers
            .iter()
            .enumerate()
            .map(|(i, c)| json!({"name":c["image"],"refs":1,"id":c["id"],"size":(i+2)*82536952}))
            .collect();
        let volumes:Vec<_>=self.volumes.iter().enumerate().map(|(i,name)|{
            let used=self.containers.iter().any(|c|c["project"]==name.as_str());
            json!({"name":format!("{name}_data"),"refs":usize::from(used),"size":(i as u64+2)*3*GIB,"driver":"local"})
        }).collect();
        json!({"disks":[{"path":"/","used":418*GIB,"total":1024*GIB},
            {"path":"/mnt/media","used":(1.9*1024.*GIB as f64) as u64,"total":4*1024*GIB}],
            "images":images,"volumes":volumes})
    }

    fn compose(&mut self, p: &Value) -> Result<Value> {
        let action = p["action"].as_str().unwrap_or_default();
        let name = p["name"]
            .as_str()
            .filter(|n| !n.trim().is_empty())
            .context("Nom de projet requis.")?;
        if matches!(action, "down" | "purge") {
            if action == "purge" {
                ensure!(p["confirm"] == name, "Confirmez le nom exact du projet.");
                self.volumes.remove(name);
            }
            self.containers.retain(|c| c["project"] != name);
            return Ok(json!("Projet retiré de la démo."));
        }
        ensure!(
            matches!(action, "validate" | "deploy" | "update" | "restore"),
            "Action Compose inconnue."
        );
        let yaml = if action == "restore" {
            self.backups
                .get(name)
                .context("Aucune sauvegarde de ce projet.")?
                .clone()
        } else {
            p["contents"][0]
                .as_str()
                .context("Configuration Compose manquante.")?
                .to_owned()
        };
        let document: Value =
            serde_yaml::from_str(&yaml).context("Configuration YAML invalide.")?;
        let services = document["services"]
            .as_object()
            .filter(|s| !s.is_empty())
            .context("La section services est requise.")?;
        ensure!(
            services.values().all(Value::is_object),
            "Une définition de service est invalide."
        );
        if action == "validate" {
            return Ok(json!("Configuration valide."));
        }
        if let Some(old) = self.files.insert(name.to_owned(), yaml) {
            self.backups.insert(name.to_owned(), old);
        }
        self.volumes.insert(name.to_owned());
        self.containers.retain(|c| c["project"] != name);
        for (service, spec) in services {
            let id = format!("{:012}", self.next);
            self.next += 1;
            self.containers.push(json!({
                "name":service,"service":service,"project":name,"id":id,
                "image":spec["image"].as_str().unwrap_or(service),
                "ports":ports(&spec["ports"]),"state":"running","status":"Actif","mounts":["/data"]
            }));
        }
        Ok(json!("Configuration simulée appliquée."))
    }

    fn migrate(&mut self, p: &Value) -> Result<Value> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let name = p["name"].as_str().context("Projet requis.")?;
        let service = p["service"].as_str().context("Service requis.")?;
        let target = p["target"].as_str().context("Version requise.")?;
        let yaml = self.files.get(name).context("Projet introuvable.")?;
        let mut doc: Value = serde_yaml::from_str(yaml)?;
        let current = doc["services"][service]["image"]
            .as_str()
            .context("Image introuvable.")?;
        let immich = crate::migration::immich_image(current);
        let mut hasher = DefaultHasher::new();
        (name, service, target, yaml, self.next).hash(&mut hasher);
        let token = format!("demo-{:016x}", hasher.finish());
        let mut images = vec![];
        let mut version = String::new();
        for (key, spec) in doc["services"]
            .as_object_mut()
            .context("Services absents.")?
        {
            let from = spec["image"].as_str().unwrap_or_default();
            if key != service && !(immich && crate::migration::immich_image(from)) {
                continue;
            }
            let (repo, tag) = from
                .rsplit_once(':')
                .context("Démo · indiquez un tag dans Compose.")?;
            ensure!(
                !matches!(repo, "postgres" | "redis"),
                "Ce moteur de données requiert une procédure séparée."
            );
            ensure!(tag != target, "Cette version est déjà installée.");
            if key == service {
                version = tag.to_string();
            }
            let to = format!("{repo}:{target}");
            images.push(json!({"service":key,"from":from,"to":to}));
            spec["image"] = json!(to);
        }
        if p["action"] == "preview" {
            let services: Vec<_> = self
                .containers
                .iter()
                .filter(|c| c["project"] == name && c["state"] == "running")
                .map(|c| &c["service"])
                .collect();
            let procedures = if immich && matches!(target, "v4.0.0" | "v4.0.1") {
                let mut sources = vec![];
                if !version.starts_with("v4.") {
                    sources.push(json!({"tag":"v4.0.0",
                        "url":"https://github.com/immich-app/immich/releases/tag/v4.0.0",
                        "text":"## Breaking changes\nFurther, we also recommend mounting `/cache` inside the Immich server container now:\nFirst, update the `IMMICH_VERSION` in your `.env` file to `v4`:"}));
                }
                if target == "v4.0.1" {
                    sources.push(json!({"tag":"v4.0.1",
                        "url":"https://github.com/immich-app/immich/releases/tag/v4.0.1",
                        "text":"Further, we forgot to mention a breaking change in the v4 release notes: We no longer support VectorChord `v0.3`, the minimum version is now `v0.4`."}));
                }
                json!({"repo":"immich-app/immich","sources":sources})
            } else {
                json!({"warning":"Démo hors ligne · pas de consignes intégrées pour cette version."})
            };
            return Ok(json!({
                "target":target,"token":token,"immich":immich,"version":version,"images":images,
                "envChanged":false,"yamlChanged":true,"database":"","cache":false,"procedures":procedures,
                "warnings":["Démo · extraits hors ligne et sauvegarde simulée."],
                "dataBackup":{"count":services.len() * 2, "skipped":0, "bytes":12*GIB, "free":86*GIB, "services":services}
            }));
        }
        ensure!(
            p["action"] == "apply"
                && p["token"] == token
                && p["confirm"] == name
                && p["backupConfirmed"] == true
                && p["checksConfirmed"] == true,
            "Démo · vérifiez de nouveau le projet."
        );
        self.backups.insert(name.to_owned(), yaml.clone());
        self.files
            .insert(name.to_owned(), serde_yaml::to_string(&doc)?);
        for c in &mut self.containers {
            if c["project"] == name
                && let Some(s) = images.iter().find(|r| r["service"] == c["service"])
            {
                c["image"] = s["to"].clone();
                c["id"] = json!(format!("{:012}", self.next));
                self.next += 1;
            }
        }
        Ok(
            json!({"message":"Démo · migration et sauvegarde simulées. Aucun serveur n’a été modifié.",
            "backup":format!("/opt/dockpilot/state/{name}/migration-demo-{target}")}),
        )
    }

    fn container(&mut self, op: &str, p: &Value, now: i64) -> Result<Value> {
        let id = p["id"].as_str().context("Conteneur manquant.")?;
        let index = self
            .containers
            .iter()
            .position(|c| c["id"] == id)
            .context("Conteneur introuvable.")?;
        let c = &mut self.containers[index];
        let name = c["name"].as_str().unwrap_or_default();
        match op {
            "action" => {
                match p["action"].as_str() {
                    Some("remove") => {
                        self.containers.remove(index);
                        self.configs.remove(id);
                    }
                    Some("stop") => {
                        c["state"] = json!("exited");
                        c["status"] = json!("Arrêté");
                    }
                    Some("start" | "restart") => {
                        c["state"] = json!("running");
                        c["status"] = json!("Actif depuis quelques secondes");
                    }
                    _ => bail!("Action Docker inconnue."),
                }
                Ok(Value::Null)
            }
            "config" => {
                if let Some(cfg) = self.configs.get(id) {
                    return Ok(cfg.clone());
                }
                let mappings: Vec<_> = c["ports"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|v| {
                        format!(
                            "{}:{}/{}",
                            v["host"],
                            v["container"],
                            v["protocol"].as_str().unwrap_or("tcp")
                        )
                    })
                    .collect();
                Ok(
                    json!({"image":c["image"],"ports":mappings,"volumes":["data:/data:rw"],"environment":["TZ=Europe/Paris","WEB_LOG_LEVEL=info"],
                    "cpus":0,"memory":0,"restart":"unless-stopped"}),
                )
            }
            "recreate" => {
                let config = &p["config"];
                ensure!(
                    config["image"]
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty()),
                    "Image Docker requise."
                );
                c["image"] = config["image"].clone();
                c["ports"] = json!(ports(&config["ports"]));
                self.configs.insert(id.to_owned(), config.clone());
                Ok(Value::Null)
            }
            "logs" => {
                let logs = [
                    "Le service est en cours de démarrage…",
                    "Configuration chargée avec succès",
                    "Connexion au réseau Docker",
                    "Contrôle d’intégrité réussi",
                    "GET / HTTP/1.1 200 OK",
                ];
                let tail = p["tail"].as_u64().unwrap_or(5) as usize;
                let lines: Vec<_> = logs
                    .iter()
                    .enumerate()
                    .skip(logs.len().saturating_sub(tail))
                    .map(|(i, line)| {
                        let time = DateTime::from_timestamp_millis(now - (4 - i as i64) * 12000)
                            .unwrap()
                            .to_rfc3339_opts(SecondsFormat::Millis, true);
                        format!("{time} [{name}] {line}")
                    })
                    .collect();
                Ok(json!(lines.join("\n")))
            }
            "files" => {
                let mut entries = vec![json!({"name":"app.conf","dir":false,"size":85})];
                if p["path"] == "/" {
                    entries.insert(0, json!({"name":"data","dir":true,"size":0}));
                    entries.insert(0, json!({"name":"config","dir":true,"size":0}));
                }
                Ok(json!(entries))
            }
            "preview" => Ok(json!(format!(
                "# {name}\n[service]\nenabled = true\nlog_level = info"
            ))),
            _ => bail!("Cette action nécessite un serveur connecté."),
        }
    }

    fn image_status(&self, id: &str) -> Result<Value> {
        let c = self
            .containers
            .iter()
            .find(|c| c["id"] == id)
            .context("Conteneur introuvable.")?;
        let available = matches!(c["name"].as_str(), Some("nginx-proxy" | "portainer"))
            && !self.updated.contains(id);
        let target = format!("sha256:ca85b2{:0<58}", id.trim_start_matches('0'));
        let current = if available {
            format!("sha256:12da79{:a<58}", id.trim_start_matches('0'))
        } else {
            target.clone()
        };
        Ok(
            json!({"id":id,"image":c["image"],"status":if available{"available"}else{"current"},"current":current,"target":target}),
        )
    }
    pub fn call(&mut self, op: &str, p: &Value) -> Result<Value> {
        let now = Local::now().timestamp_millis();
        match op {
            "checkUpdates" => {
                let entries = p["ids"]
                    .as_array()
                    .context("Liste manquante.")?
                    .iter()
                    .map(|id| self.image_status(id.as_str().unwrap_or_default()))
                    .collect::<Result<Vec<_>>>()?;
                Ok(json!({"updates":entries}))
            }
            "updateContainer" => {
                let id = p["id"].as_str().context("Conteneur manquant.")?;
                let r = self.image_status(id)?;
                ensure!(
                    p["confirm"] == id
                        && r["status"] == "available"
                        && p["target"] == r["target"]
                        && p["current"] == r["current"],
                    "Vérifiez de nouveau l’image."
                );
                self.updated.insert(id.to_owned());
                Ok(json!("Démo · déploiement simulé avec succès."))
            }
            "live" => Ok(self.sample(now, None)),
            "history" => {
                if !self.installed {
                    return Ok(json!([]));
                }
                let hours = p["hours"]
                    .as_f64()
                    .filter(|&n| n > 0. && n <= 720.)
                    .context("Période incorrecte.")?;
                let rows: Vec<_> = (0..=120)
                    .rev()
                    .map(|i| {
                        self.sample(now - (i as f64 * hours * 30000.) as i64, p["id"].as_str())
                    })
                    .collect();
                Ok(Value::Array(rows))
            }
            "inventory" => Ok(self.inventory()),
            "storage" => Ok(self.storage()),
            "collector" => {
                match p["action"].as_str() {
                    Some("status") => (),
                    Some("install") => self.installed = true,
                    Some("uninstall") => self.installed = false,
                    _ => bail!("Action du collecteur inconnue."),
                }
                if self.installed {
                    Ok(
                        json!({"installed":true,"active":true,"fresh":true,"last":now-40000,
                    "detail":"Collecte active · Un relevé par minute"}),
                    )
                } else {
                    Ok(json!({"installed":false,"active":false,"detail":"Collecteur non installé"}))
                }
            }
            "composeRead" => {
                let text = p["name"]
                    .as_str()
                    .and_then(|name| self.files.get(name))
                    .context("Projet introuvable.")?;
                Ok(json!({"contents":[text]}))
            }
            "composeApply" => self.compose(p),
            "composeMigrate" => self.migrate(p),
            "config" | "action" | "recreate" | "logs" | "files" | "preview" => {
                self.container(op, p, now)
            }
            _ => bail!("Cette action nécessite un serveur connecté."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_forms_and_metrics() -> Result<()> {
        let mut demo = Demo::default();
        let inv = demo.call("inventory", &Value::Null)?;
        assert_eq!(inv["containers"].as_array().unwrap().len(), 12);
        let id = &inv["containers"][7]["id"];
        let mut cfg = demo.call("config", &json!({"id":id}))?;
        cfg["ports"] = json!(["8088:80/tcp"]);
        demo.call("recreate", &json!({"id":id,"config":cfg}))?;
        assert_eq!(demo.call("config", &json!({"id":id}))?, cfg);
        let hist = demo.call("history", &json!({"hours":24,"id":id}))?;
        assert_eq!(hist.as_array().unwrap().len(), 121);
        assert!(hist[0]["cpu"].is_number());
        demo.call("action", &json!({"id":id,"action":"stop"}))?;
        assert!(demo.call("live", &Value::Null)?["containers"][id.as_str().unwrap()].is_null());
        for op in ["web", "download", "terminalOpen", "saveLogs"] {
            assert!(demo.call(op, &Value::Null).is_err())
        }
        Ok(())
    }

    #[test]
    fn compose_preview_deploy_restore() -> Result<()> {
        let mut demo = Demo::default();
        let before = demo.call("composeRead", &json!({"name":"cloud"}))?;
        let mut p = json!({"name":"cloud","action":"validate","contents":["services:\n  web:\n    image: nginx\n    ports: ['8088:80']\n"]});
        demo.call("composeApply", &p)?;
        assert_eq!(demo.call("composeRead", &p)?, before);
        p["action"] = json!("deploy");
        demo.call("composeApply", &p)?;
        assert_eq!(demo.containers.last().unwrap()["ports"][0]["host"], 8088);
        p["action"] = json!("restore");
        demo.call("composeApply", &p)?;
        assert_eq!(demo.call("composeRead", &p)?, before);
        Ok(())
    }
}
