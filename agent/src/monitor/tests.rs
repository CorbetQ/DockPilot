use super::service::{Manager, Paths};
use super::*;
use rusqlite::Connection;
use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::process::Command;

const ID: &str = "abcdef012345";
const EPOCH: i64 = 1_800_000_000;
const DAY: i64 = 86400;

fn raw(i: i64) -> Value {
    let host = json!({"boot":"test","time":(EPOCH+i*60)*1000,"uptime":60*i+1000,"ticks":200*i,"busy":80*i,
        "ram":100+i, "ramTotal":2048, "rx":600*i, "tx":0, "write":100000-i});
    let docker = probe::docker_stats(&json!({
        "cpu_stats":{"cpu_usage":{"total_usage":60*i},"system_cpu_usage":500+120*i,"online_cpus":4},
        "memory_stats":{"usage":150+i, "stats":{"total_inactive_file":10}},
        "networks":{"eth0":{"rx_bytes":120*i,"tx_bytes":0},"eth1":{"rx_bytes":60*i,"tx_bytes":0}},
        "blkio_stats":{"io_service_bytes_recursive":[{"op":"Read","value":240*i},{"op":"write","value":120*i}]}
    }));
    json!({"":host,(ID):docker})
}

#[test]
fn background_samples_allow_jitter_but_reject_missed_intervals() -> Result<()> {
    let first = raw(0);
    let mut next = raw(1);
    next[""]["uptime"] = json!(1031.5);
    assert_eq!(
        live_sample(next.clone(), &first, ALERT_INTERVAL_LIMIT)?["cpu"],
        40.
    );
    assert!(live_sample(next, &first, 30.)?["cpu"].is_null());
    assert!(live_sample(raw(1), &first, ALERT_INTERVAL_LIMIT)?["cpu"].is_null());
    Ok(())
}

#[test]
fn counters_resets_boot_and_gaps() {
    let first = raw(0);
    let next = raw(1);
    let data = measure(&next, &first, 180.);
    assert_eq!(data[""]["cpu"], 40.);
    assert_eq!(data[""]["rx"], 10.);
    assert_eq!(data[""]["tx"], 0.);
    assert!(data[""]["write"].is_null());
    assert_eq!(data[ID]["cpu"], 200.);
    assert_eq!(data[ID]["ram"], 141);
    assert_eq!(data[ID]["rx"], 3.);
    assert_eq!(data[ID]["read"], 4.);
    assert_eq!(data[ID]["write"], 2.);
    assert!(measure(&first, &Value::Null, 180.)[""]["cpu"].is_null());
    assert!(measure(&next, &first, 30.)[ID]["rx"].is_null());
    let mut reboot = next;
    reboot[""]["boot"] = json!("new");
    assert!(measure(&reboot, &first, 180.)[""]["rx"].is_null());
    assert!(measure(&reboot, &first, 180.)[ID]["cpu"].is_null());
}

#[test]
fn rejects_invalid_commands_before_touching_server() {
    for p in [
        json!({"hours":0}),
        json!({"hours":721}),
        json!({"hours":"24"}),
        json!({"hours":12,"id":"' or 1=1"}),
        json!({"hours":24,"id":2}),
    ] {
        assert!(handle("history", &p).is_err());
    }
    assert!(handle("collector", &json!({"action":"other"})).is_err());
}

#[test]
fn sqlite_retention_and_baseline_compatibility() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("history.sqlite");
    assert_eq!(history::read(&path, 24., "", EPOCH)?, json!([]));
    assert!(!path.exists());
    // Simulate the original database before the Linux binary took over.
    {
        let db = Connection::open(&path)?;
        db.execute_batch(
            "CREATE TABLE baseline (data TEXT,rollup INTEGER);
            CREATE TABLE samples (id TEXT,ts INTEGER,cpu REAL,ram REAL,ramTotal REAL,disk REAL,
              diskTotal REAL,rx REAL,tx REAL,read REAL,write REAL,temp REAL,uptime REAL,
              PRIMARY KEY(id,ts)) WITHOUT ROWID;",
        )?;
        db.execute("INSERT INTO baseline VALUES(?1,0)", [raw(0).to_string()])?;
    }
    for i in 1..60 {
        history::record(&path, &raw(i))?;
    }
    let host = history::read(&path, 1., "", EPOCH + 3600)?;
    assert_eq!(host.as_array().unwrap().len(), 59);
    assert_eq!(host[0]["cpu"], 40.);
    assert_eq!(history::read(&path, 1., ID, EPOCH + 3600)?[0]["rx"], 3.);
    assert_eq!(history::latest(&path)?, Some((EPOCH + 3540) * 1000));
    history::record(&path, &raw(8 * 1440))?;
    let rows = history::read(&path, 720., "", EPOCH + 8 * DAY)?;
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(rows[0]["ram"], 130.);
    assert!(rows[1]["cpu"].is_null());
    let db = Connection::open(&path)?;
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM samples", [], |row| row
            .get::<_, i64>(0))?,
        4
    );
    history::record(&path, &raw(31 * 1440))?;
    assert_eq!(
        db.query_row("SELECT MIN(ts) FROM samples", [], |row| row
            .get::<_, i64>(0))?,
        EPOCH + 8 * DAY
    );
    Ok(())
}

#[derive(Default)]
struct FakeManager {
    commands: RefCell<Vec<String>>,
    fail_start: bool,
}
impl Manager for FakeManager {
    fn available(&self) -> bool {
        true
    }
    fn ctl(&self, args: &[&str]) -> Result<bool> {
        self.commands.borrow_mut().push(args.join(" "));
        Ok(!(self.fail_start && args == ["start", "dockpilot-monitor.service"]))
    }
}

fn sandbox() -> Result<(tempfile::TempDir, Paths)> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let paths = Paths {
        code: root.join("code"),
        state: root.join("data"),
        units: root.join("units"),
        owner: root.metadata()?.uid(),
    };
    fs::create_dir(&paths.units)?;
    Ok((dir, paths))
}

#[test]
fn migrates_managed_files_rolls_back_failure_and_preserves_history() -> Result<()> {
    let (_temp, paths) = sandbox()?;
    for dir in [&paths.code, &paths.state] {
        fs::create_dir(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    history::record(&paths.db(), &raw(0))?;
    let original = "# Managed by DockPilot monitor\noriginal";
    let old = [
        paths.code.join("collector.py"),
        paths.code.join("probe.sh"),
        paths.units.join("dockpilot-monitor.service"),
        paths.units.join("dockpilot-monitor.timer"),
    ];
    for path in &old {
        fs::write(path, original)?
    }
    let fail = FakeManager {
        fail_start: true,
        ..Default::default()
    };
    assert!(service::apply(&paths, &fail, Some(vec![0, 1])).is_err());
    for path in &old {
        assert_eq!(fs::read_to_string(path)?, original)
    }
    let agent = paths.code.join("dockpilot-agent");
    assert!(!agent.exists());
    let manager = FakeManager::default();
    assert_eq!(service::status(&paths, &manager)["installed"], true);
    service::configure(&paths, &manager, true)?;
    assert_eq!(fs::read(&agent)?, fs::read(std::env::current_exe()?)?);
    assert!(!old[0].exists() && !old[1].exists());
    let unit = fs::read_to_string(&old[2])?;
    assert!(unit.contains("ExecStart=/usr/local/lib/dockpilot-monitor/dockpilot-agent collect"));
    assert_eq!(service::status(&paths, &manager)["active"], true);
    service::apply(&paths, &manager, Some(vec![2, 3]))?;
    service::configure(&paths, &manager, false)?;
    assert!(!agent.exists() && !old[2].exists() && !old[3].exists());
    assert_eq!(service::status(&paths, &manager)["installed"], false);
    assert_eq!(history::latest(&paths.db())?, Some(EPOCH * 1000));
    Ok(())
}

#[test]
fn unrecognized_files_and_symlinks_are_never_replaced() -> Result<()> {
    let (_temp, paths) = sandbox()?;
    let manager = FakeManager::default();
    let target = paths.units.join("dockpilot-monitor.service");
    fs::write(&target, "unrelated")?;
    assert!(service::apply(&paths, &manager, Some(vec![1])).is_err());
    assert_eq!(fs::read_to_string(&target)?, "unrelated");
    fs::remove_file(&target)?;
    symlink(paths.state.join("missing"), &target)?;
    assert!(service::apply(&paths, &manager, Some(vec![2])).is_err());
    assert!(target.is_symlink());
    assert!(manager.commands.borrow().is_empty());
    Ok(())
}

#[test]
fn service_and_timer_syntax() -> Result<()> {
    if !std::path::Path::new("/usr/bin/systemd-analyze").is_file() {
        return Ok(());
    }
    let (temp, paths) = sandbox()?;
    service::configure(&paths, &FakeManager::default(), true)?;
    let service = paths.units.join("dockpilot-monitor.service");
    let timer = paths.units.join("dockpilot-monitor.timer");
    // Let the validator check executable permissions against the sandbox copy.
    let unit = fs::read_to_string(&service)?.replace(
        "/usr/local/lib/dockpilot-monitor",
        paths.code.to_str().unwrap(),
    );
    fs::write(&service, unit)?;
    let result = Command::new("/usr/bin/systemd-analyze")
        .env("XDG_RUNTIME_DIR", temp.path())
        .args(["--user", "verify"])
        .arg(service)
        .arg(timer)
        .output()?;
    ensure!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

#[test]
fn live_session_local_linux() -> Result<()> {
    let first = handle("live", &json!({}))?;
    assert!(first["cpu"].is_null());
    assert!(first["ramTotal"].as_u64().unwrap() > 0);
    assert!(first["diskTotal"].as_u64().unwrap() > 0);
    std::thread::sleep(std::time::Duration::from_millis(100));
    let second = handle("live", &first)?;
    assert!(
        second["cpu"]
            .as_f64()
            .is_some_and(|cpu| (0.0..=100.0).contains(&cpu))
    );
    Ok(())
}

// The image must already exist and provide /bin/sleep. The container has no
// published ports, network, volumes or host access and is discarded on exit.
#[test]
#[ignore = "Requires DOCKPILOT_MONITOR_TEST_IMAGE and local Docker Engine"]
fn docker_integration() -> Result<()> {
    fn docker() -> Command {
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
        cmd.arg("--host=unix:///var/run/docker.sock");
        cmd
    }
    struct Container(String);
    impl Drop for Container {
        fn drop(&mut self) {
            let _ = docker().args(["rm", "-f", &self.0]).output();
        }
    }
    let image = std::env::var("DOCKPILOT_MONITOR_TEST_IMAGE")?;
    let out = docker()
        .args([
            "run",
            "-d",
            "--pull=never",
            "--network=none",
            "--read-only",
            "--cap-drop=ALL",
            "--entrypoint",
            "/bin/sleep",
            &image,
            "45",
        ])
        .output()?;
    ensure!(
        out.status.success(),
        "Démarrage du conteneur de test impossible."
    );
    let container = Container(String::from_utf8(out.stdout)?.trim().to_owned());
    let id = &container.0[..12];
    let first = handle("live", &json!({}))?;
    assert!(first["containers"][id]["ram"].as_u64().unwrap() > 0);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let second = handle("live", &first)?;
    assert!(second["containers"][id]["cpu"].is_number());
    let (_temp, paths) = sandbox()?;
    fs::create_dir(&paths.state)?;
    history::record(&paths.db(), &first["_baseline"])?;
    history::record(&paths.db(), &second["_baseline"])?;
    let history = history::read(&paths.db(), 1., id, now_ms() / 1000)?;
    assert!(history.as_array().unwrap().last().unwrap()["cpu"].is_number());
    Ok(())
}

#[test]
fn aggregate_keeps_peak_and_coverage_across_retention() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("history.sqlite");
    history::record(&path, &raw(0))?;
    let db = Connection::open(&path)?;
    // Minute 5 is completely missing. Minute 10 was received without CPU.
    for i in 0..60 {
        if i != 5 {
            db.execute(
                "INSERT OR REPLACE INTO samples(id,ts,cpu,ram,ramTotal) VALUES('',?1,?2,?3,100)",
                rusqlite::params![
                    EPOCH + 60 * i,
                    match i {
                        10 => None,
                        20 => Some(100),
                        _ => Some(10),
                    },
                    i
                ],
            )?;
        }
    }
    for hours in [1., 168., 720.] {
        let rows = history::read(&path, hours, "", EPOCH + 3600)?;
        assert!(
            rows.as_array()
                .unwrap()
                .iter()
                .any(|r| r["statistics"]["peak"]["cpu"] == 100.)
        );
    }
    let before = history::read(&path, 720., "", EPOCH + 3600)?;
    let first = &before[0];
    assert_eq!(first["expectedSamples"], 60);
    assert_eq!(first["statistics"]["valid"]["cpu"], 58);
    assert_eq!(first["statistics"]["count"], 59);
    assert_eq!(first["statistics"]["peak"]["ramPercent"], 59.);
    assert_eq!(first["cpu"], (57. * 10. + 100.) / 58.);
    history::record(&path, &raw(8 * 1440))?;
    assert_eq!(history::read(&path, 720., "", EPOCH + 8 * DAY)?[0], *first);
    db.execute("DROP TABLE sample_rollups", [])?;
    let legacy = history::read(&path, 720., "", EPOCH + 8 * DAY)?;
    assert!(legacy[0]["statistics"].is_null());
    assert_eq!(legacy[0]["cpu"], first["cpu"]);
    Ok(())
}

#[test]
fn docker_rates_follow_per_container_capture_time() {
    let mut next = raw(1);
    next[ID]["delayMs"] = json!(12000);
    let sample = measure(&next, &raw(0), 180.);
    assert_eq!(sample[ID]["rx"], 2.5);
    assert_eq!(sample[""]["rx"], 10.);
}
