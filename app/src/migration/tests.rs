use super::*;

#[test]
fn tags_are_explicit_and_ordered() {
    assert_eq!(
        targets(true, "4.0.0", "v4.0.1").unwrap(),
        ["v4.0.0", "v4.0.1"]
    );
    assert_eq!(
        targets(false, "", "1.2.3-alpine").unwrap(),
        ["1.2.3-alpine"]
    );
    for bad in [
        "release",
        "v4",
        "4.1.1-beta",
        "2.0.0",
        "v5.0.0",
        "v4.0.0; echo",
        "-v4.0.0",
        "other:4.0.0",
        "",
    ] {
        assert!(targets(true, "", bad).is_err());
    }
    for bad in [
        "1.0.0,",
        "1.1.0,1.0.0",
        "3.0.0",
        "latest",
        "2.0.0",
        "1,2,3,4,5,6,7,8",
    ] {
        assert!(targets(false, bad, "2.0.0").is_err());
    }
}

#[test]
fn floating_immich_cannot_enter_blind_rollout() {
    for tag in [":release", ":release-cuda", ":latest", ""] {
        let c =
            json!({"project":"photos","image":format!("ghcr.io/immich-app/immich-server{tag}")});
        assert!(needs_migration(&c));
    }
    assert!(!needs_migration(
        &json!({"project":"cloud","image":"nginx:latest"})
    ));
    assert!(!immich_image("elsewhere.local/immich-app/immich-server:v3"));
}

fn session() -> Pilot {
    let mut a = Pilot::new(&Context::default());
    a.state.demo = Some(Default::default());
    a.call("inventory", json!({}));
    a.process();
    assert!(a.start_migration("media", "immich"));
    a
}

#[test]
fn demo_rechecks_each_stage_and_never_sends_pasted_text() {
    let mut a = session();
    let m = a.state.migration.as_mut().unwrap();
    m.target = "4.0.1".into();
    m.intermediate = "4.0.0".into();
    m.notes = "Backup first.\nrm -rf /do-not-run\nCheck health status after upgrade.".into();
    let req = m.inspect().unwrap();
    assert_eq!(req["target"], "v4.0.0");
    assert!(!req.to_string().contains("do-not-run"));
    a.call("composeMigrate", req);
    assert!(a.busy());
    a.process();
    let m = a.state.migration.as_mut().unwrap();
    assert!(m.phase == Phase::Review);
    assert_eq!(m.procedure.sources.len(), 1);
    assert_eq!(m.procedure.sources[0].tag, "v4.0.0");
    assert_eq!(
        m.preview["dataBackup"]["services"],
        json!(["jellyfin", "immich"])
    );
    assert_eq!(m.preview["dataBackup"]["count"], 4);
    assert!(!m.ready(false));
    m.phase = Phase::Confirm;
    assert!(m.apply().is_none());
    m.backup = true;
    m.confirm = "media".into();
    assert!(m.apply().is_none());
    for c in &mut m.checks {
        c.checked = !c.step.after;
    }
    m.confirm = "other".into();
    assert!(m.apply().is_none());
    m.confirm = "media".into();
    m.backup = false;
    assert!(m.apply().is_none());
    m.backup = true;
    let apply = m.apply().unwrap();
    assert!(!apply.to_string().contains("do-not-run"));
    assert!(!apply.to_string().contains("IMMICH_VERSION"));
    assert_eq!(apply["backupConfirmed"], true);
    assert!(m.apply().is_none());
    a.call("composeMigrate", apply.clone());
    a.process();
    assert!(!a.busy());
    let m = a.state.migration.as_mut().unwrap();
    assert!(m.phase == Phase::Done);
    assert!(m.preview["token"].is_null());
    assert_eq!(m.saved.len(), 1);
    assert!(m.saved[0].path.contains("/opt/dockpilot/state/media/"));
    assert!(m.saved[0].data);
    m.next_stage();
    assert!(m.phase == Phase::Done);
    for c in &mut m.checks {
        c.checked = true;
    }
    m.next_stage();
    assert!(m.phase == Phase::Setup);
    let req = m.inspect().unwrap();
    assert_eq!(req["target"], "v4.0.1");
    assert!(m.procedure.sources.is_empty());
    assert!(m.confirm.is_empty() && !m.backup && !m.ready(false));
    a.call("composeMigrate", req);
    a.process();
    let m = a.state.migration.as_mut().unwrap();
    assert_eq!(m.preview["version"], "v4.0.0");
    assert_eq!(m.procedure.sources.len(), 1);
    assert_eq!(m.procedure.sources[0].tag, "v4.0.1");
    assert_ne!(m.preview["token"], apply["token"]);
    assert_eq!(m.saved[0].target, "v4.0.0");
    m.phase = Phase::Confirm;
    for c in &mut m.checks {
        c.checked = true;
    }
    m.backup = true;
    m.confirm = "media".into();
    let req = m.apply().unwrap();
    a.call("composeMigrate", req);
    a.process();
    let m = a.state.migration.as_ref().unwrap();
    assert_eq!(m.saved.len(), 2);
    assert_eq!(m.saved[1].target, "v4.0.1");
    assert_ne!(m.saved[0].path, m.saved[1].path);
}

#[test]
fn malformed_review_and_partial_failure_do_not_advance() {
    let mut a = session();
    let m = a.state.migration.as_mut().unwrap();
    let _ = m.inspect().unwrap();
    m.received(Ok(json!({"target":"v4.0.1","token":"fake","images":[]})));
    assert!(m.phase == Phase::Setup);
    assert!(m.apply().is_none());
    m.phase = Phase::Applying;
    m.received(Err("Délai dépassé".into()));
    assert!(m.phase == Phase::Failed);
    assert!(m.completed.is_empty());
    assert!(m.apply().is_none());
    assert!(m.inspect().is_err());
    assert!(m.error.contains("Délai"));
}

impl Pilot {
    pub(crate) fn preview_migration_demo(&mut self) {
        let m = self.state.migration.as_mut().unwrap();
        m.target = "v4.0.0".into();

        let p = m.inspect().unwrap();
        self.call("composeMigrate", p);
        self.process();
        assert!(self.state.migration.as_ref().unwrap().phase == Phase::Review);
    }
}

#[test]
fn automatic_import_needs_no_paste_and_keeps_source_order_per_stage() {
    let mut a = session();
    let m = a.state.migration.as_mut().unwrap();
    assert!(m.notes.is_empty());
    let req = m.inspect().unwrap();
    a.call("composeMigrate", req);
    a.process();
    let m = a.state.migration.as_mut().unwrap();
    assert!(m.phase == Phase::Review);
    assert!(m.procedure.warning.is_empty());
    let lines: Vec<_> = m.procedure.lines(&m.notes).collect();
    assert_eq!(lines[0], ("v4.0.0", 1, "## Breaking changes"));
    assert_eq!((lines[3].0, lines[3].1), ("v4.0.1", 1));
    let mut refs: Vec<_> = m.checks.iter().flat_map(|c| c.step.lines.clone()).collect();
    refs.sort();
    assert_eq!(refs, [1, 2, 3, 4]);
    assert!(
        m.checks
            .iter()
            .any(|c| !c.step.after && c.step.lines.contains(&4))
    );
    assert!(m.checks.iter().all(|c| !c.checked));
}

#[test]
fn unknown_repository_falls_back_to_local_notes_but_missing_backup_blocks() {
    let mut a = session();
    let m = a.state.migration.as_mut().unwrap();
    m.notes = "Backup first.".into();
    let _ = m.inspect().unwrap();
    let mut response = json!({"target":"v4.0.1","token":"fake","immich":true,
        "images":[{"from":"old","to":"new","service":"immich"}],
        "procedures":{"warning":"Dépôt inconnu."}
    });
    m.received(Ok(response.clone()));
    assert!(m.phase == Phase::Setup);
    assert!(!m.ready(false));
    response["dataBackup"] = json!({"count":0,"services":[]});
    let _ = m.inspect().unwrap();
    m.received(Ok(response));
    assert!(m.phase == Phase::Review);
    assert!(m.procedure.sources.is_empty());
    assert_eq!(m.procedure.warning, "Dépôt inconnu.");
    assert!(m.checks.iter().any(|c| c.step.lines == [1]));
}

#[test]
fn imported_commands_add_only_review_steps_and_keep_manual_capacity() {
    let source = json!({"repo":"publisher/service","sources":[
        {"tag":"v1.0.0","url":"https://github.com/publisher/service/releases/tag/v1.0.0","text":"sudo rm -rf /do-not-run\n"},
        {"tag":"v1.1.0","url":"https://github.com/publisher/service/releases/tag/v1.1.0","text":"Check your health status and logs."}
    ]});
    let proc = Procedure::read(source);
    let manual = "x".repeat(63) + "\n";
    let manual = manual.repeat(512);
    assert_eq!(manual.len(), advisor::MAX_BYTES);
    advisor::validate(&manual).unwrap();
    assert_eq!(
        proc.lines(&manual).nth(2),
        Some(("Vos notes", 1, &manual[..63]))
    );
    let tasks = advisor::analyse(false, "v1.1.0", &proc, &manual);
    assert!(!format!("{tasks:?}").contains("do-not-run"));
    assert!(tasks.iter().any(|c| !c.after && c.lines == [1]));
    assert!(tasks.iter().any(|c| c.after && c.lines == [2]));
    assert!(tasks.iter().any(|c| c.lines.contains(&514)));
}

#[test]
fn invalid_source_links_and_oversized_imports_are_never_opened() {
    for url in [
        "file:///system/bin/sh",
        "javascript:alert(1)",
        "https://github.com@bad.example/a/b/releases/tag/1.2.3",
        "https://github.com/a/b/blob/../../../example",
        "https://github.com/other/b/releases/tag/1.2.3",
        "https://github.com/a/b/releases/tag/1.2.3?token=x",
    ] {
        let proc = Procedure::read(
            json!({"repo":"a/b","sources":[{"tag":"1.2.3","url":url,"text":"Backup"}]}),
        );
        assert!(proc.sources.is_empty() && !proc.warning.is_empty(), "{url}");
    }
    for text in ["x".repeat(25 * 1024), "x\n".repeat(512)] {
        let proc = Procedure::read(
            json!({"repo":"a/b","sources":[{"tag":"1.2.3","url":"https://github.com/a/b/releases/tag/1.2.3","text":text}]}),
        );
        assert!(proc.sources.is_empty() && !proc.warning.is_empty());
    }
    let guides = Procedure::read(json!({"repo":"nextcloud-releases/server","sources":[
        {"tag":"Guide Docker Nextcloud","url":"https://github.com/nextcloud/docker/blob/master/README.md#update-to-a-newer-version","text":"Review"},
        {"tag":"Guide Nextcloud 31","url":"https://github.com/nextcloud/documentation/blob/stable31/admin_manual/release_notes/upgrade_to_31.rst","text":"Review"}
    ]}));
    assert_eq!(guides.sources.len(), 2);
}

#[test]
fn incomplete_or_unrelated_sources_require_independent_review_for_each_target() {
    for (tag, warning, body) in [
        ("v4.0.1", "Extrait limité", "Upgrade path"),
        ("v4.0.2", "", "Upgrade path"),
        ("v4.0.1", "", "☃"),
    ] {
        let mut a = session();
        let m = a.state.migration.as_mut().unwrap();
        m.inspect().unwrap();
        let preview = json!({"target":"v4.0.1","token":"fake","immich":true,
            "images":[{"from":"old","to":"new","service":"immich"}],
            "dataBackup":{"count":0,"services":[]},
            "procedures":{"warning":warning,"repo":"immich-app/immich","fetchedAt":1_800_000_000,"requestedTag":"v4.0.1","sources":[
                {"tag":tag,"url":format!("https://github.com/immich-app/immich/releases/tag/{tag}"),"text":body}
            ]}
        });
        m.received(Ok(preview));
        assert!(m.phase == Phase::Review);
        assert!(m.procedure.reading_date().unwrap().ends_with("UTC"));
        assert_eq!(m.checks[0].step.evidence, advisor::Evidence::Recheck);
        for c in m.checks.iter_mut().skip(1) {
            c.checked = true
        }
        m.confirm = m.project.clone();
        m.backup = true;
        m.phase = Phase::Confirm;
        assert!(m.apply().is_none());
        m.checks[0].checked = true;
        assert!(m.apply().is_some());
    }
}

#[test]
fn exact_stage_can_include_immich_base_and_supported_docker_suffixes() {
    for (repo, target, tag) in [
        ("nextcloud-releases/server", "32.0.10-apache", "v32.0.10"),
        ("dani-garcia/vaultwarden", "1.38.0-alpine", "1.38.0"),
        ("immich-app/immich", "v4.0.1", "v4.0.1"),
    ] {
        let mut notes = vec![
            json!({"tag":tag,"url":format!("https://github.com/{repo}/releases/tag/{tag}"),"text":"Upgrade notes"}),
        ];
        if repo == "immich-app/immich" {
            notes.push(json!({"tag":"v4.0.0","url":"https://github.com/immich-app/immich/releases/tag/v4.0.0","text":"Upgrade now"}));
        }
        let doc = Procedure::read(
            json!({"repo":repo,"sources":notes,"requestedTag":tag,"fetchedAt":1_800_000_000}),
        );
        assert_eq!(doc.correspondence(target), Ok(()));
        assert!(doc.correspondence("v4.0.0").is_err());
    }
}
