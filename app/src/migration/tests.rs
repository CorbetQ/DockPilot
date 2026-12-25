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
    let apply = m.apply().unwrap();
    assert!(!apply.to_string().contains("do-not-run"));
    assert!(m.apply().is_none());
    a.call("composeMigrate", apply.clone());
    a.process();
    assert!(!a.busy());
    let m = a.state.migration.as_mut().unwrap();
    assert!(m.phase == Phase::Done);
    assert!(m.preview["token"].is_null());
    m.next_stage();
    assert!(m.phase == Phase::Done);
    for c in &mut m.checks {
        c.checked = true;
    }
    m.next_stage();
    assert!(m.phase == Phase::Setup);
    let req = m.inspect().unwrap();
    assert_eq!(req["target"], "v4.0.1");
    assert!(m.confirm.is_empty() && !m.backup && !m.ready(false));
    a.call("composeMigrate", req);
    a.process();
    let m = a.state.migration.as_mut().unwrap();
    assert_eq!(m.preview["version"], "v4.0.0");
    assert_ne!(m.preview["token"], apply["token"]);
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
        m.notes = "Backup your data.\nCheck the database extension version.".into();
        let p = m.inspect().unwrap();
        self.call("composeMigrate", p);
        self.process();
        assert!(self.state.migration.as_ref().unwrap().phase == Phase::Review);
    }
}
