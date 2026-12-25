//! Pure alert state machine. Only fresh samples count towards an incident.
use super::{
    V, arr,
    dashboard::{ServiceHealth, service_health},
    s,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub services: bool,
    pub resources: bool,
    pub updates: bool,
    pub deployments: bool,
    pub recoveries: bool,
    pub limits: [u8; 4],
    pub discreet: bool,
    pub min_mib: u64,
    pub disks: BTreeMap<String, u8>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            services: true,
            resources: true,
            updates: true,
            deployments: false,
            recoveries: true,
            discreet: true,
            min_mib: 0,
            disks: Default::default(),
            limits: [90, 90, 90, 80],
        }
    }
}

#[derive(Default)]
struct Incident {
    missed: u8,
    active: bool,
    successes: u8,
    checked: bool,
}
impl Incident {
    fn observe(&mut self, bad: bool, recovered: bool, required: u8) -> Option<bool> {
        if self.active {
            if recovered {
                *self = Self {
                    checked: self.checked,
                    ..Default::default()
                };
                return Some(false);
            }
        } else if bad {
            self.missed = self.missed.saturating_add(1);
            if self.missed >= required {
                self.active = true;
                return Some(true);
            }
        } else {
            self.missed = 0;
        }
        None
    }
}

#[derive(Default)]
pub(super) struct Rules {
    // Use names rather than ephemeral container IDs to survive recreation.
    known: BTreeMap<String, Incident>,
    limits: [Incident; 4],
    reads: Incident,
    volumes: BTreeMap<String, Incident>,
    updates: HashMap<String, String>,
}

#[derive(Debug)]
pub(super) struct Alert {
    pub id: i32,
    pub title: &'static str,
    pub body: String,
    pub targets: Vec<String>,
}
impl Alert {
    pub fn preview(&self, discreet: bool) -> (&str, &str) {
        if discreet {
            (
                "DockPilot · nouvel événement",
                "Déverrouillez DockPilot pour consulter le détail.",
            )
        } else {
            (self.title, &self.body)
        }
    }
}

pub(super) fn find_notice(rows: Vec<V>, key: &str, id: i32, now: i64) -> Option<V> {
    rows.into_iter().find(|row| {
        row["id"] == id
            && row["server"] == key
            && row["time"]
                .as_i64()
                .is_some_and(|t| t > now - 7 * 86400 && t <= now)
    })
}

pub(super) fn names(names: &[String]) -> String {
    let line = names
        .iter()
        .take(3)
        .map(|name| {
            name.chars()
                .filter(|ch| ch.is_ascii_alphanumeric() || "_.-".contains(*ch))
                .take(40)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > 3 {
        format!("{line} et {} autre(s)", names.len() - 3)
    } else {
        line
    }
}
fn percent(live: &V, key: &str, total: &str) -> Option<f64> {
    let total = live[total].as_f64()?;
    if total <= 0. {
        return None;
    }
    Some(live[key].as_f64()? * 100. / total)
}
/// A Docker snapshot alone cannot establish that an HTTP outage ended.
/// Without policy we also lack the maintenance windows for each service.
pub(super) fn service_snapshot(mut inventory: V, status: &V) -> Option<V> {
    if !status.is_object() || !inventory["containers"].is_array() {
        return None;
    }
    super::operations::merge(&mut inventory, status);
    inventory["expected"] = status["expected"].clone();
    inventory["maintenance"] = status["maintenance"].clone();
    Some(inventory)
}
impl Rules {
    pub fn remember_running(&mut self, inv: &V) {
        for c in arr(&inv["containers"]) {
            let name = s(&c["name"]);
            if !name.is_empty()
                && matches!(
                    service_health(c),
                    ServiceHealth::Healthy | ServiceHealth::Unchecked | ServiceHealth::Starting
                )
            {
                let incident = self.known.entry(name.to_owned()).or_default();
                incident.checked |= matches!(
                    service_health(c),
                    ServiceHealth::Healthy | ServiceHealth::Starting
                );
            }
        }
    }
    pub fn sample(&mut self, prefs: &Preferences, inv: Option<&V>, live: Option<&V>) -> Vec<Alert> {
        let mut alerts = Vec::new();
        let unavailable = inv.is_none() || live.is_none();
        if let Some(bad) = self.reads.observe(unavailable, !unavailable, 3)
            && (bad || prefs.recoveries)
        {
            alerts.push(Alert {
                id: 10,
                targets: vec![],
                title: if bad {
                    "Surveillance interrompue"
                } else {
                    "Surveillance rétablie"
                },
                body: if bad {
                    "Trois relevés incomplets. Vérifiez le serveur et Docker."
                } else {
                    "Les mesures et l’inventaire sont de nouveau accessibles."
                }
                .into(),
            });
        }
        if !prefs.services {
            self.known.clear();
        } else if let Some(cs) = inv.and_then(|v| v["containers"].as_array()) {
            let expected = &inv.unwrap()["expected"];
            let maintenance = &inv.unwrap()["maintenance"];
            let mut current = BTreeMap::new();
            for c in cs {
                let name = s(&c["name"]);
                if name.is_empty() {
                    continue;
                }
                let state = service_health(c);
                if matches!(
                    state,
                    ServiceHealth::Healthy
                        | ServiceHealth::Unchecked
                        | ServiceHealth::Starting
                        | ServiceHealth::Failed
                ) {
                    let incident = self.known.entry(name.to_string()).or_default();
                    incident.checked |=
                        matches!(state, ServiceHealth::Healthy | ServiceHealth::Starting)
                            || c["health"] == "unhealthy";
                }
                current.insert(name, state);
            }
            if let Some(map) = expected.as_object() {
                for (name, mode) in map {
                    if mode == "required" {
                        self.known.entry(name.clone()).or_default();
                    }
                    if mode == "ignored" {
                        self.known.remove(name);
                    }
                }
            }
            let mut down = Vec::new();
            let mut back = Vec::new();
            for (name, incident) in &mut self.known {
                if maintenance[name].is_number() {
                    incident.missed = 0;
                    incident.successes = 0;
                    continue;
                }
                use ServiceHealth::*;
                let health = current.get(name.as_str()).copied().unwrap_or(Stopped);
                let ok = health == Healthy || (health == Unchecked && !incident.checked);
                incident.successes = if ok {
                    incident.successes.saturating_add(1)
                } else {
                    0
                };
                let bad = matches!(health, Failed | Stopped);
                match incident.observe(bad, incident.successes >= 2, 2) {
                    Some(true) => down.push(name.clone()),
                    Some(false) => back.push(name.clone()),
                    _ => {}
                }
            }
            if !down.is_empty() {
                alerts.push(Alert {
                    id: 11,
                    title: if down.len() == 1 {
                        "Service indisponible"
                    } else {
                        "Services indisponibles"
                    },
                    body: names(&down),
                    targets: down,
                });
            }
            if prefs.recoveries && !back.is_empty() {
                alerts.push(Alert {
                    id: 12,
                    title: if back.len() == 1 {
                        "Service rétabli"
                    } else {
                        "Services rétablis"
                    },
                    body: names(&back),
                    targets: back,
                });
            }
        } else {
            for state in self.known.values_mut() {
                state.successes = 0;
                state.missed = 0;
            }
        }
        if !prefs.resources {
            self.volumes.clear();
            self.limits = Default::default();
            return alerts;
        }
        let empty = V::Null;
        let v = live.unwrap_or(&empty);
        let measures = [
            ("Processeur", v["cpu"].as_f64(), "%"),
            ("Mémoire", percent(v, "ram", "ramTotal"), "%"),
            (
                "Disque",
                if arr(&v["filesystems"]).is_empty() {
                    percent(v, "disk", "diskTotal")
                } else {
                    None
                },
                "%",
            ),
            ("Température", v["temp"].as_f64(), "°C"),
        ];
        for (i, (label, value, unit)) in measures.into_iter().enumerate() {
            let Some(value) = value.filter(|n| n.is_finite() && *n >= 0.) else {
                self.limits[i].missed = 0;
                continue;
            };
            let limit = prefs.limits[i] as f64;
            if let Some(bad) = self.limits[i].observe(value >= limit, value <= limit - 5., 3)
                && (bad || prefs.recoveries)
            {
                alerts.push(Alert {
                    id: 20 + i as i32,
                    targets: vec![],
                    title: if bad {
                        "Seuil serveur atteint"
                    } else {
                        "Retour à la normale"
                    },
                    body: format!("{label} · {value:.0} {unit} (seuil {limit:.0} {unit})"),
                });
            }
        }
        let disks = arr(&v["filesystems"]);
        self.volumes
            .retain(|name, _| disks.iter().any(|d| d["name"] == *name));
        for disk in disks {
            let name = s(&disk["name"]);
            if name.is_empty() {
                continue;
            }
            let limit = *prefs.disks.get(name).unwrap_or(&prefs.limits[2]) as f64;
            let peak = [disk["usedPercent"].as_f64(), disk["inodePercent"].as_f64()]
                .into_iter()
                .flatten()
                .reduce(f64::max);
            let free = disk["available"].as_u64().map(|n| n >> 20);
            let low = free.is_some_and(|n| n < prefs.min_mib);
            let warning = peak.is_some_and(|n| n >= limit) || low;
            let stable = peak.is_some_and(|n| n <= limit - 5.) && !low && free.is_some();
            if let Some(bad) = self
                .volumes
                .entry(name.to_string())
                .or_default()
                .observe(warning, stable, 3)
                && (bad || prefs.recoveries)
            {
                let what = if disk["inodePercent"].as_f64().is_some_and(|n| n >= limit) {
                    "inodes"
                } else {
                    "espace"
                };
                alerts.push(Alert {
                    id: 24,
                    targets: vec![],
                    title: if bad {
                        "Disque à surveiller"
                    } else {
                        "Disque rétabli"
                    },
                    body: format!(
                        "{name} · {what} · {} Mio libres",
                        free.map(|n| n.to_string()).unwrap_or_else(|| "—".into())
                    ),
                });
            }
        }
        alerts
    }
    pub fn check_images(&mut self, inv: &V, rows: &[V]) -> Option<Alert> {
        let containers = arr(&inv["containers"])
            .iter()
            .map(|c| (s(&c["id"]), s(&c["name"])))
            .collect::<HashMap<_, _>>();
        self.updates
            .retain(|id, _| containers.contains_key(id.as_str()));
        let mut fresh = Vec::new();
        for row in rows {
            let id = s(&row["id"]);
            let Some(name) = containers.get(id) else {
                continue;
            };
            match s(&row["status"]) {
                "available" => {
                    let hash = s(&row["target"]);
                    if !hash.is_empty() && self.updates.get(id).is_none_or(|old| old != hash) {
                        fresh.push(name.to_string());
                        self.updates.insert(id.into(), hash.into());
                    }
                }
                "current" | "pinned" => {
                    self.updates.remove(id);
                }
                _ => {}
            }
        }
        (!fresh.is_empty()).then(|| Alert {
            id: 30,
            title: if fresh.len() == 1 {
                "Une image à mettre à jour"
            } else {
                "Images à mettre à jour"
            },
            body: names(&fresh),
            targets: fresh,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn notification_requires_the_correct_server_and_an_unexpired_event() {
        let notices = || {
            vec![
                json!({"server":"one","id":10000,"time":100,"body":"api"}),
                json!({"server":"one","id":10001,"time":102,"body":"db"}),
            ]
        };
        assert_eq!(
            find_notice(notices(), "one", 10000, 120).unwrap()["body"],
            "api"
        );
        assert_eq!(
            find_notice(notices(), "one", 10001, 120).unwrap()["body"],
            "db"
        );
        assert!(find_notice(notices(), "two", 10001, 120).is_none());
        assert!(find_notice(notices(), "one", 10001, 8 * 86400).is_none());
    }
    #[test]
    fn docker_alone_never_clears_a_probe_outage() {
        let mut state = Rules::default();
        let prefs = Preferences::default();
        let sample = json!({"containers":[{"name":"web","state":"running"}]});
        let mut check = |status: &V| {
            let inv = service_snapshot(sample.clone(), status);
            state.sample(&prefs, inv.as_ref(), Some(&json!({})))
        };
        let bad = json!({"checks":{"web":{"active":true}}});
        assert!(check(&bad).is_empty());
        assert_eq!(check(&bad)[0].id, 11);
        for _ in 0..2 {
            assert!(check(&V::Null).is_empty());
        }
        let good = json!({"checks":{"web":{"ok":true}}});
        assert!(check(&good).is_empty());
        assert_eq!(check(&good)[0].title, "Service rétabli");
    }
    #[test]
    fn downtime_is_debounced_and_recovers_across_replacement() {
        let mut state = Rules::default();
        let prefs = Preferences::default();
        let up = json!({"containers":[{"name":"web","id":"a","state":"running"},{"name":"old","state":"exited"}]});
        let empty = json!({"containers":[]});
        let mut check = |v: &V| state.sample(&prefs, Some(v), Some(&V::Null));
        assert!(check(&up).is_empty());
        assert!(check(&empty).is_empty());
        assert!(check(&up).is_empty());
        let bad =
            json!({"containers":[{"name":"web","id":"b","state":"running","health":"unhealthy"}]});
        assert!(check(&bad).is_empty());
        let report = check(&bad);
        assert_eq!(report.len(), 1);
        assert_eq!(report[0].body, "web");
        assert!(check(&bad).is_empty());
        assert!(check(&up).is_empty()); // no longer reporting health is not proof
        let healthy =
            json!({"containers":[{"name":"web","id":"b","state":"running","health":"healthy"}]});
        assert!(check(&healthy).is_empty());
        assert_eq!(check(&healthy)[0].title, "Service rétabli");
        assert!(check(&up).is_empty());
    }
    #[test]
    fn sustained_only_and_missing_data_is_not_recovery() {
        let mut rules = Rules::default();
        let p = Preferences::default();
        let mut sample = |cpu: u8| rules.sample(&p, Some(&V::Null), Some(&json!({"cpu":cpu})));
        for cpu in [99, 97, 62, 90, 95] {
            assert!(sample(cpu).is_empty());
        }
        assert_eq!(sample(96)[0].id, 20);
        for cpu in [100, 88, 89] {
            assert!(sample(cpu).is_empty());
        }
        assert!(rules.sample(&p, None, None).is_empty());
        assert_eq!(
            rules.sample(&p, Some(&V::Null), Some(&json!({"cpu":85})))[0].title,
            "Retour à la normale"
        );
        for _ in 0..2 {
            assert!(rules.sample(&p, None, None).is_empty());
        }
        assert_eq!(rules.sample(&p, None, None)[0].id, 10);
        assert!(rules.sample(&p, None, None).is_empty());
    }
    #[test]
    fn stopped_services_and_initial_state_do_not_trigger_premature_alerts() {
        let mut rules = Rules::default();
        let initial = json!({"containers":[
            {"name":"db","state":"running"},
            {"name":"idle","state":"exited","health":"unhealthy"},
            {"name":"proxy","state":"restarting"}
        ]});
        let prefs = Preferences::default();
        rules.remember_running(&initial);
        let mut tick = |inv: &V| rules.sample(&prefs, Some(inv), Some(&V::Null));
        let next = json!({"containers":[initial["containers"][1],initial["containers"][2]]});
        assert!(tick(&next).is_empty());
        let lost = tick(&next);
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].body, "db, proxy");
        assert_eq!(lost[0].targets, ["db", "proxy"]);
        let (title, body) = lost[0].preview(true);
        assert!(!format!("{title}{body}").contains("proxy"));
        assert!(lost[0].preview(false).1.contains("proxy"));
        assert!(tick(&next).is_empty());
    }
    #[test]
    fn custom_thresholds_and_categories_ignore_missing_sensors() {
        let mut rules = Rules::default();
        let mut prefs = Preferences {
            limits: [99, 80, 95, 72],
            recoveries: false,
            ..Default::default()
        };
        let live = json!({"ram":8,"ramTotal":10,"disk":950,"diskTotal":1000,"temp":72,"cpu":90});
        let inv = json!({"containers":[]});
        for _ in 0..2 {
            assert!(rules.sample(&prefs, Some(&inv), Some(&live)).is_empty());
        }
        let warnings = rules.sample(&prefs, Some(&inv), Some(&live));
        assert_eq!(
            warnings.iter().map(|a| a.id).collect::<Vec<_>>(),
            [21, 22, 23]
        );
        let ok = json!({"ram":1,"ramTotal":10,"disk":0,"diskTotal":0,"temp":null});
        assert!(rules.sample(&prefs, Some(&inv), Some(&ok)).is_empty());
        prefs.resources = false;
        for _ in 0..4 {
            assert!(rules.sample(&prefs, Some(&inv), Some(&live)).is_empty());
        }
    }
    #[test]
    fn one_notification_per_new_digest() {
        let mut rules = Rules::default();
        let inv = json!({"containers":[{"id":"a","name":"media"}]});
        let change = |hash: &str| json!({"id":"a","status":"available","target":hash});
        assert!(rules.check_images(&inv, &[change("a1")]).is_some());
        assert!(rules.check_images(&inv, &[change("a1")]).is_none());
        assert!(
            rules
                .check_images(&inv, &[json!({"id":"a","status":"error"})])
                .is_none()
        );
        assert!(rules.check_images(&inv, &[change("a1")]).is_none());
        assert!(rules.check_images(&inv, &[change("a2")]).is_some());
    }
}

#[test]
fn starting_never_closes_a_failure() {
    let mut rules = Rules::default();
    let p = Preferences::default();
    let mut step = |state: &str| {
        rules.sample(&p,Some(&serde_json::json!({"containers":[{"name":"photos","state":"running","health":state}]})),Some(&V::Null))
    };
    let events = [
        "healthy",
        "unhealthy",
        "unhealthy",
        "starting",
        "unhealthy",
        "unhealthy",
        "healthy",
        "healthy",
    ]
    .map(|v| step(v).into_iter().map(|a| a.id).collect::<Vec<_>>());
    assert_eq!(
        events,
        [
            vec![],
            vec![],
            vec![11],
            vec![],
            vec![],
            vec![],
            vec![],
            vec![12]
        ]
    );
}
#[test]
fn scoped_pause_does_not_hide_unrelated_outage() {
    let mut rules = Rules::default();
    let p = Preferences::default();
    let mut inv = serde_json::json!({"containers":[],"expected":{"a":"required","b":"required","c":"ignored"},"maintenance":{"a":123}});
    for name in ["b", "a"] {
        assert!(rules.sample(&p, Some(&inv), Some(&V::Null)).is_empty());
        assert_eq!(rules.sample(&p, Some(&inv), Some(&V::Null))[0].body, name);
        inv["maintenance"] = V::Null;
    }
}
#[test]
fn full_photo_volume_has_its_own_alert() {
    let mut rules = Rules::default();
    let p = Preferences::default();
    let data = serde_json::json!({"disk":20,"diskTotal":100,"filesystems":[{"name":"/photos","inodePercent":100,"usedPercent":18,"available":4096}]});
    for _ in 0..2 {
        assert!(rules.sample(&p, Some(&V::Null), Some(&data)).is_empty())
    }
    assert!(
        rules.sample(&p, Some(&V::Null), Some(&data))[0]
            .body
            .contains("/photos · inodes")
    );
}
