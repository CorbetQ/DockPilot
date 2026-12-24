use super::*;
use std::fs;

#[test]
fn service_alerts_handle_both_docker_health_formats() {
    let mut c = json!({"Id":"abc","Names":["/web"],"State":"running","Status":"Up 2 minutes (unhealthy)","Labels":{"secret":"unused"}});
    assert_eq!(
        service_state(&c),
        json!({"id":"abc","name":"web","state":"running","health":"unhealthy"})
    );
    c["Health"] = json!({"Status":"healthy"});
    assert_eq!(service_state(&c)["health"], "healthy");
}

#[test]
fn http_decoding_is_bounded_and_hides_engine_errors() {
    let reply=b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"a\"\r\n3\r\n:1}\r\n0\r\n\r\n";
    assert_eq!(decode_http(reply).unwrap(), json!({"a":1}));
    assert!(decode_http(&reply[..reply.len() - 6]).is_err());
    let error = decode_http(b"HTTP/1.1 500 Bad\r\n\r\nsecret").unwrap_err();
    assert!(!error.to_string().contains("secret"));
}

#[test]
fn actions_validate_input_before_connecting() {
    assert!(handle("action", &json!({"id":"abcdef123456;ls","action":"start"})).is_err());
    assert!(
        handle(
            "action",
            &json!({"id":"abcdef123456","action":"start --force"})
        )
        .is_err()
    );
    for name in ["../bad", "bad:one", "bad\nname", "A", ""] {
        assert!(!compose::valid_files(name, &[]));
    }
    for path in [
        "/opt/../app.yml",
        "/proc/42/config.yml",
        "/home/config",
        "./app.yml",
        "/a,b.yml",
    ] {
        assert!(!compose::valid_files("valid", &[path.to_string()]));
    }
    let p = json!({"name":"media","files":["/opt/media.yml"],"action":"purge","confirm":"other"});
    assert!(
        handle("composeApply", &p)
            .unwrap_err()
            .to_string()
            .contains("Confirmez")
    );
}

#[test]
fn yaml_errors_and_forged_source_paths_do_not_reveal_data() {
    for s in ["services:\n  web: [very-private", "password: very-private"] {
        let error = compose::check_yaml(&[s.into()]).unwrap_err();
        assert!(!error.to_string().contains("private"));
    }
}

#[test]
fn files_are_atomic_and_protected() -> Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("compose.yml");
    compose::write_file(&path, "a", None)?;
    assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
    assert!(compose::write_file(&path, "b", None).is_err());
    assert!(compose::write_file(&path, "b", Some("stale")).is_err());
    assert_eq!(compose::read_file(&path)?, "a");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640))?;
    compose::write_file(&path, "b", Some("a"))?;
    assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o640);
    let link = temp.path().join("linked.yml");
    symlink(&path, &link)?;
    assert!(compose::read_file(&link).is_err());
    assert!(compose::write_file(&link, "changed", Some("b")).is_err());
    Ok(())
}

#[test]
fn port_and_service_mapping() -> Result<()> {
    let parsed = standalone::parse_ports(&[
        "8080:80".into(),
        "[::1]:8000:80/tcp".into(),
        "53:53/udp".into(),
    ])?;
    assert_eq!(parsed["80/tcp"][1]["HostIp"], "::1");
    assert_eq!(parsed["53/udp"][0]["HostPort"], "53");
    assert!(standalone::parse_ports(&["120000:42".into()]).is_err());
    let p = json!({"PrivatePort":80,"PublicPort":8080,"Type":"tcp"});
    assert_eq!(
        ports(&json!({"Ports":[p,p]})),
        vec![json!({"host":8080,"container":80,"protocol":"tcp"})]
    );
    let compose = json!({"Config":{"Labels":{"com.docker.compose.project":"api"}}});
    assert!(standalone::config(&compose).is_err());
    Ok(())
}

// The ignored tests only use an explicitly supplied, already-local image with /bin/sleep.
// DOCKPILOT_DOCKER_TEST_IMAGE=busybox:1.37 cargo test -p dockpilot-agent docker -- --ignored
struct Fixtures {
    name: String,
    image: String,
    root: tempfile::TempDir,
}
impl Fixtures {
    fn new() -> Result<Self> {
        let image = std::env::var("DOCKPILOT_DOCKER_TEST_IMAGE")?;
        ensure!(
            Regex::new("^[a-zA-Z0-9][a-zA-Z0-9./:_-]*$")?.is_match(&image),
            "Image invalide."
        );
        let root = tempfile::tempdir()?;
        let name = format!(
            "dockpilot-test-{}-{}",
            std::process::id(),
            root.path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .trim_start_matches('.')
                .to_ascii_lowercase()
        );
        Ok(Self { name, image, root })
    }
    fn compose(&self, op: &str, p: Value) -> Result<Value> {
        compose::handle(op, &p, self.root.path())
    }
}
impl Drop for Fixtures {
    fn drop(&mut self) {
        for resource in ["container", "network", "volume"] {
            let args = if resource == "container" { "-aq" } else { "-q" };
            if let Ok(ids) = cli(&[
                resource,
                "ls",
                args,
                "--filter",
                &format!("name={}", self.name),
            ]) {
                for id in ids.lines() {
                    let _ = if resource == "container" {
                        cli(&[resource, "rm", "-f", id])
                    } else {
                        cli(&[resource, "rm", id])
                    };
                }
            }
        }
    }
}

#[test]
#[ignore = "Docker Engine and a local test image"]
fn real_standalone_backup_and_rollback() -> Result<()> {
    let f = Fixtures::new()?;
    let n = &f.name;
    let run = |name: &str| -> Result<String> {
        Ok(cli(&[
            "run",
            "--pull=never",
            "--stop-timeout=1",
            "-d",
            "--name",
            name,
            "-v",
            &format!("{name}:/data"),
            "-p",
            "127.0.0.1::83",
            &f.image,
            "/bin/sleep",
            "180",
        ])?
        .trim()
        .to_owned())
    };
    let id = run(n)?;
    let mut config = handle("config", &json!({"id":id}))?;
    assert_eq!(config["volumes"][0], format!("{n}:/data:rw"));
    config["environment"]
        .as_array_mut()
        .unwrap()
        .push(json!("CUSTOM=literal $(uname)"));
    config["restart"] = json!("unless-stopped");
    handle("recreate", &json!({"id":id,"config":config}))?;
    assert_eq!(inspect(&id)?["State"]["Running"], false);
    let inv = handle("inventory", &json!({}))?;
    let new = items(&inv["containers"])
        .iter()
        .find(|c| c["name"] == n.as_str())
        .unwrap();
    let new_id = text(&new["id"]);
    assert_ne!(id, new_id);
    assert_eq!(new["ports"][0]["container"], 83);
    assert_eq!(
        handle("config", &json!({"id":new_id}))?["environment"],
        config["environment"]
    );
    let stored = storage()?;
    assert_eq!(
        items(&stored["volumes"])
            .iter()
            .find(|v| v["name"] == n.as_str())
            .unwrap()["refs"],
        2
    );
    let other = run(&format!("{n}-blocker"))?;
    let taken = inspect(&other)?["NetworkSettings"]["Ports"]["83/tcp"][0]["HostPort"].clone();
    config["ports"] = json!([format!("127.0.0.1:{}:83/tcp", text(&taken))]);
    let err = handle("recreate", &json!({"id":new_id,"config":config})).unwrap_err();
    assert!(err.to_string().contains("restauré") || err.to_string().contains("conservé"));
    assert_eq!(inspect(new_id)?["State"]["Running"], true);
    assert_eq!(inspect(new_id)?["Name"], format!("/{n}"));
    assert_eq!(
        handle("config", &json!({"id":new_id}))?["restart"],
        "unless-stopped"
    );
    handle("action", &json!({"id":new_id,"action":"remove"}))?;
    assert!(cli(&["volume", "inspect", n]).is_ok());
    Ok(())
}

#[test]
#[ignore = "Docker Compose v2 and a local test image"]
fn real_compose_create_restore_down_and_selective_purge() -> Result<()> {
    let f = Fixtures::new()?;
    let name = &f.name;
    let yaml = format!(
        "services:\n  api:\n    image: {}\n    command: ['/bin/sleep','180']\n    pull_policy: never\n    stop_grace_period: 1s\n    volumes: [data:/data, shared:/shared]\nvolumes:\n  data:\n  shared:\n",
        f.image
    );
    let mut p =
        json!({"name":name,"files":[],"action":"validate","contents":[yaml],"originals":[]});
    let path = f
        .root
        .path()
        .join("projects")
        .join(name)
        .join("compose.yaml");
    f.compose("composeApply", p.clone())?;
    assert!(!path.exists());
    p["action"] = json!("deploy");
    f.compose("composeApply", p.clone())?;
    let inv = inventory(f.root.path())?;
    let project = items(&inv["projects"])
        .iter()
        .find(|g| g["name"] == name.as_str())
        .unwrap();
    assert_eq!(project["files"], json!([path]));
    assert_eq!(
        f.compose("composeRead", project.clone())?["contents"],
        json!([yaml])
    );
    p["files"] = json!([path]);
    p["originals"] = json!(["stale"]);
    assert!(f.compose("composeApply", p.clone()).is_err());
    p["originals"] = json!([yaml]);
    p["contents"] = json!(["services: false"]);
    assert!(f.compose("composeApply", p.clone()).is_err());
    assert_eq!(fs::read_to_string(&path)?, yaml);
    let changed = yaml.replace("'180'", "'181'");
    p["contents"] = json!([changed]);
    f.compose("composeApply", p.clone())?;
    p["originals"] = json!([changed]);
    p["action"] = json!("restore");
    f.compose("composeApply", p.clone())?;
    assert_eq!(fs::read_to_string(path)?, yaml);
    cli(&[
        "create",
        "--pull=never",
        "--name",
        &format!("{name}-other"),
        "-v",
        &format!("{name}_shared:/shared"),
        &f.image,
        "/bin/sleep",
        "180",
    ])?;
    p["contents"] = json!([yaml]);
    p["originals"] = json!([yaml]);
    p["action"] = json!("down");
    f.compose("composeApply", p.clone())?;
    assert!(
        items(&inventory(f.root.path())?["projects"])
            .iter()
            .any(|g| g["name"] == name.as_str())
    );
    p["action"] = json!("purge");
    p["confirm"] = json!(name);
    f.compose("composeApply", p)?;
    assert_eq!(
        cli(&["volume", "ls", "-q", "--filter", &format!("name={name}")])?.trim(),
        format!("{name}_shared")
    );
    Ok(())
}

#[test]
#[ignore = "Docker Compose v2 and a local test image"]
fn real_compose_preserves_multiple_files_and_working_directory() -> Result<()> {
    let f = Fixtures::new()?;
    let cwd = f.root.path();
    let dir = cwd.join("fichiers d'origine");
    fs::create_dir(&dir)?;
    let files = [dir.join("compose.yaml"), dir.join("override.yml")];
    let a = format!(
        "services:\n  api:\n    image: {}\n    command: ['/bin/sleep','180']\n    network_mode: none\n    pull_policy: never\n    stop_grace_period: 1s\n    env_file: .env-test\n",
        f.image
    );
    let b = "services:\n  api:\n    environment:\n      OVERRIDE: before\n";
    fs::write(cwd.join(".env-test"), "CHECK=ok\n")?;
    fs::write(&files[0], &a)?;
    fs::write(&files[1], b)?;
    cli(&[
        "compose",
        "-p",
        &f.name,
        "--project-directory",
        cwd.to_str().unwrap(),
        "-f",
        files[0].to_str().unwrap(),
        "-f",
        files[1].to_str().unwrap(),
        "up",
        "-d",
    ])?;
    let changed = b.replace("before", "after");
    let mut p = json!({"name":f.name,"files":files,"originals":[a,b],"contents":[a,changed],"action":"deploy"});
    f.compose("composeApply", p.clone())?;
    assert_eq!(
        f.compose("composeRead", p.clone())?["contents"],
        json!([a, changed])
    );
    p["originals"] = json!([a, changed]);
    p["action"] = json!("down");
    f.compose("composeApply", p.clone())?;
    p["action"] = json!("validate");
    f.compose("composeApply", p)?;
    Ok(())
}
