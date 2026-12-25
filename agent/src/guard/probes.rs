use super::*;
use anyhow::bail;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
const SERVICE: &str = "dockpilot-watch.service";
const TIMER: &str = "dockpilot-watch.timer";
const UNIT: &str = "# DockPilot watch v1
[Unit]
Description=DockPilot verification des services
After=docker.service network-online.target
[Service]
Type=oneshot
ExecStart=/var/lib/dockpilot-guard/agent watch
TimeoutStartSec=55
UMask=0077
ProtectSystem=strict
ProtectHome=yes
ReadWritePaths=/var/lib/dockpilot-guard
NoNewPrivileges=yes
PrivateTmp=yes
CapabilityBoundingSet=
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK
";
const SCHEDULE: &str = "# DockPilot watch v1
[Unit]
Description=DockPilot verification periodique
[Timer]
OnActiveSec=5
OnUnitActiveSec=60
AccuracySec=2
[Install]
WantedBy=timers.target
";
fn ctl(args: &[&str]) -> Result<()> {
    ensure!(
        Command::new("/usr/bin/systemctl")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?
            .success(),
        "Échec systemd. Vérifiez dockpilot-watch.timer."
    );
    Ok(())
}
pub(super) fn install(base: &Path, enable: bool) -> Result<()> {
    let dir = Path::new("/etc/systemd/system");
    ensure!(
        Path::new("/run/systemd/system").is_dir(),
        "systemd est requis."
    );
    let bin = base.join("agent");
    let units = [(SERVICE, UNIT), (TIMER, SCHEDULE)];
    for (name, data) in units {
        let path = dir.join(name);
        if path.try_exists()? {
            ensure!(
                path.symlink_metadata()?.is_file() && fs::read_to_string(path)? == data,
                "Unité système étrangère. Installation annulée."
            );
        }
    }
    if enable {
        ensure!(
            Path::new("/usr/bin/curl").is_file(),
            "Installez curl sur le serveur."
        );
        let mut f = NamedTempFile::new_in(base)?;
        std::io::copy(
            &mut fs::File::open(std::env::current_exe()?)?,
            f.as_file_mut(),
        )?;
        use std::os::unix::fs::PermissionsExt;
        f.as_file()
            .set_permissions(fs::Permissions::from_mode(0o700))?;
        f.as_file().sync_all()?;
        drop(f.persist(&bin)?);
        for (name, data) in units {
            let path = dir.join(name);
            if !path.try_exists()? {
                let mut file = NamedTempFile::new_in(dir)?;
                file.write_all(data.as_bytes())?;
                file.as_file()
                    .set_permissions(fs::Permissions::from_mode(0o644))?;
                file.persist_noclobber(path)?;
            }
        }
        ctl(&["daemon-reload"])?;
        ctl(&["enable", "--now", TIMER])?;
    } else {
        ensure!(
            bin.is_file() && dir.join(TIMER).is_file() && dir.join(SERVICE).is_file(),
            "Installation incomplète. Contrôlez les unités."
        );
        ctl(&["disable", "--now", TIMER])?;
        ctl(&["stop", SERVICE])?;
        for (name, _) in units {
            fs::remove_file(dir.join(name))?;
        }
        fs::remove_file(bin)?;
        ctl(&["daemon-reload"])?;
    }
    Ok(())
}
fn endpoint(value: &str, relay: bool) -> bool {
    if value.is_empty()
        || value.len() > 1024
        || !value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b":/_-.?&%=+~".contains(&c))
    {
        return false;
    }
    if !relay && value.starts_with("tcp://") {
        return value[6..]
            .parse::<std::net::SocketAddr>()
            .is_ok_and(|s| s.port() != 0);
    }
    let Some(rest) = value.strip_prefix("https://").or_else(|| {
        if !relay {
            value.strip_prefix("http://")
        } else {
            None
        }
    }) else {
        return false;
    };
    let auth = rest.split('/').next().unwrap_or_default();
    let host = if let Some((h, n)) = auth.split_once(':') {
        if !matches!(n.parse::<u16>(), Ok(1..)) {
            return false;
        }
        h
    } else {
        auth
    };
    host.split('.')
        .all(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
}
pub(super) fn change(cfg: &mut V, p: &V) -> Result<()> {
    let name = clean(&p["service"]);
    let url = p["url"].as_str().unwrap_or_default();
    match clean(&p["action"]) {
        "save" => {
            ensure!(!name.is_empty(), "Nom du service manquant.");
            ensure!(
                matches!(p["mode"].as_str(), Some("auto" | "required" | "ignored")),
                "Attente inconnue."
            );
            if url.is_empty() {
                if p["remove"] == true
                    && let Some(map) = cfg["checks"].as_object_mut()
                {
                    map.remove(name);
                }
            } else {
                ensure!(
                    endpoint(url, false),
                    "Adresse de sonde invalide. Utilisez https://hôte/chemin ou tcp://IP:port."
                );
                ensure!(
                    cfg["checks"].get(name).is_some()
                        || cfg["checks"].as_object().is_none_or(|m| m.len() < 16),
                    "Maximum de 16 sondes indépendantes."
                );
                let status = p["code"]
                    .as_u64()
                    .filter(|n| (100..600).contains(n))
                    .context("Code HTTP invalide.")?;
                cfg["checks"][name] = json!({"url":url,"code":status});
            }
            if p["mode"] == "auto" {
                if let Some(map) = cfg["expected"].as_object_mut() {
                    map.remove(name);
                }
            } else {
                cfg["expected"][name] = p["mode"].clone();
            }
        }
        "relay" | "heartbeat" => {
            ensure!(
                url.is_empty() || endpoint(url, true),
                "Adresse HTTPS requise, sans identifiant ni redirection."
            );
            cfg[clean(&p["action"])] = if url.is_empty() { V::Null } else { json!(url) };
        }
        _ => bail!("Action de veille inconnue."),
    }
    Ok(())
}
// URL may contain a private path. Keep it off the process command line, log and UI responses.
fn http(url: &str, body: Option<&str>) -> Option<u64> {
    if !endpoint(url, body.is_some()) {
        return None;
    }
    let mut cmd = Command::new("/usr/bin/curl");
    cmd.args([
        "--disable",
        "--silent",
        "--no-location",
        "--globoff",
        "--proto",
        "=https,http",
        "--connect-timeout",
        "2",
        "--max-time",
        "3",
        "--output",
        "/dev/null",
        "--write-out",
        "%{http_code}",
        "--config",
        "-",
    ]);
    let mut config = format!("url = \"{url}\"\n");
    if let Some(msg) = body {
        cmd.args(["--header", "Content-Type: text/plain; charset=utf-8"]);
        config.push_str(&format!("data-raw = \"{msg}\"\n"));
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let sent = child.stdin.take()?.write_all(config.as_bytes());
    let out = child.wait_with_output().ok()?;
    if sent.is_err() || !out.status.success() {
        return None;
    }
    std::str::from_utf8(&out.stdout).ok()?.parse().ok()
}
fn probe(spec: &V) -> V {
    let url = spec["url"].as_str().unwrap_or_default();
    let start = Instant::now();
    let (ok, status) = if let Some(tcp) = url.strip_prefix("tcp://") {
        (
            tcp.parse().ok().is_some_and(|s| {
                std::net::TcpStream::connect_timeout(&s, Duration::from_secs(2)).is_ok()
            }),
            None,
        )
    } else {
        let code = http(url, None);
        (code.is_some() && code == spec["code"].as_u64(), code)
    };
    json!({"ok":ok,"status":status,"ms":start.elapsed().as_millis()})
}
fn advance(old: &V, bad: Option<bool>, time: u64) -> V {
    let active = old["active"] == true;
    let count = if bad.is_none() {
        0
    } else if old["bad"] == json!(bad) {
        old["count"].as_u64().unwrap_or(0).saturating_add(1).min(2)
    } else {
        1
    };
    let down = if count == 2 {
        bad.unwrap_or(active)
    } else {
        active
    };
    let since = if active == down {
        old["since"].as_u64().unwrap_or(time)
    } else {
        time
    };
    json!({"bad":bad,"count":count,"active":down,"since":since})
}
// A Docker healthcheck may disappear temporarily during a recreation. A bare
// running state after a known healthcheck must not resolve the old outage.
fn required_service(old: &V, inventory: Option<&V>, name: &str, muted: bool, time: u64) -> V {
    let mut checked = old["checked"] == true;
    let bad = inventory.and_then(|v| {
        let containers = v["containers"].as_array()?;
        let Some(c) = containers.iter().find(|c| c["name"] == name) else {
            return Some(true);
        };
        let health = c["health"].as_str().unwrap_or_default();
        checked |= !matches!(health, "" | "none");
        match c["state"].as_str()? {
            "running" => match health {
                "healthy" => Some(false),
                "unhealthy" => Some(true),
                "" | "none" if !checked => Some(false),
                _ => None,
            },
            "dead" | "exited" | "restarting" | "paused" | "created" | "removing" => Some(true),
            _ => None,
        }
    });
    let mut state = advance(old, if muted { None } else { bad }, time);
    state["checked"] = json!(checked);
    state
}
// Reserve a distinct label for the daemon. A container may itself be named Docker.
const ENGINE: &str = "Moteur Docker";
fn notification(delivered: &V, failing: &[String]) -> Option<String> {
    use std::collections::BTreeSet;
    let old: BTreeSet<_> = delivered
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(V::as_str)
        .filter(|s| *s == ENGINE || ident(s))
        .collect();
    let new: BTreeSet<_> = failing
        .iter()
        .map(String::as_str)
        .filter(|s| *s == ENGINE || ident(s))
        .collect();
    if old == new {
        return None;
    }
    let mut parts = Vec::new();
    for (label, names) in [
        (
            "Incident sur",
            new.difference(&old).copied().collect::<Vec<_>>(),
        ),
        ("Services rétablis", old.difference(&new).copied().collect()),
        ("Encore en panne", old.intersection(&new).copied().collect()),
    ] {
        if !names.is_empty() {
            parts.push(format!("{label} {}", names.join(", ")))
        }
    }
    Some(format!("DockPilot - {}", parts.join(" · ")))
}
pub(super) fn tick(base: &Path) -> Result<()> {
    let _guard = lock(base, "watch.lock")?;
    let config = read(base, "config.json")?;
    let previous = read(base, "snapshot.json")?;
    let current = now();
    let mut prior = previous.clone();
    if !previous["time"]
        .as_u64()
        .is_some_and(|t| t <= current && current - t < 180)
    {
        for group in ["checks", "states"] {
            if let Some(map) = prior[group].as_object_mut() {
                for state in map.values_mut() {
                    state["count"] = json!(0);
                }
            }
        }
        if prior["docker"].is_object() {
            prior["docker"]["count"] = json!(0);
        }
    }
    let muted = maintenance(base)?;
    let mut checks = json!({});
    if let Some(specs) = config["checks"].as_object() {
        let pairs: Vec<_> = specs.iter().collect();
        for group in pairs.chunks(4) {
            std::thread::scope(|s| {
                let jobs = group
                    .iter()
                    .map(|(key, spec)| (*key, s.spawn(|| probe(spec))))
                    .collect::<Vec<_>>();
                for (name, job) in jobs {
                    checks[name] = job.join().unwrap_or_default();
                }
            })
        }
    }
    let inv = crate::docker::service_states().ok();
    // A deployment can start while network checks are still in flight.
    let latest = maintenance(base)?;
    let paused = |name: &str| muted[name].is_number() || latest[name].is_number();
    let mut states = json!({});
    let mut failing = Vec::new();
    if let Some(expected) = config["expected"].as_object() {
        for (name, mode) in expected {
            if mode != "required" {
                continue;
            }
            let state = required_service(
                &prior["states"][name],
                inv.as_ref(),
                name,
                paused(name),
                current,
            );
            if state["active"] == true {
                failing.push(name.clone());
            }
            states[name] = state;
        }
    }
    if let Some(map) = checks.as_object_mut() {
        for (name, row) in map {
            let failure = row["ok"].as_bool().map(|ok| !ok);
            let state = advance(
                &prior["checks"][name],
                if paused(name) { None } else { failure },
                current,
            );
            for k in ["active", "since", "count", "bad"] {
                row[k] = state[k].clone();
            }
            if row["active"] == true && config["expected"][name] != "ignored" {
                failing.push(name.clone());
            }
        }
    }
    let docker = advance(&prior["docker"], Some(inv.is_none()), current);
    if docker["active"] == true {
        failing.push(ENGINE.into());
    }
    failing.sort();
    failing.dedup();
    let mut delivered = previous["delivered"].clone();
    let mut failed = false;
    if let Some(url) = config["relay"].as_str()
        && let Some(message) = notification(&delivered, &failing)
    {
        if http(url, Some(&message)).is_some_and(|n| (200..300).contains(&n)) {
            delivered = json!(failing);
        } else {
            failed = true;
        }
    }
    if let Some(url) = config["heartbeat"].as_str()
        && !http(url, Some("DockPilot")).is_some_and(|n| (200..300).contains(&n))
    {
        failed = true;
    }
    if read(base, "config.json")? == config {
        write(
            base,
            "snapshot.json",
            &json!({"time":current,"checks":checks,"states":states,"docker":docker,"delivered":delivered,"relayFailed":failed}),
        )?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicit_safe_destinations() {
        for s in ["https://a.org/abc?token=test", "https://ntfy.sh/topic"] {
            assert!(endpoint(s, true));
        }
        for s in [
            "http://localhost",
            "file:///etc/hosts",
            "https://a/a\nnext",
            "https://a:100000",
            "https://a:00",
            "https://secret@a/b",
            "https://a/{1,2}",
        ] {
            assert!(!endpoint(s, true));
        }
        assert!(endpoint("tcp://127.0.0.1:8080", false));
    }
    #[test]
    fn http_and_tcp_health_are_independent_of_process_state() {
        use std::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        assert_eq!(probe(&json!({"url":format!("tcp://{addr}")}))["ok"], true);
        drop(l.accept().unwrap());
        if !Path::new("/usr/bin/curl").is_file() {
            return;
        }
        let t = std::thread::spawn(move || {
            use std::io::Read;
            let (mut client, _) = l.accept().unwrap();
            let mut buf = [0; 512];
            let _ = client.read(&mut buf);
            client.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let r = probe(&json!({"url":format!("http://{addr}/"),"code":200}));
        assert_eq!(r["ok"], false);
        assert_eq!(r["status"], 503);
        t.join().unwrap();
    }
    #[test]
    fn required_services_need_stable_health_after_disappearance() {
        let mut state = V::Null;
        for (health, active) in [
            ("unhealthy", false),
            ("unhealthy", true),
            ("starting", true),
            ("", true),
            ("none", true),
            ("unknown", true),
            ("healthy", true),
            ("", true),
            ("healthy", true),
            ("healthy", false),
        ] {
            let item = json!({"containers":[{"name":"web","state":"running","health":health}]});
            state = required_service(&state, Some(&item), "web", false, 100);
            assert_eq!(state["active"], active, "{health}");
            assert_eq!(state["checked"], true);
        }
    }
    #[test]
    fn unknown_and_maintenance_interrupt_confirmation_without_losing_outage() {
        let mut state = V::Null;
        let absent = json!({"containers":[]});
        let running = json!({"containers":[{"name":"web","state":"running"}]});
        for (inventory, muted, active) in [
            (Some(&absent), false, false),
            (Some(&absent), false, true),
            (Some(&running), false, true),
            (None, false, true),
            (Some(&running), false, true),
            (Some(&running), true, true),
            (Some(&running), false, true),
            (Some(&running), false, false),
        ] {
            state = required_service(&state, inventory, "web", muted, 100);
            assert_eq!(state["active"], active);
        }
    }
    #[test]
    fn partial_recovery_is_not_announced_as_a_new_outage() {
        let old = json!(["api", "db"]);
        assert!(notification(&old, &["db".into(), "api".into()]).is_none());
        let msg = notification(&old, &["db".into()]).unwrap();
        assert_eq!(
            msg,
            "DockPilot - Services rétablis api · Encore en panne db"
        );
        let msg = notification(&old, &["db".into(), "photos".into()]).unwrap();
        assert_eq!(
            msg,
            "DockPilot - Incident sur photos · Services rétablis api · Encore en panne db"
        );
        assert_ne!("Docker", ENGINE);
    }
    #[test]
    fn outage_needs_two_samples_and_uncertainty_never_closes_it() {
        let mut r = V::Null;
        for (msg, state) in [
            (Some(true), false),
            (Some(true), true),
            (None, true),
            (Some(false), true),
            (Some(false), false),
        ] {
            r = advance(&r, msg, 100);
            assert_eq!(r["active"], state);
        }
    }
}
