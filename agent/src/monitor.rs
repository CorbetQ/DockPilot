//! Linux live metrics and persistent, minute-resolution measurements.
//! Each SSH call is independent. A baseline belongs to just one desktop session.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

mod filesystems;
mod history;
mod probe;
mod service;
#[cfg(test)]
mod tests;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn valid_id(id: &str) -> bool {
    (12..=64).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn measure(raw: &Value, previous: &Value, max_interval: f64) -> Value {
    // The empty key identifies the host, matching the first collector's DB layout.
    let host = &raw[""];
    let old = &previous[""];
    let elapsed = host["uptime"]
        .as_f64()
        .zip(old["uptime"].as_f64())
        .map(|(a, b)| a - b)
        .filter(|&dt| {
            dt > 0. && dt <= max_interval && host["boot"].is_string() && host["boot"] == old["boot"]
        });
    let mut samples = json!({});
    if let Some(items) = raw.as_object() {
        for (id, current) in items {
            let last = &previous[id];
            // Individual Docker requests from a batch may finish many
            // seconds after the host sample, especially on a large machine.
            let elapsed = elapsed
                .map(|dt| {
                    dt + (current["delayMs"].as_f64().unwrap_or_default()
                        - last["delayMs"].as_f64().unwrap_or_default())
                        / 1000.
                })
                .filter(|&dt| dt > 0. && dt <= max_interval);
            let delta = |k: &str| -> Option<f64> {
                elapsed?;
                Some(current[k].as_u64()?.checked_sub(last[k].as_u64()?)? as f64)
            };
            let cores = if id.is_empty() {
                Some(1.)
            } else {
                current["cores"].as_f64()
            };
            // Docker counts one saturated logical core as 100%, unlike the host.
            let cpu = delta("ticks")
                .zip(delta("busy"))
                .zip(cores)
                .filter(|((ticks, _), n)| *ticks > 0. && *n > 0.)
                .map(|((ticks, busy), n)| (busy / ticks).min(1.) * 100. * n);
            let mut sample =
                json!({"cpu":cpu, "ram":current["ram"],"ramTotal":current["ramTotal"]});
            for key in ["rx", "tx", "read", "write"] {
                sample[key] = json!(delta(key).zip(elapsed).map(|(diff, dt)| diff / dt));
            }
            if id.is_empty() {
                for key in [
                    "time",
                    "disk",
                    "diskTotal",
                    "temp",
                    "uptime",
                    "coverage",
                    "filesystems",
                    "storagePartial",
                ] {
                    sample[key] = current[key].clone();
                }
            }
            if !id.is_empty() {
                sample["time"] = current["time"].clone();
            }
            samples[id] = sample;
        }
    }
    samples
}

fn live_sample(mut raw: Value, previous: &Value, max_interval: f64) -> Result<Value> {
    let mut points = measure(&raw, previous, max_interval);
    let mut result = points
        .as_object_mut()
        .and_then(|map| map.remove(""))
        .context("Relevé de l’hôte absent.")?;
    result["containers"] = points;
    if let Some(host) = raw[""].as_object_mut() {
        for key in ["coverage", "filesystems", "storagePartial"] {
            host.remove(key);
        }
    }
    result["_baseline"] = raw;
    Ok(result)
}

// Allow scheduling and network jitter between 30 s polls, but reject missed samples.
const ALERT_INTERVAL_LIMIT: f64 = 45.;
pub(super) fn alert_sample(p: &Value) -> Result<Value> {
    live_sample(
        json!({"":probe::for_alerts()?}),
        &p["_baseline"],
        ALERT_INTERVAL_LIMIT,
    )
}

pub fn handle(op: &str, p: &Value) -> Result<Value> {
    let paths = service::Paths::system();
    match op {
        "live" => {
            let raw = if p["hostOnly"] == true {
                json!({"":probe::host()?})
            } else {
                probe::snapshot(p)?
            };
            live_sample(raw, &p["_baseline"], 30.)
        }
        "history" => {
            let hours = p["hours"].as_f64().unwrap_or_default();
            let id = match &p["id"] {
                Value::Null => "",
                Value::String(s) => s.as_str(),
                _ => bail!("Identifiant Docker incorrect."),
            };
            ensure!(
                hours > 0. && hours <= 720. && (id.is_empty() || valid_id(id)),
                "Période ou identifiant Docker incorrect."
            );
            let short = &id[..id.len().min(12)];
            history::read(&paths.db(), hours, short, now_ms() / 1000)
                .context("Historique indisponible. Vérifiez le collecteur.")
        }
        "collector" => {
            let systemd = service::Systemd;
            match p["action"].as_str() {
                Some("status") => (),
                Some("install") => service::configure(&paths, &systemd, true)?,
                Some("uninstall") => service::configure(&paths, &systemd, false)?,
                _ => bail!("Action du collecteur inconnue."),
            }
            Ok(service::status(&paths, &systemd))
        }
        _ => bail!("Mesure inconnue."),
    }
}

pub fn collect() -> Result<()> {
    let paths = service::Paths::system();
    paths.check_state()?;
    history::record(&paths.db(), &probe::snapshot(&Value::Null)?)
}
