//! A registry check never grants permission to replace a container.
use super::*;
use chrono::Local;

pub(super) const BATCH_SIZE: usize = 8;
#[derive(Default)]
pub(super) struct Updates {
    pub open: bool,
    results: HashMap<String, V>,
    queue: VecDeque<String>,
    batch: Vec<String>,
    total: usize,
    last: String,
    deploying: Option<String>,
    notice: Option<(String, bool)>,
}
fn digest(value: &V) -> &str {
    short(s(value).trim_start_matches("sha256:"))
}
fn status(entry: &V, t: Theme) -> (&'static str, Color32) {
    match s(&entry["status"]) {
        "available" => ("Mise à jour disponible", t.primary),
        "current" => ("À jour", t.green),
        "pinned" => ("Image figée", t.muted),
        "unsupported" => ("Contrôle indisponible", t.muted),
        "error" => (
            "Vérification impossible",
            if t.dark { rgb(0xffa0ab) } else { RED },
        ),
        _ => ("Non vérifiée", t.muted),
    }
}
impl Updates {
    fn scanning(&self) -> bool {
        !self.batch.is_empty() || !self.queue.is_empty()
    }
    fn count(&self) -> usize {
        self.results
            .values()
            .filter(|r| r["status"] == "available")
            .count()
    }
    fn record(&self, id: &str) -> &V {
        self.results.get(id).unwrap_or(&V::Null)
    }
    pub(super) fn reconcile(&mut self, inv: &V) {
        let known = arr(&inv["containers"])
            .iter()
            .map(|c| s(&c["id"]))
            .collect::<std::collections::HashSet<_>>();
        self.results.retain(|id, _| known.contains(id.as_str()));
        self.queue.retain(|id| known.contains(id.as_str()));
    }
    fn start(&mut self, ids: Vec<String>) {
        for id in &ids {
            self.results.remove(id);
        }
        self.total = ids.len();
        self.queue = ids.into();
        self.notice = None;
    }
    pub(super) fn next_batch(&mut self) -> Option<V> {
        if self.queue.is_empty() || !self.batch.is_empty() {
            return None;
        }
        self.batch = self
            .queue
            .drain(..BATCH_SIZE.min(self.queue.len()))
            .collect();
        Some(json!({"ids":self.batch}))
    }
    pub(super) fn finish_batch(&mut self, result: Result<V, &str>) {
        for id in self.batch.drain(..) {
            let item=result.as_ref().ok().and_then(|v|arr(&v["updates"]).iter().find(|r|r["id"]==id))
                .cloned().unwrap_or_else(||json!({"id":id,"status":"error","message":result.as_ref().err().copied().unwrap_or("Aucune réponse du registre.")}));
            self.results.insert(id, item);
        }
        if self.queue.is_empty() {
            self.last = Local::now().format("%H:%M").to_string();
        }
    }
    #[cfg(target_os = "android")]
    pub(super) fn merge_monitor(&mut self, entries: &[V], inv: &V) {
        if self.scanning() || self.deploying.is_some() {
            return;
        }
        for r in entries {
            self.results.insert(s(&r["id"]).to_owned(), r.clone());
        }
        self.reconcile(inv);
        self.last = Local::now().format("%H:%M").to_string();
    }
    pub(super) fn begin_deploy(&mut self, id: &str) {
        self.deploying = Some(id.to_owned());
        self.notice = None;
    }
    pub(super) fn end_deploy(&mut self, message: &str, failed: bool) {
        if let Some(id) = self.deploying.take() {
            self.results.remove(&id);
        }
        self.notice = Some((message.to_owned(), failed));
    }
}

impl Pilot {
    pub(super) fn scan_images(&mut self, only: Option<&str>) {
        if self.busy() || self.state.updates.scanning() {
            return;
        }
        let ids = arr(&self.state.inv["containers"])
            .iter()
            .map(|c| s(&c["id"]))
            .filter(|&id| !id.is_empty() && only.is_none_or(|sel| sel == id))
            .map(str::to_owned)
            .collect();
        self.state.updates.start(ids);
        self.advance_scan();
    }
    pub(super) fn advance_scan(&mut self) {
        if !self.busy()
            && let Some(p) = self.state.updates.next_batch()
        {
            self.call("checkUpdates", p);
        }
    }
    fn ask_update(&mut self, c: &V) {
        let id = s(&c["id"]);
        let r = self.state.updates.record(id);
        if r["status"] != "available" || self.busy() || self.state.updates.scanning() {
            return;
        }
        let action = if s(&c["project"]).is_empty() {
            "L’ancien conteneur restera arrêté en sauvegarde."
        } else {
            "Après succès, l’ancien conteneur Compose sera supprimé. Le YAML restera inchangé."
        };
        let startup = if c["state"] == "running" {
            "Une interruption est possible."
        } else {
            "Le nouveau conteneur restera arrêté, sans test de démarrage."
        };
        let name = s(&c["name"]);
        let description = format!(
            "{}\n{} vers {}\n\nDockPilot vérifiera de nouveau le tag, téléchargera l’image et recréera le conteneur. {startup} {}\n\nSauvegardez vos données. Les volumes sont réutilisés et une migration peut modifier leur contenu. Les fichiers hors volume ne sont pas repris.",
            s(&r["image"]),
            digest(&r["current"]),
            digest(&r["target"]),
            action
        );
        let payload = json!({"id":id,"confirm":id,"current":r["current"],"target":r["target"]});
        self.ask(
            &format!("Mettre à jour {name} ?"),
            &description,
            "Déployer",
            "updateContainer",
            payload,
            false,
        )
    }
    pub(super) fn updates_button(&mut self, ui: &mut Ui, t: Theme, r: Rect) {
        let u = &self.state.updates;
        let n = u.count();
        let text = if u.open {
            "Conteneurs".to_owned()
        } else if n > 0 {
            format!("Mises à jour · {n}")
        } else {
            "Mises à jour".into()
        };
        let resp = hit(ui, r, "open-updates");
        let p = ui.painter();
        p.rect_filled(r, 10, if resp.hovered() { t.hover } else { t.soft });
        icon(
            ui,
            if u.open { "ArrowLeft" } else { "ArrowUpCircle" },
            r.left_center() + vec2(17., 0.),
            17.,
            t.primary,
        );
        ellipsis(
            ui,
            r.left_center() + vec2(31., 0.),
            r.width() - 37.,
            &text,
            12.5,
            t.primary,
            true,
        );
        if resp.clicked() {
            let open = !u.open;
            self.state.updates.open = open;
            if open && self.state.updates.results.is_empty() {
                self.scan_images(None);
            }
        }
    }
    pub(super) fn updates_page(&mut self, ui: &mut Ui, t: Theme) {
        let u = &self.state.updates;
        let mut check = false;
        let mut list = arr(&self.state.inv["containers"]).to_vec();
        list.sort_by_key(|c| match s(&u.record(s(&c["id"]))["status"]) {
            "available" => 0,
            "error" => 1,
            "" => 2,
            "current" => 4,
            _ => 3,
        });
        let count = u.count();
        t.panel().inner_margin(16).show(ui,|ui|{
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y=9.;
            heading(ui,"Images Docker");
            ui.label("Comparez chaque image au tag configuré dans son registre. Aucun déploiement sans confirmation.");
            if self.demo(){ui.colored_label(t.primary,"Démo · registres et mises à jour simulés");}
            if let Some((msg,failed))=&u.notice {
                ui.colored_label(if *failed{RED}else{t.green},msg);
            }
            if u.scanning(){
                let complete=u.total.saturating_sub(u.queue.len()+u.batch.len());
                ui.add(ProgressBar::new(complete as f32/u.total.max(1) as f32).animate(true)
                    .text(format!("Vérification · {complete} / {}",u.total)));
            }else if u.deploying.is_some(){
                ui.horizontal(|ui|{
                    ui.spinner();ui.label("Déploiement en cours…");
                });
                ui.small("Gardez la session ouverte pendant la vérification du service.");
            }else{
                ui.horizontal_wrapped(|ui|{
                    if !list.is_empty() && ui.add_enabled(!self.busy(), Button::new(RichText::new("Tout vérifier").color(WHITE)).fill(BLUE)).clicked(){check=true;}
                    if !u.last.is_empty(){
                        ui.label(format!("{count} dispo. · {}/{} · {}",u.results.len(),list.len(),u.last));
                    }
                });
            }
        });
        if check {
            self.scan_images(None);
        }
        if list.is_empty() {
            ui.label("Aucun conteneur à vérifier.");
        }
        for c in list {
            ui.push_id(s(&c["id"]), |ui| {
                t.panel().inner_margin(14).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 6.;
                    let w = ui.available_width();
                    let header = ui.allocate_space(vec2(w, 42.)).1;
                    service_icon(ui, s(&c["name"]), at(header, 20., 21.));
                    ellipsis(
                        ui,
                        at(header, 50., 10.),
                        w - 50.,
                        s(&c["name"]),
                        14.5,
                        t.text,
                        true,
                    );
                    ellipsis(
                        ui,
                        at(header, 50., 31.),
                        w - 50.,
                        s(&c["image"]),
                        12.,
                        t.muted,
                        false,
                    );
                    self.image_actions(ui, t, &c);
                });
            });
        }
    }
    pub(super) fn image_actions(&mut self, ui: &mut Ui, t: Theme, c: &V) {
        let u = &self.state.updates;
        let id = s(&c["id"]);
        let r = u.record(id);
        let active = u.deploying.as_deref() == Some(id);
        let checking = u.batch.iter().any(|i| i == id);
        let (label, color) = if active {
            ("Déploiement en cours…", t.primary)
        } else if checking {
            ("Vérification en cours…", t.primary)
        } else if u.scanning() && r.is_null() {
            ("En attente", t.muted)
        } else {
            status(r, t)
        };
        ui.horizontal_wrapped(|ui| {
            if active || checking {
                ui.spinner();
            }
            ui.label(RichText::new(label).color(color).font(font(13., true)));
            if r["status"] == "available" && !active {
                ui.small(format!(
                    "{} › {}",
                    digest(&r["current"]),
                    digest(&r["target"])
                ));
            }
        });
        if !s(&r["message"]).is_empty() && r["status"] != "current" && r["status"] != "available" {
            ui.label(s(&r["message"]));
        }
        let available = r["status"] == "available";
        let unchecked = r.is_null();
        if !active && !checking {
            ui.add_enabled_ui(!self.busy() && !u.scanning(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    if available && primary(ui, "Mettre à jour") {
                        self.ask_update(c);
                    }
                    if btn(
                        ui,
                        if unchecked {
                            "Vérifier l’image"
                        } else {
                            "Revérifier"
                        },
                    ) {
                        self.scan_images(Some(id));
                    }
                });
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_are_bounded_and_partial_failures_are_visible() {
        let mut u = Updates::default();
        u.start((0..17).map(|i| i.to_string()).collect());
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
        a.call(q.op, q.payload);
        a.process();
        a.scan_images(Some(s(&c["id"])));
        a.process();
        assert_eq!(a.state.updates.record(s(&c["id"]))["status"], "current");
    }
}
