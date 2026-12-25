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
fn respects_reviewed_names_and_states_when_provided() {
    let running = container(true, true);
    let review = json!({"expectedName":"api","expectedState":"running"});
    assert!(matches_review(&review, &running));
    assert!(matches_review(&json!({}), &running));
    assert!(!matches_review(&review, &container(true, false)));
    assert!(!matches_review(
        &json!({"expectedName":"old-api"}),
        &running
    ));
    assert!(!matches_review(&json!({"expectedState":null}), &running));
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
        if self.called(&["stop", key])
            && !self.called(&["start", key])
            && self.fault != "old_failed"
            || key == id(2) && self.called(&["stop", key]) && self.fault != "stuck"
        {
            let mut c = self.before.clone();
            c["Id"] = json!(key);
            c["State"]["Running"] = json!(false);
            c["State"]["Status"] = json!("exited");
            c["HostConfig"]["RestartPolicy"]["Name"] = json!("no");
            return Ok(c);
        }
        if key == id(1) {
            let mut c = self.before.clone();
            if let Some(rename) = self
                .calls
                .borrow()
                .iter()
                .rev()
                .find(|args| args[0] == "rename" && args[1] == key)
            {
                c["Name"] = json!(format!("/{}", rename[2]));
                if self.fault == "old_failed" && rename[2] == "api" {
                    c["State"]["Running"] = json!(false);
                }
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
        if self.fault == "wrong_arch" {
            new["ImageManifestDescriptor"]["platform"] =
                json!({"architecture":"amd64","os":"linux"});
        }
        if matches!(self.fault, "unhealthy" | "stuck") {
            new["State"]["Health"]["Status"] = json!("unhealthy");
        }
        if self.fault == "restarting" {
            new["RestartCount"] = json!(1);
        }
        Ok(new)
    }
    fn create(&self, _name: &str, body: &Value, platform: &Platform) -> Result<String> {
        assert_eq!(platform.selector(), "linux/arm64/v8");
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
        if args[0] == "rename" && args[1] == id(2) && self.fault == "old_failed" {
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
        deploy::replace(
            self,
            &self.before,
            body,
            &target,
            &json!({"Id":hash(2)}),
            &platform("arm64", "v8"),
            || {
                ensure!(self.fault != "archive", "Sauvegarde impossible.");
                Ok(())
            },
        )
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
fn never_restart_old_writer_if_candidate_cannot_be_stopped() {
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
    for fault in ["changed", "race", "volumes", "wrong_arch"] {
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
fn failed_restoration_is_detected_even_after_successful_start_command() {
    let mock = Mock::new(true, true, "old_failed");
    let msg = mock.run().unwrap_err().to_string();
    assert!(mock.called(&["start", &id(1)]));
    assert!(msg.contains("indisponible") && msg.contains("incomplète"));
}

#[test]
fn possible_schema_change_freezes_both_containers_on_failure() {
    for fault in ["start", "unhealthy", "restarting"] {
        for compose in [true, false] {
            let mock = Mock::new(compose, true, fault);
            let error = mock.run().unwrap_err().context("Sauvegarde des données");
            assert!(error.is::<deploy::RecoveryRequired>());
            assert!(format!("{error:#}").contains("deux versions sont arrêtées"));
            assert!(mock.called(&["update", "--restart=no", &id(2)]));
            assert!(mock.called(&["stop", &id(2)]));
            assert!(!mock.called(&["rm", &id(2)]));
            assert!(!mock.called(&["rename", &id(1), "api"]));
            assert!(!mock.called(&["update", "--restart=on-failure:4", &id(1)]));
            assert!(!mock.called(&["start", &id(1)]));
            assert!(!mock.called(&["rm", &id(1)]));
        }
    }
}

#[test]
fn same_platform_and_tag_share_one_probe_per_batch_even_on_error() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let batch = registry::Batch::default();
    let calls = AtomicUsize::new(0);
    let primary = reference("alpine")?;
    let alias = reference("index.docker.io/alpine:latest")?;
    let fetch = || {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(Target {
            config: hash(2),
            manifest: hash(3),
        })
    };
    thread::scope(|s| {
        let jobs: Vec<_> = (0..8)
            .map(|n| {
                let (name, variant) = if n % 2 == 0 {
                    (&primary, "v8")
                } else {
                    (&alias, "")
                };
                let batch = &batch;
                s.spawn(move || batch.lookup(name, &platform("arm64", variant), fetch))
            })
            .collect();
        for job in jobs {
            assert_eq!(job.join().unwrap().unwrap().config, hash(2));
        }
    });
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let arm = platform("arm64", "v8");
    batch
        .lookup(&primary, &platform("amd64", ""), fetch)
        .unwrap();
    batch
        .lookup(&reference("alpine:dev")?, &arm, fetch)
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    let failed = || {
        calls.fetch_add(1, Ordering::SeqCst);
        bail!("Indisponible")
    };
    for _ in 0..2 {
        assert_eq!(
            batch
                .lookup(&reference("alpine:edge")?, &arm, failed)
                .unwrap_err(),
            "Indisponible"
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    registry::Batch::default()
        .lookup(&primary, &arm, fetch)
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 5);
    Ok(())
}

#[test]
fn buildx_fallback_resolves_only_the_matching_child_in_the_original_repo() -> Result<()> {
    use registry::Probe;
    let reference = reference("[2001:db8::1]:4000/team/app:1.0")?;
    let mut calls = Vec::new();
    let mut attestation = manifest("arm64", "", 7)["Descriptor"].clone();
    attestation["annotations"]["vnd.docker.reference.type"] = json!("attestation-manifest");
    let mut matched = manifest("arm64", "v8", 5)["Descriptor"].clone();
    matched["urls"] = json!(["https://example.invalid/untrusted"]);
    let target = registry::resolve(&reference, &platform("arm64", ""), |kind, name| {
        calls.push((kind, name.to_owned()));
        match calls.len() {
            1 => bail!("CLI sans prise en charge OCI"),
            2 => Ok(
                json!({"manifests":[attestation, matched, manifest("amd64","",2)["Descriptor"]]}),
            ),
            3 => Ok(json!({"config":{"digest":hash(5)}})),
            _ => panic!("Seul le manifeste de la plateforme active est nécessaire."),
        }
    })?;
    assert_eq!(
        calls,
        vec![
            (Probe::Manifest, reference.clone()),
            (Probe::Buildx, reference),
            (
                Probe::Buildx,
                format!("[2001:db8::1]:4000/team/app@{}", hash(25))
            ),
        ]
    );
    assert_eq!(
        target,
        Target {
            config: hash(5),
            manifest: hash(25)
        }
    );
    Ok(())
}

#[test]
fn index_never_follows_ambiguous_malformed_or_foreign_descriptors() {
    let descriptor = &manifest("arm64", "v8", 6)["Descriptor"];
    let arch = platform("arm64", "");
    for list in [
        json!([]),
        json!([manifest("amd64", "", 8)["Descriptor"]]),
        json!([descriptor, manifest("arm64", "", 5)["Descriptor"]]),
        json!([{"platform":descriptor["platform"],"digest":"example.com/other:1"}]),
        json!([{"platform":descriptor["platform"],"digest":hash(8),"artifactType":"other"}]),
    ] {
        let mut calls = 0;
        let error = registry::resolve("registry.test/team/web:1", &arch, |_, _| {
            calls += 1;
            Ok(json!({"manifests":list}))
        })
        .unwrap_err();
        assert_eq!(calls, 1);
        assert!(!error.to_string().contains("example.com"));
    }
    for bad_child in [
        json!({"manifests":[descriptor]}),
        manifest("arm64", "v8", 9),
        manifest("amd64", "", 6),
        json!({"config":{"digest":"bad"}}),
    ] {
        assert!(
            registry::resolve("registry.test/team/web:1", &arch, |_, name| {
                if name.contains('@') {
                    Ok(bad_child.clone())
                } else {
                    Ok(json!({"manifests":[descriptor]}))
                }
            })
            .is_err()
        );
    }
}

#[test]
fn respects_active_variant_and_explicit_descriptor_of_a_multi_platform_image() -> Result<()> {
    let local =
        json!({"Os":"linux","Architecture":"arm","RepoDigests":[format!("app@{}",hash(24))]});
    let info =
        json!({"Image":hash(1),"ImageManifestDescriptor":manifest("arm","v6",8)["Descriptor"]});
    let active = Platform::active(&info, &local)?;
    assert_eq!(active.selector(), "linux/arm/v6");
    let t = select(
        &json!([manifest("arm", "v6", 4), manifest("arm", "v7", 5)]),
        &active,
    )?;
    assert!(!t.matches(&info, &local));
    assert!(Platform::active(&info, &json!({"Os":"linux","Architecture":"amd64"})).is_err());
    assert!(
        Platform::active(
            &info,
            &json!({"Os":"linux","Architecture":"arm","Variant":"v7"})
        )
        .is_err()
    );
    assert!(Platform::new("arm64", "v8&foo=1").is_err());
    assert!(
        select(
            &json!({"Descriptor":{"platform":{"os":"windows"}},"config":{"digest":hash(1)}}),
            &active
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn cli_errors_are_discarded_on_both_probes_and_on_child_failure() {
    let source = "private.invalid/repo/service:1";
    let arch = platform("arm64", "");
    for fail_at_root in [true, false] {
        let mut probes = vec![];
        let error = registry::resolve(source, &arch, |probe, name| {
            probes.push(probe);
            if !fail_at_root && probe == registry::Probe::Buildx && name == source {
                return Ok(json!({"manifests":[manifest("arm64","",3)["Descriptor"]]}));
            }
            bail!("https://user:token@private.invalid/secret {name}")
        })
        .unwrap_err();
        let details = format!("{error:#}");
        assert!(
            !["user", "token", "private.invalid", "secret", source]
                .iter()
                .any(|entry| details.contains(entry))
        );
        assert_eq!(error.chain().count(), 1);
        assert_eq!(probes.len(), if fail_at_root { 2 } else { 3 });
    }
}

#[test]
fn expired_batch_has_no_budget_for_an_additional_registry_probe() {
    let error = registry::lookup(
        "registry.invalid/app:1",
        &platform("amd64", ""),
        Instant::now(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("trop longue"));
    assert!(
        remaining(Instant::now() + Duration::from_secs(60), 26).is_ok_and(|seconds| seconds == 26)
    );
    assert!(
        remaining(Instant::now() + Duration::from_secs(3), 26).is_ok_and(|seconds| seconds <= 3)
    );
}

#[test]
fn floating_immich_compose_images_require_coordinated_migration() -> Result<()> {
    let project = json!({"Config":{"Labels":{(PROJECT):"photos"}}});
    for name in ["immich-server", "immich-machine-learning"] {
        let image = format!("ghcr.io/immich-app/{name}");
        for suffix in [
            "",
            ":release",
            ":latest",
            ":release-cuda",
            ":latest-openvino",
        ] {
            let tag = reference(&format!("{image}{suffix}"))?;
            assert!(require_safe_tag(&project, &tag).is_err());
            assert!(require_safe_tag(&Value::Null, &tag).is_ok());
        }
        require_safe_tag(&project, &reference(&format!("{image}:v4.0.0"))?)?;
    }
    require_safe_tag(&project, &reference("nginx:latest")?)?;
    Ok(())
}

#[test]
fn backup_failure_never_starts_the_candidate_and_resumes_the_original() {
    let m = Mock::new(true, true, "archive");
    let error = m.run().unwrap_err().to_string();
    assert!(error.contains("Sauvegarde impossible."), "{error}");
    assert!(m.called(&["stop", &id(1)]));
    assert!(m.called(&["start", &id(1)]));
    assert!(!m.called(&["start", &id(2)]));
    assert!(m.called(&["rm", &id(2)]));
}
