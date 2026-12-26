//! Optional, explicit server-side checks. No shell, no config from images or release notes.
use anyhow::{Context, Result, ensure};
use serde_json::{Value as V, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;

mod probes;
const BASE: &str = "/var/lib/dockpilot-guard";
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn uid() -> u32 {
    // SAFETY: geteuid has no preconditions or side effects.
    unsafe { libc::geteuid() }
}
fn home() -> Result<PathBuf> {
    let p = if uid() == 0 {
        PathBuf::from(BASE)
    } else {
        PathBuf::from(std::env::var_os("HOME").context("Dossier privé absent.")?)
            .join(".dockpilot-guard")
    };
    ensure!(p.is_absolute(), "Dossier privé invalide.");
    if !p.try_exists()? {
        match fs::DirBuilder::new().mode(0o700).create(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => (),
        }
    }
    let m = p.symlink_metadata()?;
    ensure!(
        m.is_dir() && m.uid() == uid() && m.mode() & 0o077 == 0 && p.canonicalize()? == p,
        "Dossier de supervision non privé."
    );
    Ok(p)
}
fn lock(p: &Path, key: &str) -> Result<fs::File> {
    let f = fs::OpenOptions::new()
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .create(true)
        .append(true)
        .open(p.join(key))?;
    fs2::FileExt::lock_exclusive(&f)?;
    Ok(f)
}
fn read(p: &Path, key: &str) -> Result<V> {
    let f = p.join(key);
    if !f.try_exists()? {
        return Ok(V::Null);
    }
    let m = f.symlink_metadata()?;
    ensure!(
        m.is_file() && m.uid() == uid() && m.len() < 4 * 1024 * 1024 && m.mode() & 0o077 == 0,
        "Fichier de supervision invalide."
    );
    Ok(serde_json::from_slice(&fs::read(f)?)?)
}
fn write(p: &Path, key: &str, v: &V) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(p)?;
    tmp.write_all(&serde_json::to_vec(v)?)?;
    tmp.as_file().sync_all()?;
    tmp.persist(p.join(key))?;
    fs::File::open(p)?.sync_all()?;
    Ok(())
}
fn ident(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 160
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-@".contains(&c))
}
fn clean(v: &V) -> &str {
    v.as_str().filter(|s| ident(s)).unwrap_or_default()
}
fn auditable(op: &str, p: &V) -> bool {
    match op {
        "operations" => p["action"] != "status",
        "collector" => p["action"] != "status",
        "composeMigrate" => p["action"] == "apply",
        "composeApply" => p["action"] != "validate",
        "action" | "recreate" | "updateContainer" | "sshRootSet" | "apiInstall" | "recovery" => {
            true
        }
        _ => false,
    }
}
fn record(p: &Path, mut row: V, result: &str) -> Result<V> {
    let _guard = lock(p, "journal.lock")?;
    let old = read(p, "journal.json")?;
    let at = now();
    row["time"] = json!(at);
    row["result"] = json!(result);
    let mut rows = vec![row];
    rows.extend(
        old.as_array()
            .into_iter()
            .flatten()
            .filter(|r| r["time"].as_u64().unwrap_or(0) > at.saturating_sub(30 * 86400))
            .take(499)
            .cloned(),
    );
    let journal = V::Array(rows);
    write(p, "journal.json", &journal)?;
    Ok(journal)
}
fn actor(input: &V) -> V {
    let login = fs::read_to_string("/proc/self/loginuid")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|v| *v != u32::MAX);
    let sudo = std::env::var("SUDO_USER").ok().filter(|s| ident(s));
    // The separate, read-only observer dispatcher cannot enter track().
    // Never trust a client-supplied role. Record the effective UID separately.
    json!({"role":"admin","loginUid":login,"sudo":sudo,"declared":clean(&input["initialUser"]),"uid":uid()})
}
fn running_names(op: &str, p: &V) -> Vec<String> {
    if !(matches!(
        op,
        "composeApply" | "composeMigrate" | "updateContainer" | "recreate"
    ) || op == "action" && p["action"] == "restart")
    {
        return vec![];
    }
    let inv = crate::docker::service_states().unwrap_or_default();
    let project = clean(&p["name"]);
    let id = clean(&p["id"]);
    inv["containers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| {
            c["state"] == "running"
                && (if op.starts_with("compose") {
                    !project.is_empty() && c["project"] == project
                } else {
                    id.len() >= 12 && clean(&c["id"]).starts_with(id)
                })
        })
        .map(|c| clean(&c["name"]).to_string())
        .filter(|s| !s.is_empty())
        .take(512)
        .collect()
}
pub fn track(input: &V, op: &str, p: &V, run: impl FnOnce() -> Result<V>) -> Result<V> {
    if !auditable(op, p) {
        return run();
    }
    let base=home().context("Journal privé inaccessible. Vérifiez le dossier de supervision avant de modifier le serveur.")?;
    let id = format!("{}-{}", now(), std::process::id());
    let action = match clean(&p["action"]) {
        _ if op == "sshRootSet" && p["enabled"] == true => "enable",
        _ if op == "sshRootSet" && p["enabled"] == false => "restore",
        a @ ("apply" | "down" | "purge" | "deploy" | "update" | "install" | "uninstall"
        | "restore" | "start" | "stop" | "restart" | "remove" | "save" | "verify"
        | "retire" | "list" | "export" | "disable" | "enable" | "clear" | "test" | "add"
        | "delete" | "maintenance" | "relay" | "heartbeat") => a,
        _ => "",
    };
    let target = ["name", "id", "service", "project"]
        .iter()
        .map(|k| clean(&p[*k]))
        .find(|v| !v.is_empty())
        .unwrap_or("serveur");
    let row = json!({"id":id,"op":op,"action":action,"target":target,"actor":actor(input)});
    record(&base, row.clone(), "en cours")?;
    let scoped = running_names(op, p);
    let key = format!("op-{id}.json");
    let result = if scoped.is_empty() {
        run()
    } else {
        write(&base, &key, &json!({"until":now()+6*3600,"names":scoped})).and_then(|_| {
            let result = run();
            let _ = fs::remove_file(base.join(key));
            result
        })
    };
    finish(&base, row, result)
}
fn finish(base: &Path, row: V, result: Result<V>) -> Result<V> {
    let operations = row["op"] == "operations";
    let logged = record(base, row, if result.is_ok() { "terminé" } else { "échec" });
    let mut response = result?;
    let journal = logged.context(
        "Opération effectuée mais journal incomplet. Vérifiez le résultat avant toute nouvelle action."
    )?;
    // The response must include the final event, not just the preceding request.
    if operations {
        response["journal"] = journal;
    }
    Ok(response)
}
fn maintenance(base: &Path) -> Result<V> {
    let mut map = serde_json::Map::new();
    if let Some(planned) = read(base, "planned.json")?.as_object() {
        for (k, v) in planned {
            if v.as_u64().is_some_and(|t| t > now()) {
                map.insert(k.clone(), v.clone());
            }
        }
    }
    let now = now();
    for entry in fs::read_dir(base)? {
        let name = entry?.file_name();
        let k = name.to_string_lossy();
        if (k.starts_with("op-") && k.ends_with(".json")) || k == "maintenance.json" {
            let value = read(base, &k).unwrap_or_default();
            let until = value["until"].as_u64().unwrap_or_default();
            if until <= now {
                continue;
            }
            for service in value["names"].as_array().into_iter().flatten() {
                let key = clean(service);
                if !key.is_empty() {
                    map.insert(key.to_string(), json!(until));
                }
            }
        }
    }
    Ok(V::Object(map))
}
fn public(base: &Path) -> Result<V> {
    let snapshot = read(base, "snapshot.json")?;
    let config = read(base, "config.json")?;
    let at = now();
    let fresh = snapshot["time"]
        .as_u64()
        .is_some_and(|s| at.saturating_sub(s) <= 180 && s <= at + 30);
    let mut statuses = json!({});
    if let Some(items) = config["checks"].as_object() {
        for name in items.keys() {
            statuses[name] = if fresh {
                snapshot["checks"][name].clone()
            } else {
                V::Null
            };
        }
    }
    Ok(
        json!({"now":at,"maintenance":maintenance(base)?,"expected":config["expected"],"time":snapshot["time"],"checks":statuses,"fresh":fresh,"states":snapshot["states"],"docker":snapshot["docker"],"relayFailed":snapshot["relayFailed"]}),
    )
}
pub fn incidents() -> Result<V> {
    public(&home()?)
}
pub fn tick() -> Result<()> {
    probes::tick(&home()?)
}
fn configure(base: &Path, p: &V) -> Result<()> {
    let _guard = lock(base, "watch.lock")?;
    let mut cfg = read(base, "config.json")?;
    let old = cfg.clone();
    probes::change(&mut cfg, p)?;
    let mut saved = read(base, "snapshot.json")?;
    let name = clean(&p["service"]);
    if old["checks"][name] != cfg["checks"][name]
        && let Some(map) = saved["checks"].as_object_mut()
    {
        // Changing the destination invalidates its old samples. It is not proof
        // of recovery. Wait for two new successes before closing an open outage.
        if let Some(prior) = map.remove(name)
            && prior["active"] == true
            && cfg["checks"][name].is_object()
            && cfg["expected"][name] != "ignored"
        {
            map.insert(name.into(), json!({"active":true,"since":prior["since"]}));
        }
    }
    if old["expected"][name] != cfg["expected"][name]
        && let Some(map) = saved["states"].as_object_mut()
    {
        map.remove(name);
    }
    if old["relay"] != cfg["relay"] {
        saved["delivered"] = V::Null;
    }
    // Silently forget removed or muted checks without falsely reporting recovery.
    let still_active = saved["states"][name]["active"] == true
        || (saved["checks"][name]["active"] == true && cfg["expected"][name] != "ignored");
    if !still_active && let Some(list) = saved["delivered"].as_array_mut() {
        list.retain(|v| v != name);
    }
    write(base, "snapshot.json", &saved)?;
    write(base, "config.json", &cfg)
}
pub fn handle(p: &V) -> Result<V> {
    let base = home()?;
    let action = p["action"].as_str().unwrap_or("status");
    if action != "status" {
        ensure!(
            uid() == 0,
            "La configuration des sondes nécessite une session administrateur root."
        );
        let _guard = lock(&base, "config.lock")?;
        match action {
            "maintenance" => {
                let name = clean(&p["service"]);
                let minutes = p["minutes"]
                    .as_u64()
                    .filter(|m| *m <= 360)
                    .context("Durée invalide.")?;
                ensure!(!name.is_empty(), "Sélectionnez un service.");
                let mut names = read(&base, "planned.json")?;
                names[name] = json!(now() + 60 * minutes);
                if let Some(o) = names.as_object_mut() {
                    o.retain(|_, v| v.as_u64().unwrap_or(0) > now())
                }
                write(&base, "planned.json", &names)?;
            }
            "install" | "uninstall" => probes::install(&base, action == "install")?,
            "test" => probes::tick(&base)?,
            _ => configure(&base, p)?,
        }
    }
    let cfg = read(&base, "config.json")?;
    let mut result = public(&base)?;
    result["relay"] = json!(cfg["relay"].is_string());
    result["heartbeat"] = json!(cfg["heartbeat"].is_string());
    result["installed"] = json!(
        base.join("agent").is_file()
            && Path::new("/etc/systemd/system/dockpilot-watch.timer").is_file()
    );
    // Mutations get their journal directly from finish() after the final write.
    if action != "status" {
        return Ok(result);
    }
    let _guard = lock(&base, "journal.lock")?;
    let mut rows = read(&base, "journal.json")?;
    if let Some(list) = rows.as_array_mut() {
        let n = list.len();
        list.retain(|v| v["time"].as_u64().unwrap_or_default() > now().saturating_sub(30 * 86400));
        if n != list.len() {
            write(&base, "journal.json", &rows)?;
        }
    }
    result["journal"] = rows;
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_log_has_bounded_metadata_and_no_payload() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let input = json!({"initialUser":"alice","password":"NEVER","payload":{"env":"SECRET"}});
        record(
            base,
            json!({"actor":actor(&input),"op":"composeApply"}),
            "échec",
        )
        .unwrap();
        let journal = read(base, "journal.json").unwrap().to_string();
        assert!(
            journal.contains("alice") && !journal.contains("SECRET") && !journal.contains("NEVER")
        );
        assert!(!auditable("live", &V::Null));
        assert!(auditable("action", &V::Null));
        assert_eq!(
            base.join("journal.json").metadata().unwrap().mode() & 0o077,
            0
        );
    }
    #[test]
    fn operation_response_contains_final_server_role_and_matching_result() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let row =
            json!({"id":"request-1","op":"operations","actor":actor(&json!({"role":"observer"}))});
        let before = record(base, row.clone(), "en cours").unwrap();
        let result = finish(base, row, Ok(json!({"journal":before}))).unwrap();
        let journal = &result["journal"];
        assert_eq!(journal, &read(base, "journal.json").unwrap());
        assert_eq!(journal[0]["id"], journal[1]["id"]);
        assert_eq!(journal[0]["result"], "terminé");
        assert_eq!(journal[0]["actor"]["role"], "admin");
        assert_eq!(journal[1]["result"], "en cours");
    }

    #[test]
    fn changing_failed_probe_discards_old_response_but_not_incident() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let mut p = json!({"service":"api","action":"save","mode":"required","url":"https://old.test/check","code":200});
        configure(base, &p).unwrap();
        write(base,"snapshot.json",&json!({"time":now(),"checks":{"api":{"active":true,"count":2,"status":503,"since":10}},"delivered":["api"]})).unwrap();
        p["url"] = json!("https://new.test/check");
        configure(base, &p).unwrap();
        let saved = read(base, "snapshot.json").unwrap();
        assert_eq!(saved["checks"]["api"], json!({"active":true,"since":10}));
        assert_eq!(saved["delivered"], json!(["api"]));
        p["url"] = json!("");
        p["remove"] = json!(true);
        configure(base, &p).unwrap();
        let saved = read(base, "snapshot.json").unwrap();
        assert_eq!(saved["delivered"], json!([]));
        assert!(saved["checks"]["api"].is_null());
    }

    #[test]
    fn maintenance_expires_and_is_scoped() {
        let d = tempfile::tempdir().unwrap();
        write(
            d.path(),
            "op-1.json",
            &json!({"until":now()+60,"names":["photos"]}),
        )
        .unwrap();
        write(d.path(), "op-2.json", &json!({"until":1,"names":["web"]})).unwrap();
        let state = public(d.path()).unwrap();
        assert!(
            state["maintenance"]["photos"].is_number() && state["maintenance"]["web"].is_null()
        );
    }
}

#[test]
fn config_change_preserves_other_incidents_and_private_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    configure(base,&json!({"service":"web","action":"save","mode":"required","url":"https://web.test/check","code":200})).unwrap();
    write(
        base,
        "snapshot.json",
        &json!({"time":now(),"checks":{"web":{"active":true}},"delivered":["web"]}),
    )
    .unwrap();
    configure(
        base,
        &json!({"action":"heartbeat","url":"https://witness.test/private"}),
    )
    .unwrap();
    configure(
        base,
        &json!({"service":"photos","action":"save","mode":"ignored","url":""}),
    )
    .unwrap();
    configure(
        base,
        &json!({"service":"web","action":"save","mode":"auto","url":""}),
    )
    .unwrap();
    let report = public(base).unwrap();
    assert_eq!(report["checks"]["web"]["active"], true);
    assert!(!report.to_string().contains("https://"));
    configure(
        base,
        &json!({"service":"web","action":"save","mode":"auto","url":"","remove":true}),
    )
    .unwrap();
    assert!(public(base).unwrap()["checks"].get("web").is_none());
}
