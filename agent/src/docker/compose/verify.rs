//! Compose "up -d" only acknowledges start requests. Verify every expected
//! replica on the Engine, including the exit status of explicitly declared jobs.
use super::*;

const SERVICE: &str = "com.docker.compose.service";
const ONEOFF: &str = "com.docker.compose.oneoff";
const UNKNOWN: &str = "Déploiement non confirmé. Vérifiez la liste des services et leurs journaux.";
const LIMIT: &str = "Délai de vérification dépassé. La santé du projet reste inconnue.";

#[derive(Debug)]
struct Expected {
    replicas: u64,
    job: bool,
    health: bool,
    image: Option<String>,
}

type Services = BTreeMap<String, Expected>;

fn expected(model: &Value) -> Result<Services> {
    let specs = model["services"].as_object().context(UNKNOWN)?;
    ensure!(!specs.is_empty(), "Aucun service Compose actif.");
    let mut result = BTreeMap::new();
    for (name, spec) in specs {
        ensure!(object_name(name), UNKNOWN);
        let job = specs.values().any(|other| {
            other["depends_on"][name]["condition"] == "service_completed_successfully"
        }) || spec["labels"]["io.dockpilot.job"] == "true";
        let replicas = spec["scale"]
            .as_u64()
            .or_else(|| spec["deploy"]["replicas"].as_u64())
            .unwrap_or(1);
        let health = spec["healthcheck"].is_object()
            && spec["healthcheck"]["disable"] != true
            && spec["healthcheck"]["test"][0] != "NONE";
        result.insert(
            name.clone(),
            Expected {
                replicas,
                job,
                health,
                image: None,
            },
        );
    }
    Ok(result)
}

// Pin the identity of each pre-pulled image before the cold copy. On a
// normal deploy the image may only exist after build/pull by Compose.
fn capture_images(services: &mut Services, model: &Value, before: bool) -> Result<()> {
    let mut seen = BTreeMap::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    for (name, expected) in services {
        let spec = &model["services"][name];
        let image = text(&spec["image"]);
        if expected.replicas == 0 || image.is_empty() || (before && spec.get("build").is_some()) {
            continue;
        }
        let id = if let Some(id) = seen.get(image) {
            id
        } else {
            ensure!(Instant::now() < deadline, LIMIT);
            let id = execute(
                command().args(["image", "inspect", "--format", "{{.Id}}", "--", image]),
                8,
            )
            .with_context(|| format!("{name} · identité de l’image indisponible."))?;
            let id = id.trim();
            ensure!(
                id.strip_prefix("sha256:")
                    .is_some_and(|s| s.len() == 64 && valid_id(s)),
                UNKNOWN
            );
            seen.entry(image).or_insert_with(|| id.to_owned())
        };
        ensure!(
            expected.image.as_ref().is_none_or(|old| old == id),
            "{name} · l’image téléchargée a changé. Vérifiez la version avant de continuer."
        );
        expected.image = Some(id.clone());
    }
    Ok(())
}

pub(super) struct Plan {
    model: Value,
    services: Services,
    historical: HashSet<String>,
}

impl Plan {
    pub(super) fn prepare(project: &Project, name: &str, update: bool) -> Result<Self> {
        let model = migration::model(project, name, None)?;
        let mut services = expected(&model)?;
        if update {
            project.run(name, &["pull", "--ignore-buildable"])?;
            capture_images(&mut services, &model, true)?;
        }
        let rows = engine("GET", "/containers/json?all=1", None, 10).context(UNKNOWN)?;
        let historical = rows
            .as_array()
            .context(UNKNOWN)?
            .iter()
            .filter(|c| c["Labels"][PROJECT] == name && c["State"] == "running")
            .map(|c| text(&c["Id"]).to_owned())
            .collect();
        Ok(Self {
            model,
            services,
            historical,
        })
    }

    pub(super) fn recheck(&mut self, project: &Project, name: &str, update: bool) -> Result<()> {
        ensure!(
            migration::model(project, name, None)? == self.model,
            "Configuration modifiée avant le déploiement. Vérifiez les fichiers et les variables."
        );
        if update {
            capture_images(&mut self.services, &self.model, true)?;
        }
        Ok(())
    }

    pub(super) fn wait(&mut self, project: &Project, name: &str) -> Result<()> {
        self.recheck(project, name, false)?;
        capture_images(&mut self.services, &self.model, false)?;
        let until = Instant::now() + Duration::from_secs(120);
        let mut baseline = None;
        let mut stable = None;
        loop {
            let rows = engine("GET", "/containers/json?all=1", None, 10).context(UNKNOWN)?;
            let (now, pending) = sample(name, &self.services, &rows, |id| {
                ensure!(Instant::now() < until, LIMIT);
                let info = inspect(id).context(UNKNOWN)?;
                ensure!(
                    info["RestartCount"] == 0 || self.historical.contains(id),
                    "Une nouvelle instance a redémarré depuis son lancement. Vérifiez le projet."
                );
                Ok(info)
            })?;
            ensure!(
                now == *baseline.get_or_insert_with(|| now.clone()),
                "Redémarrage ou remplacement détecté pendant le contrôle. Vérifiez les journaux du projet."
            );
            if let Some(service) = pending {
                stable = None;
                ensure!(Instant::now() < until, "{service} · {LIMIT}");
            } else {
                ensure!(Instant::now() < until, LIMIT);
                if stable.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(5) {
                    return Ok(());
                }
            }
            thread::sleep(Duration::from_secs(1));
        }
    }
}

type Identities = BTreeMap<String, (String, u64)>;
fn sample<'a>(
    project: &str,
    services: &'a Services,
    rows: &Value,
    inspect: impl Fn(&str) -> Result<Value>,
) -> Result<(Identities, Option<&'a str>)> {
    let mut pending = None;
    let mut identity = Identities::new();
    let mut counts = BTreeMap::new();
    for row in rows.as_array().context(UNKNOWN)? {
        let labels = &row["Labels"];
        if labels[PROJECT] != project || text(&labels[ONEOFF]).eq_ignore_ascii_case("true") {
            continue;
        }
        let Some((name, expected)) = services.get_key_value(text(&labels[SERVICE])) else {
            continue;
        };
        let id = text(&row["Id"]);
        let info = inspect(id)?;
        let state = &info["State"];
        let labels = &info["Config"]["Labels"];
        ensure!(
            info["Id"] == id
                && labels[PROJECT] == project
                && labels[SERVICE] == *name
                && !text(&labels[ONEOFF]).eq_ignore_ascii_case("true"),
            UNKNOWN
        );
        let image = expected
            .image
            .as_deref()
            .unwrap_or_else(|| text(&labels["com.docker.compose.image"]));
        ensure!(
            !image.is_empty() && info["Image"] == image,
            "{name} · image inattendue. Contrôlez la version déployée."
        );
        let restarts = info["RestartCount"].as_u64().context(UNKNOWN)?;
        let start = text(&state["StartedAt"]);
        ensure!(
            !start.is_empty()
                && identity
                    .insert(id.to_owned(), (start.into(), restarts))
                    .is_none(),
            UNKNOWN
        );
        ensure!(
            state["OOMKilled"] != true && state["Restarting"] != true && state["Paused"] != true,
            "{name} · mémoire épuisée, redémarrage ou pause pendant le contrôle."
        );
        match text(&state["Status"]) {
            "exited" if expected.job && state["ExitCode"] == 0 && restarts == 0 => (),
            "running" if state["Running"] == true => {
                match text(&state["Health"]["Status"]) {
                    "healthy" => (),
                    "" | "none" if !expected.health => (),
                    "starting" => pending = Some(name.as_str()),
                    _ => bail!(
                        "{name} · contrôle de santé absent ou en échec. Consultez les journaux."
                    ),
                }
                if expected.job {
                    pending = Some(name.as_str());
                }
            }
            "exited" => bail!(
                "{name} · arrêt inattendu (code {}). Vérifiez les journaux avant de relancer.",
                state["ExitCode"].as_i64().unwrap_or(-1)
            ),
            _ => bail!("{name} · service indisponible après le déploiement."),
        }
        *counts.entry(name.as_str()).or_insert(0_u64) += 1;
    }
    for (name, service) in services {
        let found = counts.get(name.as_str()).copied().unwrap_or_default();
        ensure!(
            found == service.replicas,
            "{name} · {found}/{} instances trouvées. Déploiement incomplet.",
            service.replicas
        );
    }
    Ok((identity, pending))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn check(model: Value, state: Value) -> Result<bool> {
        let services = expected(&model)?;
        let labels = json!({(PROJECT):"p",(SERVICE):"api","com.docker.compose.image":"X"});
        let rows = json!([{"Id":"id","Labels":labels}]);
        let (_, pending) = sample("p", &services, &rows, |_| {
            Ok(
                json!({"Id":"id","Image":"X","Config":{"Labels":labels},"State":state,"RestartCount":0}),
            )
        })?;
        Ok(pending.is_none())
    }
    #[test]
    fn deploy_only_accepts_a_planned_zero_exit() -> Result<()> {
        for code in [0, 1] {
            let state = json!({"Status":"exited","StartedAt":"T","ExitCode":code});
            assert!(check(json!({"services":{"api":{}}}), state.clone()).is_err());
            let job = json!({"services":{"api":{"labels":{"io.dockpilot.job":"true"}}}});
            assert_eq!(check(job, state).is_ok(), code == 0);
        }
        let services = expected(
            &json!({"services":{"api":{"depends_on":{"init":{"condition":"service_completed_successfully"}}},"init":{}}}),
        )?;
        assert!(services["init"].job);
        assert!(!services["api"].job);
        Ok(())
    }
    #[test]
    fn pending_missing_or_failed_health_prevents_confirmation() -> Result<()> {
        let model = json!({"services":{"api":{"healthcheck":{}}}});
        let state = |h: &str| json!({"Status":"running","StartedAt":"T","Running":true,"Health":{"Status":h}});
        assert!(check(model.clone(), state("healthy"))?);
        assert!(!check(model.clone(), state("starting"))?);
        assert!(check(model.clone(), state("unhealthy")).is_err());
        assert!(check(model, state("")).is_err());
        assert!(check(json!({"services":{"api":{"scale":2}}}), state("healthy")).is_err());
        Ok(())
    }
}
