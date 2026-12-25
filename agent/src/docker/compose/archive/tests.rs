use super::*;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;

fn container(path: &Path) -> Value {
    json!({"Name":"/photos","Mounts":[
        {"Type":"bind","RW":true,"Source":path,"Destination":"/library"}
    ]})
}

fn folder(state: &Path) -> Result<tempfile::TempDir> {
    let dir = tempfile::tempdir_in(state)?;
    fs::set_permissions(dir.path(), Permissions::from_mode(0o700))?;
    Ok(dir)
}

#[test]
fn round_trip_bind_volume_and_manifest() -> Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let state = root.join("state");
    let source = root.join("photos de famille");
    fs::create_dir(&source)?;
    let dir = source.join("albums");
    fs::create_dir(&dir)?;
    fs::write(dir.join("photo"), vec![7; MIB + 12])?;
    fs::hard_link(dir.join("photo"), dir.join("copy"))?;
    symlink("../other", dir.join("link"))?;
    let db = root.join("postgres");
    fs::create_dir(&db)?;
    let config = root.join("--checkpoint-action=exit");
    fs::write(&config, "private")?;
    let bind = container(&source);
    let volume = json!({"Type":"volume","Driver":"local","Name":"test",
        "Source":db,"RW":true,"Destination":"/pgdata"});
    let second = json!({"Name":"/pg","Mounts":[volume, bind["Mounts"][0],
        {"Type":"bind","Source":config,"RW":true,"Destination":"/settings"}]});
    let plan = prepare(&[bind, second], &state, |name| {
        Ok(json!({"Name":name,"Driver":"local","Options":null,"Mountpoint":db}))
    })?;
    assert_eq!(plan.summary()["count"], 3);
    assert!(plan.bytes > MIB as u64);
    assert!(plan.free > plan.bytes);
    assert!(!state.exists());
    assert!(!plan.summary().to_string().contains("photos"));
    // The shutdown checkpoint belongs in the archive, not in the live plan.
    fs::write(db.join("pg_control"), "clean shutdown")?;
    fs::create_dir(&state)?;
    let target = folder(&state)?;
    let out = target.path();
    plan.save(out)?;
    assert!(plan.save(out).is_err());
    let manifest = read_file(&out.join("data.json"))?;
    let manifest = decode(manifest.as_bytes())?;
    assert_eq!(manifest["version"], 1);
    assert_eq!(items(&manifest["archives"]).len(), 3);
    assert!(
        Command::new("sha256sum")
            .current_dir(out)
            .args(["--check", "--status", "data.sha256"])
            .status()?
            .success()
    );
    for entry in items(&manifest["archives"]) {
        let path = out.join(text(&entry["file"]));
        assert_eq!(entry["bytes"], path.metadata()?.len());
        assert_eq!(path.metadata()?.mode() & 0o777, 0o600);
        let restore = tempfile::tempdir()?;
        let restored = restore.path();
        assert!(
            Command::new("tar")
                .current_dir(restored)
                .arg("-xf")
                .arg(&path)
                .status()?
                .success()
        );
        if entry["source"] == json!(source) {
            assert_eq!(items(&entry["mounts"]).len(), 2);
            let dir = restored.join("albums");
            assert_eq!(fs::read(dir.join("photo"))?, vec![7; MIB + 12]);
            assert_eq!(dir.join("copy").metadata()?.nlink(), 2);
            assert_eq!(fs::read_link(dir.join("link"))?, Path::new("../other"));
            assert!(!restored.join("other").exists());
        } else if entry["source"] == json!(db) {
            assert_eq!(entry["mounts"][0]["volume"], "test");
            assert_eq!(
                fs::read_to_string(restored.join("pg_control"))?,
                "clean shutdown"
            );
        } else {
            assert_eq!(entry["directory"], false);
            assert_eq!(
                fs::read_to_string(restored.join(config.file_name().unwrap()))?,
                "private"
            );
        }
        fs::write(&path, "corruption")?;
        assert!(
            stream::verify(
                &path,
                text(&entry["sha256"]),
                Instant::now() + Duration::from_secs(2)
            )
            .is_err()
        );
    }
    Ok(())
}

#[test]
fn nonpersistent_mounts_do_not_require_stopping_writers() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("socket");
    let _socket = UnixListener::bind(&path)?;
    let mut info = container(&path);
    info["Mounts"].as_array_mut().unwrap().extend([
        json!({"Type":"tmpfs", "RW":true}),
        json!({"Type":"volume","Driver":"external","RW":false}),
    ]);
    let plan = plan(&[info], root.path())?;
    assert_eq!(plan.summary()["count"], 0);
    assert_eq!(plan.summary()["skipped"], 3);
    assert_eq!(plan.summary()["bytes"], 0);
    Ok(())
}

#[test]
fn fail_closed_for_dangling_recursive_and_custom_sources() -> Result<()> {
    let root = tempfile::tempdir()?;
    let state = root.path().join("state");
    for path in [
        "/",
        "/var/lib",
        "/var/lib/docker",
        "/etc/shadow",
        "/run/secrets",
        "/proc/self",
        "/sys/devices",
        "/home/user",
        "/root/.ssh/id_rsa",
    ] {
        assert!(scan::allowed(Path::new(path), &state, true).is_err());
    }
    for path in [&state, root.path(), &root.path().join("absent")] {
        assert!(plan(&[container(path)], &state).is_err());
    }
    let link = root.path().join("link");
    let folder = root.path().join("folder");
    fs::create_dir(&folder)?;
    symlink(&folder, &link)?;
    assert!(plan(&[container(&link)], &state).is_err());
    assert!(plan(&[json!({})], &state).is_err());
    let mut info = container(&folder);
    info["Mounts"][0]["Type"] = json!("volume");
    info["Mounts"][0]["Name"] = json!("db");
    info["Mounts"][0]["Driver"] = json!("external");
    assert!(prepare(&[info.clone()], &state, |_| panic!()).is_err());
    info["Mounts"][0]["Driver"] = json!("local");
    assert!(
        prepare(&[info], &state, |_| Ok(json!({
            "Name":"db","Driver":"local","Mountpoint":folder,
            "Options":{"type":"nfs","device":":/remote"}
        })))
        .is_err()
    );
    Ok(())
}

#[test]
fn aborts_on_replaced_source_and_new_special_files() -> Result<()> {
    let root = tempfile::tempdir()?;
    let data = root.path().join("data");
    let state = root.path().join("state");
    fs::create_dir(&state)?;
    fs::create_dir(&data)?;
    let target = folder(&state)?;
    let plan = plan(&[container(&data)], &state)?;
    let socket = UnixListener::bind(data.join("socket"))?;
    assert!(plan.save(target.path()).is_err());
    drop(socket);
    fs::rename(&data, root.path().join("old"))?;
    fs::create_dir(&data)?;
    assert!(plan.save(target.path()).is_err());
    assert!(!target.path().join("data.json").exists());
    Ok(())
}
