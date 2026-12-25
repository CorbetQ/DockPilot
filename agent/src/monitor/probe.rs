use super::{now_ms, valid_id};
use crate::docker::engine;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fs, path::Path};

use super::filesystems;
use std::time::{Duration, Instant};

fn temperature() -> Option<f64> {
    for (dir, name, value) in [
        ("/sys/class/thermal", "type", "temp"),
        ("/sys/class/hwmon", "name", "temp1_input"),
    ] {
        for path in fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|s| s.path())
        {
            let Ok(sensor) = fs::read_to_string(path.join(name)) else {
                continue;
            };
            let sensor = sensor.to_lowercase();
            if ![
                "cpu",
                "soc",
                "x86_pkg_temp",
                "coretemp",
                "k10temp",
                "zenpower",
            ]
            .iter()
            .any(|s| sensor.contains(s))
            {
                continue;
            }
            if let Some(milli) = fs::read_to_string(path.join(value))
                .ok()
                .and_then(|v| v.trim().parse::<i64>().ok())
            {
                return Some(milli as f64 / 1000.);
            }
        }
    }
    None
}

fn add(pair: &mut Option<(u64, u64)>, a: u64, b: u64) {
    let (x, y) = pair.get_or_insert((0, 0));
    *x = x.saturating_add(a);
    *y = y.saturating_add(b);
}

fn network() -> Option<(u64, u64)> {
    let (mut physical, mut fallback) = (None, None);
    for line in fs::read_to_string("/proc/net/dev").ok()?.lines() {
        let Some((name, data)) = line.trim().split_once(':') else {
            continue;
        };
        let mut fields = data.split_whitespace();
        let Some(rx) = fields.next().and_then(|v| v.parse().ok()) else {
            continue;
        };
        let Some(tx) = fields.nth(7).and_then(|v| v.parse().ok()) else {
            continue;
        };
        if Path::new("/sys/class/net")
            .join(name)
            .join("device")
            .exists()
        {
            add(&mut physical, rx, tx);
        } else if name != "lo"
            && !["docker", "br-", "veth", "virbr", "tun", "tap", "wg"]
                .iter()
                .any(|s| name.starts_with(s))
        {
            add(&mut fallback, rx, tx);
        }
    }
    // Avoid accounting for the same packets on both a physical link and its bridge.
    physical.or(fallback)
}

fn disk_io() -> Option<(u64, u64)> {
    let mut bytes = None;
    for line in fs::read_to_string("/proc/diskstats").ok()?.lines() {
        let parts: Vec<_> = line.split_whitespace().collect();
        if parts.len() < 10 {
            continue;
        }
        let dev = parts[2];
        if ["loop", "ram", "zram", "dm-", "md", "sr"]
            .iter()
            .any(|s| dev.starts_with(s))
            || !Path::new("/sys/block").join(dev).exists()
        {
            continue;
        }
        // Kernel diskstats counts 512-byte sectors even on advanced format drives.
        if let (Ok(r), Ok(w)) = (parts[5].parse::<u64>(), parts[9].parse::<u64>()) {
            add(&mut bytes, r.saturating_mul(512), w.saturating_mul(512));
        }
    }
    bytes
}

pub(super) fn host() -> Result<Value> {
    let uptime = fs::read_to_string("/proc/uptime")?
        .split_whitespace()
        .next()
        .context("Durée de fonctionnement indisponible.")?
        .parse::<f64>()?;
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let cpu: Vec<u64> = fs::read_to_string("/proc/stat")?
        .split_whitespace()
        .skip(1)
        .take(8)
        .filter_map(|v| v.parse().ok())
        .collect();
    ensure!(cpu.len() == 8, "Compteurs Linux incomplets.");
    let ticks = cpu.iter().sum::<u64>();
    let memory = fs::read_to_string("/proc/meminfo")?;
    let kib = |name| {
        memory.lines().find_map(|line| {
            let value = line.strip_prefix(name)?.split_whitespace().next()?;
            value.parse::<u64>().ok()?.checked_mul(1024)
        })
    };
    let total = kib("MemTotal:");
    let ram = total
        .zip(kib("MemAvailable:"))
        .and_then(|(a, b)| a.checked_sub(b));
    let disk = filesystems::stats("/").unwrap_or(Value::Null);
    let io = disk_io();
    let net = network();
    Ok(json!({
        "boot":boot.trim(), "time":now_ms(), "uptime":uptime, "ticks":ticks,
        "busy":ticks-cpu[3]-cpu[4], "ram":ram, "ramTotal":total,
        "disk":disk["used"], "diskTotal":disk["usable"],
        "rx":net.map(|p| p.0), "tx":net.map(|p| p.1),
        "read":io.map(|p| p.0), "write":io.map(|p| p.1), "temp":temperature()
    }))
}

pub(super) fn docker_stats(row: &Value) -> Value {
    let cpu = &row["cpu_stats"];
    let cores = cpu["online_cpus"].as_u64().filter(|&v| v > 0).or_else(|| {
        cpu["cpu_usage"]["percpu_usage"]
            .as_array()
            .map(|a| a.len() as u64)
    });
    let memory = &row["memory_stats"];
    let stats = &memory["stats"];
    let cache = stats["total_inactive_file"]
        .as_u64()
        .or_else(|| stats["inactive_file"].as_u64())
        .unwrap_or_default();
    let ram = memory["usage"]
        .as_u64()
        .map(|v| if cache < v { v - cache } else { v });
    let net = |key: &str| {
        row["networks"]
            .as_object()
            .filter(|map| !map.is_empty())
            .and_then(|map| {
                map.values()
                    .try_fold(0u64, |sum, link| sum.checked_add(link[key].as_u64()?))
            })
    };
    let io = |op: &str| {
        row["blkio_stats"]["io_service_bytes_recursive"]
            .as_array()
            .filter(|v| !v.is_empty())
            .and_then(|v| {
                v.iter()
                    .filter(|item| {
                        item["op"]
                            .as_str()
                            .is_some_and(|s| s.eq_ignore_ascii_case(op))
                    })
                    .try_fold(0u64, |sum, item| sum.checked_add(item["value"].as_u64()?))
            })
    };
    json!({
        "busy":cpu["cpu_usage"]["total_usage"].as_u64(), "ticks":cpu["system_cpu_usage"].as_u64(),
        "cores":cores, "ram":ram, "ramTotal":memory["limit"].as_u64(),
        "rx":net("rx_bytes"), "tx":net("tx_bytes"), "read":io("read"), "write":io("write")
    })
}

fn docker_get(uri: &str) -> Result<Value> {
    engine("GET", uri, None, 2)
}

fn volumes(host: &mut Value, rows: Option<&[Value]>, get: &impl Fn(&str) -> Result<Value>) {
    let info = get("/info").ok();
    let root = info.as_ref().and_then(|v| v["DockerRootDir"].as_str());
    host["filesystems"] = filesystems::list(rows.unwrap_or_default(), root);
    host["storagePartial"] = json!(
        rows.is_none()
            || root.is_none()
            || host["filesystems"].as_array().is_none_or(
                |disks| disks.is_empty() || disks.iter().any(|d| d["available"].is_null())
            )
    );
}

pub(super) fn for_alerts() -> Result<Value> {
    let mut data = host()?;
    let containers = docker_get("/containers/json?all=1").ok();
    volumes(
        &mut data,
        containers
            .as_ref()
            .and_then(Value::as_array)
            .map(Vec::as_slice),
        &docker_get,
    );
    Ok(data)
}

// Never queue a new batch close to the SSH deadline. Continue from the
// skipped IDs on the next pass so a slow engine cannot starve the same IDs.
fn take_snapshot(
    request: &Value,
    budget: Duration,
    get: impl Fn(&str) -> Result<Value> + Sync,
) -> Result<Value> {
    let begin = Instant::now();
    let mut raw = json!({"": host().context("Mesures Linux indisponibles. Vérifiez /proc.")?});
    let listing = get("/containers/json").ok();
    let rows = listing.as_ref().and_then(Value::as_array);
    volumes(&mut raw[""], rows.map(Vec::as_slice), &get);
    let Some(rows) = rows else {
        raw[""]["coverage"] = json!({"expected":null,"measured":0,"partial":true,"reason":"Inventaire Docker indisponible"});
        return Ok(raw);
    };
    let mut ids: Vec<_> = rows
        .iter()
        .filter_map(|v| v["Id"].as_str())
        .filter(|id| valid_id(id))
        .collect();
    let priority = request["priority"]
        .as_str()
        .and_then(|focus| ids.iter().position(|&id| id == focus))
        .map(|index| ids.remove(index));
    let size = ids.len().max(1);
    let offset = (request["offset"].as_u64().unwrap_or_default() as usize) % size;
    ids.rotate_left(offset);
    if let Some(id) = priority {
        ids.insert(0, id);
    }
    let get = &get;
    let mut tried = 0;
    for batch in ids.chunks(4) {
        if tried != 0 && begin.elapsed() >= budget {
            break;
        }
        std::thread::scope(|scope| {
            let requests: Vec<_> = batch
                .iter()
                .map(|&id| {
                    scope.spawn(move || {
                        let uri = format!("/containers/{id}/stats?stream=false&one-shot=true");
                        let row = get(&uri).ok()?;
                        let mut stats = docker_stats(&row);
                        // A zero-value object while the process disappears is not a sample.
                        if stats["ram"].is_null()
                            && stats["ticks"].is_null()
                            && stats["rx"].is_null()
                        {
                            return None;
                        }
                        stats["delayMs"] = json!(begin.elapsed().as_millis());
                        stats["time"] = json!(now_ms());
                        Some((id, stats))
                    })
                })
                .collect();
            for req in requests {
                if let Ok(Some((id, counters))) = req.join() {
                    raw[&id[..12]] = counters;
                }
            }
        });
        tried += batch.len();
    }
    let measured = raw.as_object().unwrap().len() - 1;
    raw[""]["coverage"] = json!({"expected":rows.len(),"measured":measured,"partial":measured!=rows.len(),
        "skipped":ids.len()-tried, "errors":rows.len()-measured-(ids.len()-tried),
        "next":(offset+tried-usize::from(priority.is_some()))%size,"durationMs":begin.elapsed().as_millis()});
    Ok(raw)
}

pub(super) fn snapshot(request: &Value) -> Result<Value> {
    take_snapshot(request, Duration::from_secs(11), docker_get)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic(
        count: usize,
        latency: u64,
        budget: Duration,
        p: &Value,
        fail: bool,
    ) -> Result<Value> {
        take_snapshot(p, budget, |url| match url {
            "/info" => Ok(json!({"DockerRootDir":"/var/lib/docker"})),
            "/containers/json" => Ok(Value::Array(
                (0..count)
                    .map(|i| json!({"Id":format!("{i:012x}")}))
                    .collect(),
            )),
            _ if fail && url.contains("/000000000001/") => anyhow::bail!("indisponible"),
            _ => {
                std::thread::sleep(Duration::from_millis(latency));
                Ok(json!({"memory_stats":{"usage":1}}))
            }
        })
    }

    #[test]
    fn partial_response_keeps_host_and_counts_only_successes() -> Result<()> {
        let raw = synthetic(2, 0, Duration::from_secs(2), &Value::Null, true)?;
        let data = super::super::live_sample(raw, &Value::Null, 30.)?;
        assert_eq!(data["coverage"]["expected"], 2);
        assert_eq!(data["coverage"]["measured"], 1);
        assert_eq!(data["coverage"]["partial"], true);
        assert_eq!(data["coverage"]["errors"], 1);
        assert!(data["disk"].is_number());
        assert_eq!(data["containers"].as_object().unwrap().len(), 1);
        let empty = take_snapshot(&Value::Null, Duration::ZERO, |_| anyhow::bail!("absent"))?;
        assert_eq!(empty[""]["coverage"]["partial"], true);
        assert!(empty[""]["coverage"]["expected"].is_null());
        Ok(())
    }

    #[test]
    fn round_robin_on_timeout_and_visible_first() -> Result<()> {
        let raw = synthetic(
            9,
            0,
            Duration::ZERO,
            &json!({"priority":"000000000008"}),
            false,
        )?;
        assert!(raw["000000000008"].is_object());
        assert_eq!(raw[""]["coverage"]["skipped"], 5);
        let next = synthetic(
            9,
            0,
            Duration::ZERO,
            &json!({"priority":"000000000008","offset":raw[""]["coverage"]["next"]}),
            false,
        )?;
        assert!(next["000000000003"].is_object());
        assert!(next["000000000004"].is_object());
        Ok(())
    }

    #[test]
    #[ignore = "Simulated Docker API latency measurement"]
    fn measure_bounded_stats() -> Result<()> {
        fn cpu() -> f64 {
            let mut ts = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // SAFETY: ts is an initialized, writable timespec.
            assert_eq!(
                unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) },
                0
            );
            ts.tv_sec as f64 + ts.tv_nsec as f64 / 1e9
        }
        for n in [26, 100] {
            let mut wall = Vec::new();
            let mut host_times = Vec::new();
            let cpu_start = cpu();
            let run = Instant::now();
            let mut ages = Vec::new();
            for _ in 0..5 {
                let begin = Instant::now();
                let worker = std::thread::spawn(move || {
                    synthetic(n, 320, Duration::from_secs(11), &Value::Null, false)
                });
                std::thread::sleep(Duration::from_millis(100));
                let at = Instant::now();
                let _ = super::super::handle("live", &json!({"hostOnly":true}))?;
                host_times.push(at.elapsed().as_millis());
                let raw = worker.join().unwrap()?;
                wall.push(begin.elapsed().as_millis());
                assert_eq!(raw[""]["coverage"]["measured"], n);
                let oldest = raw
                    .as_object()
                    .unwrap()
                    .iter()
                    .filter(|(key, _)| !key.is_empty())
                    .filter_map(|(_, item)| item["time"].as_i64())
                    .min()
                    .unwrap();
                ages.push(now_ms() - oldest);
            }
            let load = (cpu() - cpu_start) * 100. / run.elapsed().as_secs_f64();
            wall.sort();
            host_times.sort();
            ages.sort();
            eprintln!(
                "{n} Docker services, latency=320 ms, elapsed samples in ms: {wall:?}; p95={} ms; host p95={} ms; oldest age p95={} ms; process CPU {load:.2}%",
                wall[4], host_times[4], ages[4]
            );
        }
        Ok(())
    }
}
