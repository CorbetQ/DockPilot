//! No registry, server or running Docker daemon required.
use super::*;
use std::cell::RefCell;

fn hash(n: u8) -> String {
    format!("sha256:{n:064x}")
}
fn id(n: u8) -> String {
    format!("{n:064x}")
}
fn platform(arch: &str, variant: &str) -> Platform {
    Platform::local(&json!({"Os":"linux","Architecture":arch,"Variant":variant})).unwrap()
}
fn manifest(arch: &str, variant: &str, image: u8) -> Value {
    json!({"Descriptor":{"digest":hash(image+20),"platform":{"os":"linux","architecture":arch,"variant":variant}},
        "OCIManifest":{"config":{"digest":hash(image)}}})
}

#[test]
fn canonical_tags_and_registry_validation() -> Result<()> {
    let image = json!({"RepoDigests":[format!("alpine@{}",hash(1)),format!("localhost:5000/app@{}",hash(1))]});
    assert!(from_repository(
        &image,
        &reference("docker.io/library/alpine:current")?
    ));
    assert!(from_repository(
        &image,
        &reference("localhost:5000/app:latest")?
    ));
    assert!(!from_repository(
        &image,
        &reference("alpine-local:current")?
    ));
    assert!(!from_repository(
        &image,
        &reference("localhost:5001/app:latest")?
    ));
    for (input, canonical) in [
        ("alpine", "docker.io/library/alpine:latest"),
        (
            "index.docker.io/alpine:3.21",
            "docker.io/library/alpine:3.21",
        ),
        ("org/app:RC_1", "docker.io/org/app:RC_1"),
        ("localhost:5000/app", "localhost:5000/app:latest"),
        (
            "[2001:db8::1]:4000/path/item:1",
            "[2001:db8::1]:4000/path/item:1",
        ),
        (
            "ghcr.io/owner/img__name:edge",
            "ghcr.io/owner/img__name:edge",
        ),
    ] {
        assert_eq!(reference(input)?, canonical);
    }
    for bad in [
        "",
        "-q",
        "test;uname",
        "registry/../x",
        "https://example.net/app",
        "repo:",
        "localhost:70000/x",
        "a\nb",
        "bad@bad",
        "u:p@registry/image",
        &hash(9),
        &id(2),
        &format!("a@{}", hash(2)),
    ] {
        assert!(reference(bad).is_err(), "{bad}");
    }
    Ok(())
}

#[test]
fn multiple_architectures_ignore_attestations_and_compare_config_not_index() -> Result<()> {
    let list = json!([
        manifest("unknown", "", 7),
        manifest("arm", "v6", 2),
        manifest("arm", "v7", 3),
        manifest("arm64", "v8", 4),
        manifest("amd64", "", 5)
    ]);
    let t = select(&list, &platform("arm64", ""))?;
    assert_eq!(t.config, hash(4));
    assert_eq!(select(&list, &platform("arm", "v6"))?.config, hash(2));
    assert_eq!(select(&list, &platform("arm", ""))?.config, hash(3));
    assert_eq!(select(&list, &platform("amd64", "v1"))?.config, hash(5));
    assert!(select(&list, &platform("s390x", "")).is_err());
    assert!(t.matches(&json!({"Image":hash(4)}), &Value::Null));
    assert!(!t.matches(
        &json!({"Image":hash(7)}),
        &json!({"RepoDigests":[format!("app@{}",hash(40))]})
    ));
    assert!(t.matches(
        &json!({"Image":hash(7),"ImageManifestDescriptor":{"digest":hash(24)}}),
        &Value::Null
    ));
    assert!(t.matches(
        &json!({"Image":hash(7)}),
        &json!({"RepoDigests":[format!("app@{}",hash(24))]})
    ));
    assert!(
        select(
            &json!([manifest("arm64", "v8", 1), manifest("arm64", "", 2)]),
            &platform("arm64", "")
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn docker_schema_v2_and_malformed_replies() -> Result<()> {
    let p = platform("amd64", "");
    let single =
        json!({"Descriptor":{"digest":hash(5)},"SchemaV2Manifest":{"config":{"digest":hash(7)}}});
    assert_eq!(select(&single, &p)?.config, hash(7));
    assert_eq!(
        select(&json!({"config":{"digest":hash(6)}}), &p)?.config,
        hash(6)
    );
    for raw in [
        json!({"config":{"digest":"sha256:token"}}),
        json!([]),
        json!({"error":"secret"}),
        json!([single]),
    ] {
        let msg = select(&raw, &p).unwrap_err().to_string();
        assert!(!msg.contains("secret") && !msg.contains("token"));
    }
    Ok(())
}

#[test]
fn invalid_requests_are_rejected_before_io() {
    for p in [
        json!({}),
        json!({"ids":[]}),
        json!({"ids":[id(1),id(1)]}),
        json!({"ids":["--bad"]}),
        json!({"ids":(0..65).map(id).collect::<Vec<_>>()}),
    ] {
        assert!(handle("checkUpdates", &p).is_err());
    }
    for p in [
        json!({"id":id(1),"current":hash(2),"target":hash(3)}),
        json!({"id":id(1),"confirm":id(2),"current":hash(2),"target":hash(3)}),
        json!({"id":id(1),"confirm":id(1),"current":hash(2),"target":hash(2)}),
        json!({"id":id(1),"confirm":id(1),"current":"invalid","target":hash(2)}),
        json!({"id":id(1),"confirm":id(1),"current":hash(1),"target":"x;y"}),
    ] {
        assert!(handle("updateContainer", &p).is_err());
    }
    assert!(remaining(Instant::now(), 10).is_err());
}

fn container(compose: bool, running: bool) -> Value {
    let labels = if compose {
        json!({PROJECT:"cloud",SERVICE:"web",COMPOSE_IMAGE:hash(1),"com.docker.compose.config-hash":"abc"})
    } else {
        json!({})
    };
    json!({"Id":id(1),"Name":"/api","Image":hash(1),
        "State":{"Running":running,"Status":if running {"running"}else{"exited"}},
        "Config":{"Image":"org/web:edge","Labels":labels, "Env":["DB=a\nb"],"Cmd":["custom","--debug"],
            "Entrypoint":["legacy"],"Hostname":"000000000000","User":"1001"},
        "HostConfig":{"AutoRemove":false,"RestartPolicy":{"Name":"on-failure","MaximumRetryCount":4},
            "PortBindings":{"81/tcp":[{"HostIp":"127.0.0.1","HostPort":"9898"}]},
            "Binds":["source:/persist:ro","/anonymous:ro"],"Memory":11223344,
            "Mounts":[{"Type":"volume","Target":"/sub","Source":"","VolumeOptions":{"NoCopy":true}}]},
        "Mounts":[{"Type":"volume","Name":"source","Destination":"/persist","RW":false},
            {"Type":"volume","Name":"a1","Destination":"/anonymous","RW":false},
            {"Type":"volume","Name":"a2","Destination":"/data","RW":true},
            {"Type":"volume","Name":"a3","Destination":"/sub","RW":true}],
        "NetworkSettings":{"Networks":{"private":{"Aliases":["api","web"],"IPAMConfig":{"IPv4Address":"10.0.0.8"}}}}})
}
fn old_image() -> Value {
    json!({"Config":{"Cmd":["default"],"Entrypoint":["legacy"],"User":"123"}})
}

#[test]
fn preserves_custom_config_mount_modes_and_networks() -> Result<()> {
    let original = container(true, true);
    let new = deploy::replacement(&original, &old_image())?;
    for field in ["Labels", "Image", "Cmd", "Env", "User"] {
        assert_eq!(new[field], original["Config"][field]);
    }
    assert!(new.get("Entrypoint").is_none());
    assert_eq!(new["Hostname"], "");
    for key in ["RestartPolicy", "PortBindings", "Memory"] {
        assert_eq!(new["HostConfig"][key], original["HostConfig"][key]);
    }
    assert_eq!(
        new["HostConfig"]["Binds"],
        json!(["source:/persist:ro", "a1:/anonymous:ro", "a2:/data:rw"])
    );
    assert_eq!(new["HostConfig"]["Mounts"][0]["Source"], "a3");
    assert_eq!(
        new["HostConfig"]["Mounts"][0]["VolumeOptions"]["NoCopy"],
        true
    );
    assert_eq!(
        new["NetworkingConfig"]["EndpointsConfig"]["private"],
        original["NetworkSettings"]["Networks"]["private"]
    );
    Ok(())
}

#[test]
fn refuses_unsafe_lifecycle_modes() {
    for (field, val) in [
        ("AutoRemove", json!(true)),
        ("NetworkMode", json!("container:service")),
        ("VolumesFrom", json!(["other"])),
    ] {
        let mut c = container(false, true);
        c["HostConfig"][field] = val;
        assert!(deploy::eligible(&c).is_err());
    }
    for key in [
        "com.docker.swarm.service.id",
        "com.docker.compose.oneoff",
        "io.kubernetes.pod.name",
    ] {
        let mut c = container(true, true);
        c["Config"]["Labels"][key] = json!("True");
        assert!(deploy::eligible(&c).is_err());
    }
}

struct Mock {
    before: Value,
    created: RefCell<Value>,
    calls: RefCell<Vec<Vec<String>>>,
    fault: &'static str,
}

impl deploy::Runtime for Mock {
    fn inspect(&self, key: &str) -> Result<Value> {
        if key == id(1) {
            let mut c = self.before.clone();
            if self
                .calls
                .borrow()
                .iter()
                .any(|args| args[0] == "rename" && args[1] == key)
            {
                c["Name"] = json!("/api-backup");
            }
            if self.fault == "changed" {
                c["HostConfig"]["Memory"] = json!(0);
            }
            if self.fault == "shuffled" {
                c["Mounts"].as_array_mut().unwrap().reverse();
            }
            return Ok(c);
        }
        let mut new = self.before.clone();
        new["Id"] = json!(key);
        new["Image"] = json!(hash(if self.fault == "race" { 3 } else { 2 }));
        if self.fault == "volumes" {
            new["Mounts"][0]["Name"] = json!("fresh");
        }
        if self.fault == "nested" {
            new["Mounts"]
                .as_array_mut()
                .unwrap()
                .push(json!({"Type":"volume","Destination":"/data/db"}));
        }
        if self.fault == "ports" {
            new["Config"]["ExposedPorts"] = json!({"22/tcp":{}});
        }
        if matches!(self.fault, "unhealthy" | "stuck") {
            new["State"]["Health"]["Status"] = json!("unhealthy");
        }
        if self.fault == "restarting" {
            new["RestartCount"] = json!(1);
        }
        Ok(new)
    }
    fn create(&self, _name: &str, body: &Value) -> Result<String> {
        self.created.replace(body.clone());
        Ok(id(2))
    }
    fn run(&self, args: &[&str]) -> Result<()> {
        self.calls
            .borrow_mut()
            .push(args.iter().map(|s| s.to_string()).collect());
        if args[0] == "start" && args[1] == id(2) && self.fault == "start" {
            bail!("startup");
        }
        if args[0] == "rm" && self.fault == "stuck" {
            bail!("busy");
        }
        Ok(())
    }
    fn wait(&self) {}
}
impl Mock {
    fn new(compose: bool, running: bool, fault: &'static str) -> Self {
        Self {
            before: container(compose, running),
            fault,
            calls: RefCell::default(),
            created: RefCell::default(),
        }
    }
    fn run(&self) -> Result<Value> {
        let body = deploy::replacement(&self.before, &old_image())?;
        let target = Target {
            config: hash(2),
            manifest: hash(42),
        };
        deploy::replace(self, &self.before, body, &target, &json!({"Id":hash(2)}))
    }
    fn called(&self, args: &[&str]) -> bool {
        self.calls.borrow().iter().any(|v| v.as_slice() == args)
    }
}

#[test]
fn blocks_dependent_networks_privilege_changes_and_unexpected_mounts() -> Result<()> {
    let c = container(true, true);
    for mode in [format!("container:{}", id(1)), "container:api".into()] {
        assert!(
            deploy::check_network_users(&c, &json!([{"HostConfig":{"NetworkMode":mode}}])).is_err()
        );
    }
    let body = deploy::replacement(&c, &json!({"Config":{"User":"1001"}}))?;
    assert_eq!(body["User"], "1001");
    let mut ports = Mock::new(false, true, "ports");
    ports.before["HostConfig"]["PublishAllPorts"] = json!(true);
    assert!(ports.run().is_err());
    assert!(Mock::new(true, true, "nested").run().is_err());
    Mock::new(true, true, "shuffled").run()?;
    Ok(())
}

#[test]
fn never_restart_old_writer_if_candidate_cannot_be_removed() {
    let mock = Mock::new(true, true, "stuck");
    assert!(mock.run().unwrap_err().to_string().contains("incomplète"));
    assert!(!mock.called(&["start", &id(1)]));
    assert!(!mock.called(&["update", "--restart=on-failure:4", &id(1)]));
}

#[test]
fn compose_replaces_one_member_only_after_verification() -> Result<()> {
    let mock = Mock::new(true, true, "");
    mock.run()?;
    assert_eq!(mock.created.borrow()["Labels"][COMPOSE_IMAGE], hash(2));
    assert!(mock.called(&["start", &id(2)]));
    assert_eq!(
        mock.calls.borrow().last().unwrap().as_slice(),
        ["rm", &id(1)]
    );
    assert!(
        !mock
            .calls
            .borrow()
            .iter()
            .flatten()
            .any(|v| v == "-v" || v.contains("DB="))
    );
    Ok(())
}

#[test]
fn stopped_standalone_stays_stopped_with_its_backup() -> Result<()> {
    let mock = Mock::new(false, false, "");
    mock.run()?;
    assert!(
        !mock
            .calls
            .borrow()
            .iter()
            .any(|v| matches!(v[0].as_str(), "stop" | "start" | "rm"))
    );
    assert!(mock.called(&["rename", &id(2), "api"]));
    assert!(mock.called(&["update", "--restart=no", &id(1)]));
    Ok(())
}

#[test]
fn refuses_stale_containers_new_tag_or_changed_volume_before_stopping() {
    for fault in ["changed", "race", "volumes"] {
        let mock = Mock::new(true, true, fault);
        assert!(mock.run().is_err());
        assert!(!mock.called(&["stop", &id(1)]));
        assert!(
            mock.calls
                .borrow()
                .iter()
                .all(|args| args[0] == "rm" && args[1] == id(2))
        );
    }
}

#[test]
fn startup_failure_restores_old_name_policy_and_state_without_deleting_volumes() {
    for fault in ["start", "unhealthy", "restarting"] {
        let mock = Mock::new(true, true, fault);
        assert!(mock.run().unwrap_err().to_string().contains("restauré"));
        assert!(mock.called(&["rm", &id(2)]));
        assert!(mock.called(&["rename", &id(1), "api"]));
        assert!(mock.called(&["update", "--restart=on-failure:4", &id(1)]));
        assert!(mock.called(&["start", &id(1)]));
        assert!(!mock.called(&["rm", &id(1)]));
    }
}
