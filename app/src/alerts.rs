//! Pure alert state machine. Only fresh samples count towards an incident.
use super::{V, arr, s};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub services: bool,
    pub resources: bool,
    pub updates: bool,
    pub recoveries: bool,
    pub limits: [u8; 4],
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            services: true,
            resources: true,
            updates: true,
            recoveries: true,
            limits: [90, 90, 90, 80],
        }
    }
}

#[derive(Default)]
struct Incident {
    missed: u8,
    active: bool,
}
impl Incident {
    fn observe(&mut self, bad: bool, recovered: bool, required: u8) -> Option<bool> {
        if self.active {
            if recovered {
                *self = Default::default();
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
    updates: HashMap<String, String>,
}

#[derive(Debug)]
pub(super) struct Alert {
    pub id: i32,
    pub title: &'static str,
    pub body: String,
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
impl Rules {
    pub fn remember_running(&mut self, inv: &V) {
        for c in arr(&inv["containers"]) {
            let name = s(&c["name"]);
            if !name.is_empty() && c["state"] == "running" && c["health"] != "unhealthy" {
                self.known.entry(name.to_owned()).or_default();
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
            let mut up = HashSet::new();
            for c in cs {
                let name = s(&c["name"]);
                if name.is_empty() {
                    continue;
                }
                let online = c["state"] == "running" && c["health"] != "unhealthy";
                // Do not warn about intentionally stopped containers already present at login.
                if c["state"] == "running" || c["state"] == "restarting" {
                    self.known.entry(name.to_owned()).or_default();
                }
                if online {
                    up.insert(name);
                }
            }
            let mut down = Vec::new();
            let mut back = Vec::new();
            for (name, incident) in &mut self.known {
                let ok = up.contains(name.as_str());
                match incident.observe(!ok, ok, 2) {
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
                });
            }
        } else {
            for state in self.known.values_mut() {
                state.missed = 0;
            }
        }
        if !prefs.resources {
            self.limits = Default::default();
            return alerts;
        }
        let empty = V::Null;
        let v = live.unwrap_or(&empty);
        let measures = [
            ("Processeur", v["cpu"].as_f64(), "%"),
            ("Mémoire", percent(v, "ram", "ramTotal"), "%"),
            ("Disque", percent(v, "disk", "diskTotal"), "%"),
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
                    title: if bad {
                        "Seuil serveur atteint"
                    } else {
                        "Retour à la normale"
                    },
                    body: format!("{label} · {value:.0} {unit} (seuil {limit:.0} {unit})"),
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
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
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
        assert_eq!(check(&up)[0].title, "Service rétabli");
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
