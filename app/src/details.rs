use super::dashboard::{bytes, cpu, rate, running, status};
use super::*;
use std::fmt::Write as _;
const TABS: [&str; 5] = [
    "Aperçu",
    "Journaux",
    "Terminal",
    "Fichiers",
    "Configuration",
];
#[derive(Default)]
pub(super) struct Drawer {
    pub id: String,
    pub tab: usize,
    pub follow: bool,
    pub term: terminal::Terminal,
    pub ended: bool,
    pub removing: bool,
    https: bool,
    logs: String,
    search: String,
    path: String,
    entries: V,
    file: String,
    preview: String,
    original: V,
    fields: [String; 7],
    reveal: bool,
}
const FIELDS: [(&str, &str); 7] = [
    ("image", "Image Docker"),
    ("ports", "Ports publiés"),
    ("volumes", "Montages"),
    ("environment", "Variables d’environnement"),
    ("cpus", "CPU (cœurs)"),
    ("memory", "Mémoire (Mo)"),
    ("restart", "Redémarrage"),
];
fn scalar(v: &V) -> String {
    if let Some(str) = v.as_str() {
        str.into()
    } else if v.is_array() {
        arr(v).iter().map(s).collect::<Vec<_>>().join("\n")
    } else {
        v.to_string()
    }
}
impl Drawer {
    pub(super) fn result(&mut self, op: Op, v: V) {
        match op {
            "logs" => self.logs = s(&v).to_owned(),
            "files" => self.entries = v,
            "preview" => self.preview = s(&v).to_owned(),
            "config" => {
                self.fields = std::array::from_fn(|i| scalar(&v[FIELDS[i].0]));
                self.original = v;
            }
            _ => (),
        }
    }
    fn config(&self) -> anyhow::Result<(V, String)> {
        let mut cfg = json!({});
        let mut summary = String::new();
        for ((k, label), value) in FIELDS.iter().zip(&self.fields) {
            let key = *k;
            cfg[key] = match key {
                "environment" | "ports" | "volumes" => {
                    json!(value.lines().filter(|s| !s.is_empty()).collect::<Vec<_>>())
                }
                "cpus" | "memory" => {
                    let x = value.replace(',', ".").parse::<f64>().unwrap_or(-1.);
                    anyhow::ensure!(x.is_finite() && x >= 0., "Limite de ressources incorrecte.");
                    json!(x)
                }
                _ => json!(value.trim()),
            };
            if cfg[key] != self.original[key] {
                if key == "environment" {
                    let _ = writeln!(summary, "Variables modifiées, valeurs masquées.");
                } else {
                    let _ = writeln!(
                        summary,
                        "{label}   {} vers {}",
                        scalar(&self.original[key]),
                        scalar(&cfg[key])
                    );
                }
            }
        }
        anyhow::ensure!(!summary.is_empty(), "Aucune modification.");
        Ok((cfg, summary))
    }
}
fn console(ui: &mut Ui, content: &str, follow: bool) {
    let h = ui.available_height().max(150.);
    Frame::new()
        .fill(rgb(0x10182c))
        .corner_radius(11)
        .inner_margin(13)
        .show(ui, |ui| {
            ui.set_min_height(h - 36.);
            ui.set_width(ui.available_width());
            ScrollArea::both()
                .stick_to_bottom(follow)
                .max_height(h - 36.)
                .show(ui, |ui| {
                    ui.add(
                        Label::new(RichText::new(content).monospace().color(rgb(0xdbebff)))
                            .selectable(true)
                            .extend(),
                    );
                });
        });
}
fn safe_name(path: &str) -> String {
    let name = path
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .trim_end_matches(['.', ' ']);
    let clean: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ".-_".contains(ch) {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() {
        return "fichier".into();
    }
    // Windows reserves device names even with an extension, e.g. NUL.txt.
    let stem = clean
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let device = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(
            device,
            Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
        )
    {
        return format!("_{}", clean[..clean.len().min(254)].trim_end_matches('.'));
    }
    clean
}
fn tab_enabled(tab: usize, c: &V) -> bool {
    !matches!(tab, 2 | 3) || running(c)
}
impl Pilot {
    pub(super) fn open_service(&mut self, c: &V, tab: usize) {
        let mut d = Drawer {
            id: s(&c["id"]).to_owned(),
            path: "/".into(),
            follow: true,
            https: arr(&c["ports"])
                .iter()
                .any(|p| matches!(p["host"].as_u64(), Some(443 | 8443 | 9443))),
            ..Default::default()
        };
        if tab_enabled(tab, c) {
            self.switch_tab(&mut d, c, tab);
        } else {
            self.notify("Démarrez le conteneur pour accéder à cet outil.", false);
        }
        self.state.drawer = Some(d);
    }
    pub(super) fn close_service(&mut self) {
        if self.state.drawer.take().is_some_and(|d| d.tab == 2) && !self.demo() {
            self.state.terminal_generation += 1;
            self.call("terminalClose", json!({}));
        }
        for op in [
            "files",
            "preview",
            "logs",
            "config",
            "terminalOpen",
            "recreate",
        ] {
            self.state.errors.remove(op);
            if !mutating(op) {
                self.state.pending.remove(op);
            }
        }
    }
    fn switch_tab(&mut self, d: &mut Drawer, c: &V, i: usize) {
        if d.tab == 2 && !self.demo() {
            self.state.terminal_generation += 1;
            self.call("terminalClose", json!({}));
        }
        d.tab = i;
        match i {
            1 => self.call("logs", json!({"id":d.id,"tail":500})),
            2 if !self.demo() && running(c) => {
                self.state.terminal_generation += 1;
                d.term = Default::default();
                d.ended = false;
                self.call("terminalOpen", json!({"id":d.id,"cols":80,"rows":24}));
            }
            3 if running(c) => {
                d.file.clear();
                d.path = "/".into();
                self.call("files", json!({"id":d.id,"path":d.path}))
            }
            4 if s(&c["project"]).is_empty() && d.original.is_null() => {
                self.call("config", json!({"id":d.id}))
            }
            _ => (),
        }
    }
    pub(super) fn act(&mut self, c: &V, action: &str) {
        let p = json!({"id":c["id"],"action":action});
        if action == "start" {
            self.call("action", p);
            return;
        }
        let remove = action == "remove";
        let verb = match action {
            "restart" => "Redémarrer",
            "remove" => "Supprimer",
            _ => "Arrêter",
        };
        let reason = if remove {
            "Le conteneur et ses fichiers hors volumes seront supprimés. Les volumes et la configuration Compose seront conservés."
        } else {
            "Les connexions à ce service seront interrompues."
        };
        self.ask(
            &format!("{verb} {} ?", s(&c["name"])),
            reason,
            verb,
            "action",
            p,
            remove,
        );
    }
    fn file_download(&mut self, d: &Drawer, path: &str) {
        if self.demo() {
            self.notify("Transfert disponible après connexion SSH.", true);
            return;
        }
        if let Some(dst) = rfd::FileDialog::new()
            .set_file_name(safe_name(path))
            .save_file()
        {
            self.call(
                "download",
                json!({"id":d.id,"path":path,"destination":dst.display().to_string()}),
            )
        }
    }
    fn files_ui(&mut self, ui: &mut Ui, t: Theme, d: &mut Drawer, c: &V) {
        let mut visit = None;
        ui.horizontal_wrapped(|ui| {
            ui.label("Montages");
            for p in arr(&c["mounts"]) {
                if btn(ui, s(p)) {
                    visit = Some(s(p).to_string())
                }
            }
        });
        ui.horizontal(|ui| {
            if btn(ui, "Retour") {
                if !d.file.is_empty() {
                    d.file.clear()
                } else {
                    let dir = d.path.rsplit_once('/').map(|x| x.0).unwrap_or("");
                    visit = Some(if dir.is_empty() {
                        "/".into()
                    } else {
                        dir.into()
                    })
                }
            }
            ui.monospace(if d.file.is_empty() { &d.path } else { &d.file });
        });
        if let Some(p) = visit {
            d.path = p;
            d.file.clear();
            d.entries = V::Null;
            self.call("files", json!({"id":d.id,"path":d.path}));
        }
        if self.state.pending.contains_key("download") {
            ui.label("Téléchargement en cours…");
        }
        if !d.file.is_empty() {
            if btn(ui, "Télécharger le fichier") {
                self.file_download(d, &d.file)
            }
            self.feedback(ui, "preview");
            console(ui, &d.preview, false);
            return;
        }
        ui.colored_label(t.muted, "Lecture seule");
        self.feedback(ui, "files");
        let mut visit = None;
        ScrollArea::vertical()
            .id_salt(("directory", &d.path))
            .show(ui, |ui| {
                for entry in arr(&d.entries) {
                    let path = format!("{}/{}", d.path.trim_end_matches('/'), s(&entry["name"]));
                    let folder = entry["dir"] == true;
                    let r = ui.allocate_space(vec2(ui.available_width(), 34.)).1;
                    if !ui.is_rect_visible(r) {
                        continue;
                    }
                    let response = hit(ui, box_at(r, 0., 0., r.width() - 42., r.height()), &path);
                    if response.hovered() {
                        ui.painter().rect_filled(r, 8, t.hover);
                    }
                    icon(
                        ui,
                        if folder { "Folder" } else { "FileText" },
                        at(r, 15., 17.),
                        18.,
                        t.primary,
                    );
                    ellipsis(
                        ui,
                        at(r, 34., 17.),
                        r.width() - 172.,
                        s(&entry["name"]),
                        13.,
                        t.body,
                        false,
                    );
                    if !folder {
                        right(
                            ui,
                            r.right_center() - vec2(48., 0.),
                            bytes(&entry["size"]),
                            12.,
                            t.muted,
                            false,
                        );
                        if ui
                            .push_id(&path, |ui| {
                                tool(
                                    ui,
                                    t,
                                    r.right_center() - vec2(16., 0.),
                                    "Download",
                                    "Télécharger",
                                )
                            })
                            .inner
                        {
                            self.file_download(d, &path)
                        }
                    }
                    if response.clicked() {
                        visit = Some((path, folder));
                    }
                }
            });
        if let Some((path, folder)) = visit {
            if folder {
                d.path = path;
                d.entries = V::Null;
                self.call("files", json!({"id":d.id,"path":d.path}));
            } else {
                d.file = path;
                d.preview.clear();
                self.call("preview", json!({"id":d.id,"path":d.file}));
            }
        }
    }
    fn feedback(&self, ui: &mut Ui, op: Op) {
        if self.state.pending.contains_key(op) {
            ui.spinner();
        } else if let Some(e) = self.state.errors.get(op) {
            ui.colored_label(RED, e);
        }
    }
    fn open_port(&mut self, port: u16, https: bool) {
        if self.demo() {
            self.notify("Ouvrez une connexion SSH pour accéder au service.", true);
            return;
        }
        let Ok(ip) = self.host().parse::<std::net::IpAddr>() else {
            self.notify("Adresse du serveur invalide.", true);
            return;
        };
        let url = format!(
            "{}://{}/",
            if https { "https" } else { "http" },
            std::net::SocketAddr::new(ip, port)
        );
        if open::that(url).is_err() {
            self.notify("Impossible d’ouvrir le navigateur.", true);
        }
    }
    fn summary_ui(&mut self, ui: &mut Ui, t: Theme, d: &mut Drawer, c: &V) {
        let m = &self.state.live["containers"][short(&d.id)];
        let w = ui.available_width();
        let a = ui.allocate_space(vec2(w, 260.)).1;
        for (i, (k, value)) in [
            ("Processeur", cpu(&m["cpu"])),
            ("Mémoire", bytes(&m["ram"])),
            ("Réception", rate(&m["rx"])),
            ("Émission", rate(&m["tx"])),
            ("Lecture", rate(&m["read"])),
            ("Écriture", rate(&m["write"])),
        ]
        .into_iter()
        .enumerate()
        {
            let r = box_at(
                a,
                (i % 2) as f32 * (w + 14.) / 2.,
                (i / 2) as f32 * 90.,
                (w - 14.) / 2.,
                79.,
            );
            ui.painter()
                .rect(r, 12, t.hover, (1., t.line), StrokeKind::Inside);
            label(ui, at(r, 15., 22.), k, 13., t.muted, false);
            label(ui, at(r, 15., 53.), value, 18., t.text, true);
        }
        ui.separator();
        for (k, v) in [
            ("Identifiant", short(&d.id)),
            ("Image", s(&c["image"])),
            ("État Docker", s(&c["status"])),
            (
                "Projet",
                c["project"]
                    .as_str()
                    .filter(|x| !x.is_empty())
                    .unwrap_or("Autonome"),
            ),
            ("Service", c["service"].as_str().unwrap_or(s(&c["name"]))),
        ] {
            let r = ui.allocate_space(vec2(w, 21.)).1;
            label(ui, r.left_center(), k, 13., t.muted, false);
            ui.painter()
                .with_clip_rect(box_at(r, 140., 0., w - 140., 21.))
                .text(
                    r.right_center(),
                    Align2::RIGHT_CENTER,
                    v,
                    font(13., true),
                    t.text,
                );
        }
        ui.separator();
        ui.horizontal(|ui| {
            heading(ui, "Ports publiés");
            ui.toggle_value(&mut d.https, "HTTPS");
        });
        if arr(&c["ports"]).is_empty() {
            ui.label("Aucun port publié.");
        }
        for p in arr(&c["ports"]) {
            ui.horizontal(|ui| {
                ui.label(format!(
                    "{} vers {}/{}",
                    p["host"],
                    p["container"],
                    s(&p["protocol"])
                ));
                if p["protocol"] == "tcp"
                    && running(c)
                    && let Some(port) = p["host"]
                        .as_u64()
                        .and_then(|n| u16::try_from(n).ok())
                        .filter(|port| *port > 0)
                    && btn(ui, "Ouvrir dans le navigateur")
                {
                    self.open_port(port, d.https);
                }
            });
        }
    }
    fn logs_ui(&mut self, ui: &mut Ui, d: &mut Drawer) {
        let mut save = false;
        ui.horizontal(|ui| {
            ui.add(
                TextEdit::singleline(&mut d.search)
                    .hint_text("Rechercher dans les journaux")
                    .desired_width(300.),
            );
            if btn(ui, if d.follow { "Pause" } else { "Suivre" }) {
                d.follow = !d.follow
            }
            save = btn(ui, "Télécharger");
        });
        if let Some(e) = self.state.errors.get("logs") {
            ui.colored_label(RED, e);
        }
        ui.small("500 dernières lignes · actualisation toutes les 2 secondes");
        let filter = d.search.to_lowercase();
        let text = if filter.is_empty() {
            d.logs.clone()
        } else {
            d.logs
                .lines()
                .filter(|line| line.to_lowercase().contains(&filter))
                .collect::<Vec<_>>()
                .join("\n")
        };
        console(ui, &text, d.follow);
        if save
            && let Some(path) = rfd::FileDialog::new()
                .set_file_name("journaux.log")
                .save_file()
        {
            if std::fs::write(path, text).is_err() {
                self.notify("Écriture impossible.", true)
            } else {
                self.notify("Journal enregistré.", false)
            }
        }
    }
    fn edit_config(&mut self, ui: &mut Ui, d: &mut Drawer) {
        self.feedback(ui, "config");
        self.feedback(ui, "recreate");
        if d.original.is_null() {
            return;
        }
        for (i, (k, title)) in FIELDS.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(*title);
                if *k == "environment" {
                    ui.toggle_value(&mut d.reveal, "Afficher les valeurs");
                }
            });
            if *k == "environment" && !d.reveal {
                ui.small("Valeurs masquées");
                continue;
            }
            let field = &mut d.fields[i];
            if matches!(*k, "volumes" | "ports" | "environment") {
                ui.add(
                    TextEdit::multiline(field)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .font(TextStyle::Monospace)
                        .margin(8),
                );
            } else {
                ui.add(
                    TextEdit::singleline(field)
                        .desired_width(f32::INFINITY)
                        .margin(8),
                );
            }
        }
        ui.label("Une entrée par ligne. Zéro désactive la limite de CPU ou de mémoire.");
        if primary(ui, "Vérifier et appliquer") {
            match d.config() {
                Ok((cfg, diff)) => {
                    self.ask("Recréer ce conteneur ?","L’ancien conteneur sera conservé à l’arrêt. Les fichiers hors volumes resteront dans cette sauvegarde.","Recréer","recreate",json!({"id":d.id,"config":cfg}),false);
                    if let Some(q) = &mut self.state.confirm {
                        q.changes = diff;
                    }
                }
                Err(e) => self.notify(e.to_string(), true),
            }
        }
    }
    pub(super) fn service_ui(&mut self, ctx: &Context, t: Theme) {
        let mut d = self.state.drawer.take().unwrap();
        let c = arr(&self.state.inv["containers"])
            .iter()
            .find(|x| x["id"] == d.id)
            .cloned()
            .unwrap_or_default();
        let mut close = false;
        let mut compose = false;
        let id = Id::new("service");
        let modal=Modal::new(id).area(Modal::default_area(id).anchor(Align2::RIGHT_TOP,Vec2::ZERO))
      .frame(t.panel()).show(ctx,|ui|{
        ui.set_width(620.);ui.set_height(ctx.content_rect().height()-45.);
        let head=ui.allocate_space(vec2(ui.available_width(),42.)).1;
        service_icon(ui,s(&c["name"]),at(head,20.,21.));ellipsis(ui,at(head,50.,21.),510.,s(&c["name"]),19.,t.text,true);
        close=tool(ui,t,head.right_center()-vec2(15.,0.),"X","Fermer");
        if c.is_null(){ui.label("Ce conteneur n’est plus disponible.");return}
        let (st,clr)=status(&c,t);
        ui.horizontal(|ui|{
            let p=ui.allocate_space(vec2(210.,30.)).1;
            pill(ui,p.min,st,clr);
            ui.add_enabled_ui(!self.busy(),|ui|ui.horizontal(|ui|{
                if btn(ui,if running(&c){"Arrêter"}else{"Démarrer"}){d.removing=false;self.act(&c,if running(&c){"stop"}else{"start"})}
                if btn(ui,"Redémarrer"){d.removing=false;self.act(&c,"restart")}
                if colored(ui,"Supprimer",RED){d.removing=true;self.act(&c,"remove")}
            }));
        });
        if !running(&c) {
            if d.tab == 3 { self.switch_tab(&mut d,&c,0); }
            if d.tab == 2 && !d.ended && !self.demo() {
                d.ended=true;
                self.call("terminalClose",json!({}));
            }
        }
        ui.horizontal(|ui|{for (i,title) in TABS.into_iter().enumerate(){
            let response=ui.add_enabled(tab_enabled(i,&c),Button::selectable(d.tab==i,title))
                .on_disabled_hover_text("Démarrez le conteneur pour accéder à cet outil.");
            if response.clicked()&&i!=d.tab{self.switch_tab(&mut d,&c,i)}
        }});
        ui.separator();
        if self.state.pending.contains_key("action"){ui.spinner();}
        match d.tab{
            1=>self.logs_ui(ui,&mut d),
            2=>{
                ui.label("Session /bin/sh · Les commandes peuvent modifier les données du conteneur.");
                if self.demo(){ui.label("Terminal interactif disponible après connexion SSH.");}
                else if self.state.pending.contains_key("terminalOpen"){ui.spinner();}
                else if d.ended||self.state.errors.contains_key("terminalOpen"){
                    self.feedback(ui,"terminalOpen");
                    ui.horizontal(|ui| {
                        ui.label("Terminal fermé · Lecture seule");
                        if running(&c) && btn(ui,"Rouvrir le terminal"){self.switch_tab(&mut d,&c,2)}
                    });
                    console(ui,d.term.transcript(),true);
                }else{for (op,args) in d.term.ui(ui){self.call(op,args);}}
            }
            3=>self.files_ui(ui,t,&mut d,&c),
            4 if !s(&c["project"]).is_empty()=>{
                ui.label(format!("Ce service est défini dans le projet Compose « {} ».",s(&c["project"])));
                compose=primary(ui,"Modifier le projet Compose");
            }
            _=>{ScrollArea::vertical().id_salt(("service-tab",d.tab)).show(ui,|ui|{
                ui.set_width(ui.available_width());
                if d.tab==4{self.edit_config(ui,&mut d)}else{self.summary_ui(ui,t,&mut d,&c)}
            });}
        }
      });
        let dismiss = close
            || if d.tab == 2 {
                modal.backdrop_response.clicked()
            } else {
                modal.should_close()
            };
        self.state.drawer = Some(d);
        if !self.busy() && self.state.confirm.is_none() {
            if dismiss {
                self.close_service()
            } else if compose {
                if let Some(p) = arr(&self.state.inv["projects"])
                    .iter()
                    .find(|x| x["name"] == c["project"])
                    .cloned()
                {
                    self.open_editor(Some(&p))
                } else {
                    self.notify("Projet introuvable. Actualisez l’inventaire.", true)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_download_names() {
        for (input, expected) in [
            ("/foo/file.txt", "file.txt"),
            ("/foo/.env", ".env"),
            ("/foo/...", "fichier"),
            ("/tmp/example... ", "example"),
            ("/tmp/a:b", "a_b"),
            ("/CON", "_CON"),
            ("/nUl.txt", "_nUl.txt"),
            ("/aux.", "_aux"),
            ("/PRN.tar.gz", "_PRN.tar.gz"),
            ("/com1", "_com1"),
            ("/LpT9.log", "_LpT9.log"),
            ("/COM10", "COM10"),
            ("/LPT", "LPT"),
            ("/contact.txt", "contact.txt"),
        ] {
            assert_eq!(safe_name(input), expected);
        }
    }

    #[test]
    fn stopped_container_disables_terminal_and_files() {
        for tab in 0..TABS.len() {
            assert_eq!(
                tab_enabled(tab, &json!({"state":"exited"})),
                !matches!(tab, 2 | 3)
            );
            assert!(tab_enabled(tab, &json!({"state":"running"})));
        }
    }
}
