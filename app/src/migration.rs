//! A guided migration is independent of the same-tag update queue. Only a
//! reviewed, single version is sent over SSH. Procedure text stays in memory.
use super::*;
use semver::Version;
mod advisor;
mod procedure;
use procedure::Procedure;
#[cfg(test)]
mod tests;
mod view;

pub(crate) fn immich_image(image: &str) -> bool {
    matches!(
        image.split([':', '@']).next(),
        Some("ghcr.io/immich-app/immich-server" | "ghcr.io/immich-app/immich-machine-learning")
    )
}

pub(crate) fn needs_migration(c: &V) -> bool {
    let image = s(&c["image"]);
    !s(&c["project"]).is_empty()
        && immich_image(image)
        && image.split_once(':').is_none_or(|(_, tag)| {
            ["latest", "release"]
                .iter()
                .any(|base| tag == *base || tag.starts_with(&format!("{base}-")))
        })
}

#[derive(PartialEq, Eq, Clone, Copy, Hash)]
enum Phase {
    Setup,
    Inspecting,
    Review,
    Confirm,
    Applying,
    Failed,
    Done,
}

struct Service {
    name: String,
    image: String,
}

struct Check {
    step: advisor::Step,
    checked: bool,
}

struct Saved {
    target: String,
    path: String,
    data: bool,
}

pub(super) struct Migration {
    project: String,
    files: V,
    services: Vec<Service>,
    index: usize,
    target: String,
    intermediate: String,
    notes: String,
    procedure: Procedure,
    checks: Vec<Check>,
    phase: Phase,
    preview: V,
    remaining: VecDeque<String>,
    completed: Vec<String>,
    backup: bool,
    saved: Vec<Saved>,
    confirm: String,
    error: String,
    result: String,
    size: Vec2,
    id: Instant,
}

fn targets(
    immich: bool,
    intermediate: &str,
    target: &str,
) -> Result<VecDeque<String>, &'static str> {
    let mut list = VecDeque::new();
    let mut previous = None;
    for tag in intermediate
        .split(',')
        .filter(|_| !intermediate.trim().is_empty())
        .chain(std::iter::once(target))
        .map(str::trim)
    {
        if list.len() >= 8 {
            return Err("Indiquez huit versions au maximum, cible comprise.");
        }
        if tag.is_empty()
            || tag.len() > 128
            || !tag.as_bytes()[0].is_ascii_alphanumeric()
            || !tag.bytes().any(|c| c.is_ascii_digit())
            || !tag
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err("Indiquez un tag Docker précis par étape, sans dépôt ni espace.");
        }
        let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok();
        if immich
            && !version
                .as_ref()
                .is_some_and(|v| v.major == 4 && v.pre.is_empty() && v.build.is_empty())
        {
            return Err(
                "Pour Immich v4, utilisez une version stable complète, par exemple v4.0.0.",
            );
        }
        if previous
            .as_ref()
            .zip(version.as_ref())
            .is_some_and(|(a, b)| b <= a)
        {
            return Err("Les versions doivent être indiquées dans l’ordre croissant.");
        }
        previous = version;
        let normalized = if immich && !tag.starts_with('v') {
            format!("v{tag}")
        } else {
            tag.to_owned()
        };
        if list.contains(&normalized) {
            return Err("Un palier figure deux fois dans la procédure.");
        }
        list.push_back(normalized);
    }
    Ok(list)
}

impl Migration {
    fn new(inv: &V, project: &str, service: &str) -> Option<Self> {
        let p = arr(&inv["projects"])
            .iter()
            .find(|p| p["name"] == project && !arr(&p["files"]).is_empty())?;
        let mut services = arr(&inv["containers"])
            .iter()
            .filter(|c| c["project"] == project && !s(&c["service"]).is_empty())
            .map(|c| Service {
                name: s(&c["service"]).into(),
                image: s(&c["image"]).into(),
            })
            .collect::<Vec<_>>();
        services.sort_by(|a, b| a.name.cmp(&b.name));
        services.dedup_by(|a, b| a.name == b.name);
        let index = services
            .iter()
            .position(|c| c.name == service)
            .or_else(|| services.iter().position(|c| immich_image(&c.image)))
            .unwrap_or(0);
        let target = if immich_image(&services.get(index)?.image) {
            "v4.0.1"
        } else {
            ""
        };
        Some(Self {
            project: project.into(),
            files: p["files"].clone(),
            services,
            index,
            target: target.into(),
            intermediate: String::new(),
            notes: String::new(),
            procedure: Procedure::default(),
            checks: vec![],
            phase: Phase::Setup,
            preview: V::Null,
            remaining: VecDeque::new(),
            completed: vec![],
            backup: false,
            saved: vec![],
            confirm: String::new(),
            error: String::new(),
            result: String::new(),
            size: Vec2::ZERO,
            id: Instant::now(),
        })
    }

    fn immich(&self) -> bool {
        immich_image(&self.services[self.index].image)
    }

    pub(super) fn applying(&self) -> bool {
        self.phase == Phase::Applying
    }

    fn base_payload(&self) -> V {
        json!({"name":self.project,"files":self.files,"service":self.services[self.index].name,
            "target":self.remaining.front()})
    }

    fn inspect(&mut self) -> Result<V, &'static str> {
        if self.phase != Phase::Setup {
            return Err("Revenez d’abord au choix de la version.");
        }
        self.remaining = targets(self.immich(), &self.intermediate, &self.target)?;
        advisor::validate(&self.notes)?;
        self.checks.clear();
        self.procedure = Procedure::default();
        self.backup = false;
        self.confirm.clear();
        self.error.clear();
        self.preview = V::Null;
        self.phase = Phase::Inspecting;
        let mut request = self.base_payload();
        request["action"] = json!("preview");
        Ok(request)
    }

    fn ready(&self, after: bool) -> bool {
        !self.checks.is_empty()
            && self
                .checks
                .iter()
                .filter(|c| c.step.after == after)
                .all(|c| c.checked)
    }

    fn apply(&mut self) -> Option<V> {
        if self.phase != Phase::Confirm
            || !self.backup
            || self.confirm != self.project
            || !self.ready(false)
            || s(&self.preview["token"]).is_empty()
            || self.remaining.front().map(String::as_str) != self.preview["target"].as_str()
        {
            return None;
        }
        let mut request = self.base_payload();
        request["action"] = json!("apply");
        request["token"] = self.preview["token"].clone();
        request["confirm"] = json!(self.confirm);
        request["backupConfirmed"] = json!(true);
        request["checksConfirmed"] = json!(true);
        self.phase = Phase::Applying;
        Some(request)
    }

    pub(super) fn received(&mut self, response: Result<V, String>) {
        match self.phase {
            Phase::Inspecting => match response {
                Ok(mut v)
                    if !s(&v["token"]).is_empty()
                        && v["dataBackup"]["count"]
                            .as_u64()
                            .zip(v["dataBackup"]["services"].as_array())
                            .is_some_and(|(count, services)| {
                                (count == 0 || !services.is_empty())
                                    && services.iter().all(|name| !s(name).is_empty())
                            })
                        && v["immich"] == self.immich()
                        && v["target"].as_str() == self.remaining.front().map(String::as_str)
                        && arr(&v["images"])
                            .iter()
                            .any(|image| image["service"] == self.services[self.index].name)
                        && arr(&v["images"]).iter().all(|i| {
                            ["from", "to", "service"]
                                .into_iter()
                                .all(|k| !s(&i[k]).is_empty())
                        }) =>
                {
                    self.procedure = Procedure::read(v["procedures"].take());
                    self.checks = advisor::analyse(
                        self.immich(),
                        s(&v["target"]),
                        &self.procedure,
                        &self.notes,
                    )
                    .into_iter()
                    .map(|step| Check {
                        step,
                        checked: false,
                    })
                    .collect();
                    if self.procedure.correspondence(s(&v["target"])).is_err()
                        || self
                            .checks
                            .iter()
                            .any(|c| c.step.evidence == advisor::Evidence::Ambiguous)
                    {
                        self.checks.insert(
                            0,
                            Check {
                                step: advisor::Step::recheck(),
                                checked: false,
                            },
                        );
                    }
                    self.preview = v;
                    self.phase = Phase::Review;
                }
                other => {
                    self.error = other
                        .err()
                        .unwrap_or_else(|| "Le plan reçu ne correspond pas à la demande.".into());
                    self.phase = Phase::Setup;
                }
            },
            Phase::Applying => {
                self.confirm.clear();
                self.backup = false;
                self.preview["token"] = V::Null;
                match response {
                    Ok(v) if !s(&v["message"]).is_empty() && !s(&v["backup"]).is_empty() => {
                        self.result = s(&v["message"]).to_owned();
                        self.saved.push(Saved {
                            target: s(&self.preview["target"]).into(),
                            path: s(&v["backup"]).into(),
                            data: self.preview["dataBackup"]["count"] != 0,
                        });
                        for image in arr(&self.preview["images"]) {
                            if let Some(c) = self
                                .services
                                .iter_mut()
                                .find(|c| image["service"] == c.name)
                            {
                                c.image = s(&image["to"]).into();
                            }
                        }
                        if let Some(version) = self.remaining.pop_front() {
                            self.completed.push(version);
                        }
                        self.phase = Phase::Done;
                    }
                    other => {
                        self.error = other.err().unwrap_or_else(|| {
                            "Réponse incomplète. Vérifiez le projet sur le serveur.".into()
                        });
                        self.phase = Phase::Failed;
                    }
                }
            }
            _ => {}
        }
    }

    fn next_stage(&mut self) {
        if self.phase == Phase::Done && !self.remaining.is_empty() && self.ready(true) {
            let count = self.remaining.len() - 1;
            self.intermediate = self
                .remaining
                .iter()
                .take(count)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            self.error.clear();
            self.checks.clear();
            self.phase = Phase::Setup;
        }
    }
}

impl Pilot {
    pub(crate) fn start_migration(&mut self, project: &str, service: &str) -> bool {
        if self.busy() || self.state.updates.occupied() || self.state.migration.is_some() {
            self.notify("Attendez la fin de l’opération en cours.", true);
            return false;
        }
        let Some(migration) = Migration::new(&self.state.inv, project, service) else {
            self.notify(
                "Un service Compose avec des fichiers accessibles est nécessaire.",
                true,
            );
            return false;
        };
        self.state.migration = Some(migration);
        true
    }
}
