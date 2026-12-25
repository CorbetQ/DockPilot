//! Docker access is local to the Linux agent. The Engine socket carries JSON
//! bodies (including environment variables). CLI calls never use a shell.
use anyhow::{Context, Result, anyhow, bail, ensure};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::os::unix::{net::UnixStream, process::CommandExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

mod compose;
mod standalone;
#[cfg(test)]
mod tests;
mod updates;

const ROOT: &str = "/opt/dockpilot";
const MIB: usize = 1024 * 1024;
const MAX_RESPONSE: usize = 32 * MIB;
const PROJECT: &str = "com.docker.compose.project";
const FILES: &str = "com.docker.compose.project.config_files";
const WORKDIR: &str = "com.docker.compose.project.working_dir";

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn items(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn valid_id(id: &str) -> bool {
    (12..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn object_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}
fn decode(data: &[u8]) -> Result<Value> {
    serde_json::from_slice(data).map_err(|_| anyhow!("Réponse Docker illisible."))
}

fn command() -> Command {
    let mut cmd = Command::new("docker");
    for key in [
        "DOCKER_HOST",
        "DOCKER_CONTEXT",
        "DOCKER_TLS",
        "DOCKER_TLS_VERIFY",
        "DOCKER_CERT_PATH",
    ] {
        cmd.env_remove(key);
    }
    cmd.args(["--host", "unix:///var/run/docker.sock"]);
    cmd
}

fn execute(cmd: &mut Command, seconds: u64) -> Result<String> {
    // Drop stderr: Compose errors can contain fully expanded secrets.
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .context("Commande indisponible sur le serveur.")?;
    let stdout = child
        .stdout
        .take()
        .context("Flux de commande indisponible.")?;
    let reader = thread::spawn(move || {
        let mut output = Vec::new();
        stdout
            .take(MAX_RESPONSE as u64 + 1)
            .read_to_end(&mut output)
            .map(|_| output)
    });
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(
                status.success(),
                "Docker a refusé la commande. Vérifiez le service."
            );
            break;
        }
        if started.elapsed() > Duration::from_secs(seconds) {
            // SAFETY: the un-reaped child is leader of the private group created above.
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.wait();
            bail!("Délai dépassé. Vérifiez l’état avant de réessayer.");
        }
        thread::sleep(Duration::from_millis(20));
    }
    let bytes = reader
        .join()
        .map_err(|_| anyhow!("Lecture interrompue."))??;
    ensure!(
        bytes.len() <= MAX_RESPONSE,
        "Réponse Docker trop volumineuse."
    );
    String::from_utf8(bytes).map_err(|_| anyhow!("Encodage de réponse invalide."))
}

fn cli(args: &[&str]) -> Result<String> {
    execute(command().args(args), 120)
}

fn decode_http(bytes: &[u8]) -> Result<Value> {
    let end = bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .context("En-tête Docker manquant.")?;
    let headers = std::str::from_utf8(&bytes[..end])?;
    let mut content = &bytes[end + 4..];
    let code = headers.split_whitespace().nth(1).unwrap_or("");
    ensure!(
        matches!(code, "200" | "201"),
        "Requête refusée par le moteur Docker."
    );
    let chunked = headers
        .lines()
        .filter_map(|s| s.split_once(':'))
        .any(|(key, value)| {
            key.eq_ignore_ascii_case("transfer-encoding")
                && value.trim().eq_ignore_ascii_case("chunked")
        });
    if !chunked {
        return decode(content);
    }
    let mut data = Vec::new();
    loop {
        let at = content
            .windows(2)
            .position(|w| w == b"\r\n")
            .context("Réponse Docker tronquée.")?;
        let size = std::str::from_utf8(&content[..at])?
            .split(';')
            .next()
            .unwrap_or("");
        let n = usize::from_str_radix(size, 16)?;
        if n == 0 {
            break;
        }
        content = &content[at + 2..];
        ensure!(
            n <= content.len().saturating_sub(2) && content[n..].starts_with(b"\r\n"),
            "Réponse Docker tronquée."
        );
        data.extend_from_slice(&content[..n]);
        content = &content[n + 2..];
    }
    decode(&data)
}

/// One HTTP request per Unix stream. Connection: close also bounds the lifetime
/// of the non-streaming stats requests used by the monitoring module.
pub(crate) fn engine(
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout_secs: u64,
) -> Result<Value> {
    ensure!(
        matches!(method, "GET" | "POST")
            && path.starts_with('/')
            && path.bytes().all(|b| b.is_ascii_graphic()),
        "Requête Docker invalide."
    );
    let limit = Duration::from_secs(timeout_secs);
    let start = Instant::now();
    let mut socket =
        UnixStream::connect("/var/run/docker.sock").context("Socket Docker inaccessible.")?;
    socket.set_write_timeout(Some(limit))?;
    let payload = body
        .map(serde_json::to_vec)
        .transpose()?
        .unwrap_or_default();
    write!(
        socket,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        payload.len()
    )?;
    socket.write_all(&payload)?;
    let mut data = Vec::new();
    let mut part = [0; 16 * 1024];
    loop {
        let left = limit.saturating_sub(start.elapsed());
        ensure!(!left.is_zero(), "Délai Docker dépassé.");
        socket.set_read_timeout(Some(left))?;
        let n = socket.read(&mut part)?;
        if n == 0 {
            break;
        }
        ensure!(
            data.len() + n <= MAX_RESPONSE,
            "Réponse Docker trop volumineuse."
        );
        data.extend_from_slice(&part[..n]);
    }
    decode_http(&data)
}

fn inspect(id: &str) -> Result<Value> {
    ensure!(valid_id(id), "Identifiant Docker invalide.");
    let info = engine("GET", &format!("/containers/{id}/json"), None, 15)?;
    ensure!(
        text(&info["Id"]).starts_with(id),
        "Le conteneur a changé. Actualisez la liste."
    );
    Ok(info)
}

fn ports(c: &Value) -> Vec<Value> {
    let mut ports = vec![];
    let mut seen = HashSet::new();
    for p in items(&c["Ports"]) {
        if let Some(host) = p["PublicPort"].as_u64().filter(|n| *n > 0) {
            let key = (host, p["PrivatePort"].as_u64(), text(&p["Type"]));
            if seen.insert(key) {
                ports.push(json!({"host":host,"container":key.1,"protocol":key.2}));
            }
        }
    }
    // The list endpoint omits configured mappings on stopped containers.
    if ports.is_empty()
        && c["State"] != "running"
        && let Ok(info) = inspect(text(&c["Id"]))
        && let Some(map) = info["HostConfig"]["PortBindings"].as_object()
    {
        for (target, bindings) in map {
            let Some((number, protocol)) = target.split_once('/') else {
                continue;
            };
            let Ok(number) = number.parse::<u16>() else {
                continue;
            };
            for binding in items(bindings) {
                if let Ok(host) = text(&binding["HostPort"]).parse::<u16>() {
                    let port = json!({"host":host,"container":number,"protocol":protocol});
                    if !ports.contains(&port) {
                        ports.push(port);
                    }
                }
            }
        }
    }
    ports
}

fn service_state(c: &Value) -> Value {
    let name = text(&c["Names"][0]).trim_start_matches('/');
    let mut item = json!({"id":c["Id"], "name":name, "state":c["State"]});
    if let Some(project) = c["Labels"][PROJECT].as_str() {
        item["project"] = json!(project);
    }
    let status = text(&c["Status"]);
    let health = match text(&c["Health"]["Status"]) {
        "" | "none" if status.contains("(unhealthy)") => "unhealthy",
        "" | "none" if status.contains("(healthy)") => "healthy",
        "" | "none" if status.contains("(health: starting)") => "starting",
        "" | "none" => "",
        health => health,
    };
    if !health.is_empty() {
        item["health"] = json!(health);
    }
    item
}

// A background sample needs neither Docker stats per container nor Compose files.
pub(super) fn service_states() -> Result<Value> {
    let all = engine("GET", "/containers/json?all=1", None, 10)?;
    let records = all.as_array().context("État des services indisponible.")?;
    Ok(json!({"containers":records.iter().map(service_state).collect::<Vec<_>>()}))
}

fn inventory(root: &Path) -> Result<Value> {
    let info = engine("GET", "/info", None, 20)?;
    let all = engine("GET", "/containers/json?all=1", None, 20)?;
    let compose_version = cli(&["compose", "version", "--short"]).unwrap_or_default();
    let mut projects = BTreeMap::<String, Value>::new();
    let mut containers = Vec::new();
    for c in items(&all) {
        let mut item = service_state(c);
        let mounts: Vec<_> = items(&c["Mounts"])
            .iter()
            .filter_map(|m| m["Destination"].as_str())
            .collect();
        item["image"] = c["Image"].clone();
        item["status"] = c["Status"].clone();
        item["ports"] = json!(ports(c));
        item["mounts"] = json!(mounts);
        let labels = &c["Labels"];
        let project = text(&labels[PROJECT]);
        if !project.is_empty() {
            item["project"] = json!(project);
            item["service"] = json!(
                labels["com.docker.compose.service"]
                    .as_str()
                    .unwrap_or(text(&item["name"]))
            );
            let files: Vec<_> = text(&labels[FILES]).split(',').map(String::from).collect();
            let candidate = if compose::valid_files(project, &files) {
                json!(files)
            } else {
                json!([])
            };
            let entry = projects
                .entry(project.into())
                .or_insert_with(|| candidate.clone());
            if *entry != candidate {
                *entry = json!([]);
            }
        }
        containers.push(item);
    }
    compose::add_saved(root, &mut projects);
    let groups: Vec<_> = projects
        .into_iter()
        .map(|(name, files)| {
            let list = containers.iter().filter(|item| item["project"] == name);
            let total = list.clone().count();
            let running = list.filter(|item| item["state"] == "running").count();
            let status = if running == 0 {
                "Arrêté".to_string()
            } else {
                format!("{running}/{total} en marche")
            };
            json!({"name":name,"files":files,"status":status})
        })
        .collect();
    Ok(
        json!({"hostname":info["Name"],"os":info["OperatingSystem"],"engine":info["ServerVersion"],
        "compose":compose_version.trim(),"containers":containers,"projects":groups}),
    )
}

fn storage() -> Result<Value> {
    let usage = engine("GET", "/system/df?type=image&type=volume", None, 90)?;
    let vols = usage["Volumes"]
        .as_array()
        .or_else(|| usage["VolumeUsage"]["Items"].as_array());
    let imgs = usage["Images"]
        .as_array()
        .or_else(|| usage["ImageUsage"]["Items"].as_array());
    let volumes: Vec<_> = vols.into_iter().flatten().map(|v| json!({"name":v["Name"],"driver":v["Driver"],
        "size":v["UsageData"]["Size"].as_i64().unwrap_or(-1),"refs":v["UsageData"]["RefCount"].as_i64().unwrap_or(-1)})).collect();
    let images: Vec<_> = imgs.into_iter().flatten().map(|i| {
        let tags = items(&i["RepoTags"]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
        let name = if tags.is_empty() || tags == "<none>:<none>" {text(&i["Id"])} else {&tags};
        json!({"name":name,"id":i["Id"],"size":i["Size"].as_i64().unwrap_or(-1),"refs":i["Containers"].as_i64().unwrap_or(-1)})
    }).collect();
    let output = execute(Command::new("df").arg("-kP").env("LC_ALL", "C"), 30)?;
    let pattern = Regex::new(r"^(\S+)\s+(\d+)\s+(\d+)\s+[-\d]+\s+\d+%\s+(.+)$")?;
    let mut disks = Vec::new();
    for line in output.lines() {
        let Some(m) = pattern.captures(line) else {
            continue;
        };
        let path = &m[4];
        if path != "/"
            && (matches!(
                &m[1],
                "tmpfs" | "devtmpfs" | "overlay" | "shm" | "udev" | "squashfs"
            ) || matches!(
                path.split('/').nth(1),
                Some("proc" | "sys" | "snap" | "dev")
            ))
        {
            continue;
        }
        disks.push(
            json!({"path":path,"used":m[3].parse::<u64>()?.saturating_mul(1024),
            "total":m[2].parse::<u64>()?.saturating_mul(1024)}),
        );
    }
    Ok(json!({"volumes":volumes,"images":images,"disks":disks}))
}

fn action(id: &str, verb: &str) -> Result<Value> {
    ensure!(
        matches!(verb, "start" | "stop" | "restart" | "remove"),
        "Action Docker inconnue."
    );
    let info = inspect(id)?;
    let cid = text(&info["Id"]);
    if matches!(verb, "stop" | "remove") {
        ensure!(
            info["HostConfig"]["AutoRemove"] == false,
            "Suppression automatique activée sur ce conteneur."
        );
        cli(&["container", "stop", cid])?;
        if verb == "remove" {
            cli(&["container", "rm", cid])?;
        }
    } else {
        cli(&["container", verb, cid])?;
    }
    Ok(Value::Null)
}

pub fn handle(op: &str, p: &Value) -> Result<Value> {
    let id = text(&p["id"]);
    match op {
        "inventory" => inventory(Path::new(ROOT)),
        "storage" => storage(),
        "action" => action(id, text(&p["action"])),
        "config" | "recreate" => standalone::handle(op, p),
        "checkUpdates" | "updateContainer" => updates::handle(op, p),
        "recovery" | "composeRead" | "composeApply" | "composeMigrate" => {
            compose::handle(op, p, Path::new(ROOT))
        }
        _ => bail!("Opération Docker inconnue."),
    }
}
