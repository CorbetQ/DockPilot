use super::{now_ms, valid_id};
use crate::docker::engine;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn disk_space() -> Option<(u64, u64)> {
    let mut buf = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the C string is static. libc fills the entire statvfs on success.
    let stat = unsafe {
        if libc::statvfs(c"/".as_ptr(), buf.as_mut_ptr()) != 0 {
            return None;
        }
        buf.assume_init()
    };
    let blocks = stat.f_blocks as u64;
    let unit = stat.f_frsize as u64;
    Some((
        blocks.checked_sub(stat.f_bfree as u64)?.checked_mul(unit)?,
        blocks.checked_mul(unit)?,
    ))
}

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
    let disk = disk_space();
    let io = disk_io();
    let net = network();
    Ok(json!({
        "boot":boot.trim(), "time":now_ms(), "uptime":uptime, "ticks":ticks,
        "busy":ticks-cpu[3]-cpu[4], "ram":ram, "ramTotal":total,
        "disk":disk.map(|p| p.0), "diskTotal":disk.map(|p| p.1),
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

pub(super) fn snapshot() -> Result<Value> {
    let mut raw = json!({"": host().context("Mesures Linux indisponibles. Vérifiez /proc.")?});
    // Docker can be starting up or down. Continue collecting Linux data.
    let Ok(Value::Array(rows)) = engine("GET", "/containers/json", None, 2) else {
        return Ok(raw);
    };
    let ids: Vec<_> = rows
        .iter()
        .filter_map(|v| v["Id"].as_str())
        .filter(|id| valid_id(id))
        .collect();
    for batch in ids.chunks(4) {
        std::thread::scope(|scope| {
            let requests: Vec<_> = batch
                .iter()
                .map(|&id| {
                    scope.spawn(move || {
                        let uri = format!("/containers/{id}/stats?stream=false&one-shot=true");
                        engine("GET", &uri, None, 2)
                            .ok()
                            .map(|data| (id, docker_stats(&data)))
                    })
                })
                .collect();
            for req in requests {
                if let Ok(Some((id, counters))) = req.join() {
                    raw[&id[..12]] = counters;
                }
            }
        });
    }
    Ok(raw)
}
