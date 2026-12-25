use super::*;
#[test]
fn checks_are_bounded_and_partial_failures_are_visible() {
    let mut u = Updates::default();
    let list = (0..17)
        .map(|i| json!({"id":i.to_string()}))
        .collect::<Vec<_>>();
    u.start(list.iter());
    for len in [8, 8, 1] {
        assert_eq!(arr(&u.next_batch().unwrap()["ids"]).len(), len);
        assert!(u.next_batch().is_none());
        u.finish_batch(Err("hors ligne"));
    }
    assert!(!u.scanning());
    assert_eq!(u.results.len(), 17);
    assert_eq!(u.record("2")["message"], "hors ligne");
    u.reconcile(&json!({"containers":[{"id":"4"}]}));
    assert_eq!(u.results.len(), 1);
}
#[test]
fn deploy_requires_a_checked_image_and_an_explicit_confirmation() {
    let ctx = Context::default();
    let mut a = Pilot::new(&ctx);
    a.state.demo = Some(Default::default());
    a.call("inventory", json!({}));
    a.process();
    let c = a.state.inv["containers"][0].clone();
    a.ask_update(&c);
    assert!(a.state.confirm.is_none());
    a.scan_images(None);
    for _ in 0..4 {
        a.process();
        a.advance_scan();
    }
    assert!(a.state.updates.count() > 0);
    a.ask_update(&c);
    let q = a.state.confirm.take().unwrap();
    assert_eq!(q.op, "updateContainer");
    assert_eq!(q.payload["id"], c["id"]);
    assert_eq!(q.payload["confirm"], c["id"]);
    assert_eq!(q.payload["expectedName"], c["name"]);
    assert_eq!(q.payload["expectedState"], c["state"]);
    a.call(q.op, q.payload);
    a.process();
    a.scan_images(Some(s(&c["id"])));
    a.process();
    assert_eq!(a.state.updates.record(s(&c["id"]))["status"], "current");
}

fn demo() -> Pilot {
    let mut app = Pilot::new(&Context::default());
    app.state.demo = Some(Default::default());
    app.call("inventory", json!({}));
    app.process();
    app
}

fn review() -> (Pilot, Confirm) {
    let mut app = demo();
    app.scan_images(None);
    for _ in 0..4 {
        app.process();
        app.advance_scan();
    }
    let u = &mut app.state.updates;
    u.selection = arr(&app.state.inv["containers"])
        .iter()
        .filter_map(|c| Step::checked(c, u.record(s(&c["id"]))))
        .collect();
    assert_eq!(u.selection.len(), 2);
    app.ask_selection();
    let review = app.state.confirm.take().unwrap();
    assert_eq!(review.op, "updateSelection");
    assert!(review.description.contains("nginx-proxy") && review.description.contains("portainer"));
    assert!(!app.busy());
    (app, review)
}

#[test]
fn scans_group_replicas_and_stop_only_after_the_active_request() {
    let mut u = Updates::default();
    let list = (0..12)
        .map(|i| json!({"id":i.to_string(),"image":format!("image-{}",i%2)}))
        .collect::<Vec<_>>();
    u.results.insert("3".into(), json!({"status":"current"}));
    u.start(list.iter());
    assert_eq!(
        u.next_batch().unwrap()["ids"],
        json!(["0", "2", "4", "6", "8", "10"])
    );
    u.stop_scan();
    assert!(u.occupied() && u.batch.len() == 6);
    u.finish_batch(Err("hors ligne"));
    assert!(u.next_batch().is_none() && !u.occupied());
    assert_eq!(u.record("2")["status"], "error");
    assert_eq!(u.record("3")["status"], "current");
    assert!(u.record("1").is_null());
}

#[test]
fn searches_include_compose_services_and_project_retry_targets_only_failures() {
    let c = json!({"name":"p-1","image":"ghcr.io/a/b:1","project":"homeserver","service":"MeDia"});
    for q in ["p-1", "ghcr.io", "home", "media"] {
        assert!(Updates::matches(&c, q));
    }
    assert!(!Updates::matches(&c, "absent"));
    let mut app = demo();
    app.project_updates("cloud");
    app.process();
    assert!(app.state.updates.open);
    assert_eq!(app.state.updates.results.len(), 3);
    for c in arr(&app.state.inv["containers"]) {
        assert_eq!(
            app.state.updates.record(s(&c["id"])).is_null(),
            c["project"] != "cloud"
        );
    }
    let inside = app.state.updates.results.keys().next().unwrap().clone();
    for id in [&inside, "000000000001"] {
        app.state
            .updates
            .results
            .insert(id.to_owned(), json!({"status":"error"}));
    }
    app.scan_matching(|u, c| u.in_scope(c) && u.kind(c) == Filter::Failed);
    assert_eq!(app.state.updates.batch, [inside]);
}

#[test]
fn group_confirmation_freezes_targets_and_deploys_one_at_a_time() {
    let (mut app, q) = review();
    let first = s(&q.payload[0]["id"]).to_owned();
    let second = s(&q.payload[1]["id"]).to_owned();
    app.call(q.op, q.payload);
    assert_eq!(app.state.updates.deploying.as_deref(), Some(first.as_str()));
    app.advance_scan();
    assert_eq!(app.state.updates.deploying.as_deref(), Some(first.as_str()));
    app.process();
    assert_eq!(app.state.updates.report.len(), 1);
    app.advance_scan();
    assert_eq!(
        app.state.updates.deploying.as_deref(),
        Some(second.as_str())
    );
    app.process();
    assert!(!app.state.updates.occupied());
    assert_eq!(app.state.updates.report.len(), 2);
    assert!(app.state.updates.report.iter().all(|(_, failed)| !*failed));
}

#[test]
fn changed_reviews_and_stale_remaining_steps_never_dispatch() {
    let (mut app, mut q) = review();
    q.payload[0]["target"] = json!(format!("sha256:{}", "a".repeat(64)));
    app.call(q.op, q.payload);
    assert!(!app.busy() && app.state.updates.rollout.is_none());
    let (mut app, q) = review();
    let id = s(&q.payload[1]["id"]).to_owned();
    app.call(q.op, q.payload);
    app.process();
    app.state.updates.results.remove(&id);
    app.advance_scan();
    assert!(!app.busy() && app.state.updates.rollout.is_none());
    assert!(app.state.updates.notice.as_ref().unwrap().1);
}

#[test]
fn errors_and_user_cancellation_stop_future_deployments() {
    for cancel in [true, false] {
        let (mut app, q) = review();
        let skipped = s(&q.payload[1]["id"]).to_owned();
        app.call(q.op, q.payload);
        if cancel {
            app.state.updates.cancel_following();
        } else {
            let seq = app.state.pending["updateContainer"];
            app.received("updateContainer", seq, Err("interrompu".into()));
        }
        app.process();
        app.advance_scan();
        let u = &app.state.updates;
        assert!(!app.busy() && !u.occupied());
        assert_eq!(u.record(&skipped)["status"], "available");
        assert_eq!(u.report.len(), 1);
        assert_eq!(u.report[0].1, !cancel);
        assert_eq!(u.notice.as_ref().unwrap().1, !cancel);
    }
}

#[test]
fn updates_and_group_review_fit_on_small_and_large_screens() {
    let (mut app, q) = review();
    app.state.confirm = Some(q);
    let ctx = app.ctx.clone();
    for size in [vec2(320., 640.), vec2(390., 380.), vec2(1420., 940.)] {
        let viewport = Rect::from_min_size(Pos2::ZERO, size);
        let mut width = 0.;
        for _ in 0..4 {
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(viewport),
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        let target = ui.available_width() - 12.;
                        ui.set_width(target);
                        if size.x < 500. {
                            ui.spacing_mut().interact_size.y = 44.;
                        }
                        app.updates_page(ui, Theme::new(true));
                        width = ui.min_rect().width();
                    });
                    app.overlays(ctx);
                },
            );
        }
        assert!(width <= size.x - 15., "{size:?} {width}");
        let rect = ctx
            .memory(|m| m.area_rect(Id::new("confirmation")))
            .unwrap();
        assert!(viewport.contains_rect(rect), "{size:?} {rect:?}");
    }
}
