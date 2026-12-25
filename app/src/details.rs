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
const SHORT_TABS: [&str; 5] = ["Aperçu", "Logs", "Terminal", "Fichiers", "Config"];

fn log_time_utc(date: &str) -> Option<u64> {
    let time = chrono::NaiveDateTime::parse_from_str(date.trim(), "%Y-%m-%d %H:%M")
        .ok()?
        .and_utc()
        .timestamp();
    (300..=253402300000).contains(&time).then_some(time as u64)
}

#[test]
fn log_time_is_utc_and_rejects_bad_dates() {
    assert_eq!(log_time_utc("1970-01-01 01:00"), Some(3600));
    assert_eq!(log_time_utc("2026-02-29 12:00"), None);
    assert_eq!(log_time_utc("1960-11-20 00:00"), None);
}

fn compact(ui: &Ui) -> bool {
    ui.ctx().content_rect().width() < 900.
}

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
    pub log_time: u64,
    log_wide: bool,
    archive_at: String,
    search: String,
    path: String,
    entries: V,
    file: String,
    preview: String,
    #[cfg(target_os = "android")]
    destination: Option<PathBuf>,
    original: V,
    fields: [String; 7],
    pub(super) reveal: bool,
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
    let mobile = compact(ui);
    let h = if mobile {
        (ui.available_height() - 18.).max(32.)
    } else {
        ui.available_height().max(150.) - 36.
    };
    Frame::new()
        .fill(rgb(0x10182c))
        .corner_radius(11)
        .inner_margin(if mobile { 8 } else { 13 })
        .show(ui, |ui| {
            ui.set_min_height(h);
            ui.set_width(ui.available_width());
            ScrollArea::new([!mobile, true])
                .stick_to_bottom(follow)
                .min_scrolled_height(30.)
                .max_height(h)
                .show(ui, |ui| {
                    let output =
                        Label::new(RichText::new(content).monospace().color(rgb(0xdbebff)))
                            .selectable(!mobile);
                    ui.add(if mobile {
                        output.wrap()
                    } else {
                        output.extend()
                    });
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
        if i == 1 {
            d.log_time = 0;
            d.log_wide = false;
        }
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
    #[cfg(not(target_os = "android"))]
    fn save_location(&mut self, name: &str) -> Option<PathBuf> {
        rfd::FileDialog::new().set_file_name(name).save_file()
    }

    #[cfg(target_os = "android")]
    fn save_location(&mut self, name: &str) -> Option<PathBuf> {
        if let Some(path) = crate::android::download_path(name)
            && matches!(path.try_exists(), Ok(false))
        {
            return Some(path);
        }
        self.notify("Aucune destination disponible pour ce fichier.", true);
        None
    }

    fn file_download(&mut self, d: &mut Drawer, path: &str) {
        if self.demo() {
            self.notify("Transfert disponible après connexion SSH.", true);
            return;
        }
        if self.state.pending.contains_key("download") {
            self.notify("Un téléchargement est déjà en cours.", false);
            return;
        }
        if let Some(dst) = self.save_location(&safe_name(path)) {
            #[cfg(target_os = "android")]
            {
                d.destination = Some(dst.clone());
            }
            self.ask("Enregistrer le fichier original ?", &format!("Des données sensibles peuvent être présentes. Le masquage de l’aperçu ne s’applique pas à l’original. Destination\n{}",dst.display()),"Enregistrer","download",
                json!({"id":d.id,"path":path,"destination":dst.display().to_string()}),true,
            )
        }
    }
    fn files_ui(&mut self, ui: &mut Ui, t: Theme, d: &mut Drawer, c: &V) {
        let mut visit = None;
        let mobile = compact(ui);
        let mounts = arr(&c["mounts"]);
        if !mobile {
            ui.horizontal_wrapped(|ui| {
                ui.label("Montages");
                for p in mounts {
                    if btn(ui, s(p)) {
                        visit = Some(s(p).to_string())
                    }
                }
            });
        }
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
            if mobile {
                if !mounts.is_empty() {
                    ComboBox::from_id_salt("mounts")
                        .selected_text("Montages")
                        .width(ui.available_width().min(160.))
                        .truncate()
                        .show_ui(ui, |ui| {
                            for p in mounts {
                                if ui.selectable_label(s(p) == d.path, s(p)).clicked() {
                                    visit = Some(s(p).to_string())
                                }
                            }
                        });
                }
            } else {
                ui.monospace(if d.file.is_empty() { &d.path } else { &d.file });
            }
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
        #[cfg(target_os = "android")]
        if let Some(dst) = &d.destination
            && !self.state.errors.contains_key("download")
        {
            ScrollArea::horizontal()
                .id_salt("download-path")
                .show(ui, |ui| {
                    ui.small(format!("Destination  {}", dst.display()));
                });
        }
        if mobile {
            let current = if d.file.is_empty() { &d.path } else { &d.file };
            ScrollArea::horizontal()
                .id_salt(("file-path", current))
                .stick_to_right(true)
                .show(ui, |ui| {
                    ui.monospace(current);
                });
        }
        if !d.file.is_empty() {
            if btn(ui, "Télécharger le fichier") {
                let path = d.file.clone();
                self.file_download(d, &path)
            }
            if !d.preview.is_empty()
                && !self.state.pending.contains_key("preview")
                && btn(ui, "Exporter l’aperçu filtré")
            {
                self.export_filtered("apercu.txt", &d.preview);
            }
            self.feedback(ui, "preview");
            console(ui, &d.preview, false);
            return;
        }
        ui.colored_label(t.muted, "Lecture seule");
        self.feedback(ui, "files");
        let mut visit = None;
        let mut download = None;
        ScrollArea::vertical()
            .id_salt(("directory", &d.path))
            .min_scrolled_height(40.)
            .show(ui, |ui| {
                for entry in arr(&d.entries) {
                    let path = format!("{}/{}", d.path.trim_end_matches('/'), s(&entry["name"]));
                    let folder = entry["dir"] == true;
                    let r = ui
                        .allocate_space(vec2(ui.available_width(), if mobile { 46. } else { 34. }))
                        .1;
                    if !ui.is_rect_visible(r) {
                        continue;
                    }
                    let response = hit(
                        ui,
                        box_at(
                            r,
                            0.,
                            0.,
                            if folder { r.width() } else { r.width() - 46. },
                            r.height(),
                        ),
                        &path,
                    );
                    if response.hovered() {
                        ui.painter().rect_filled(r, 8, t.hover);
                    }
                    icon(
                        ui,
                        if folder { "Folder" } else { "FileText" },
                        r.left_center() + vec2(15., 0.),
                        18.,
                        t.primary,
                    );
                    ellipsis(
                        ui,
                        at(
                            r,
                            34.,
                            if mobile && !folder {
                                14.
                            } else {
                                r.height() * 0.5
                            },
                        ),
                        r.width()
                            - if !mobile {
                                172.
                            } else if folder {
                                40.
                            } else {
                                82.
                            },
                        s(&entry["name"]),
                        13.,
                        t.body,
                        false,
                    );
                    if mobile && !folder {
                        label(
                            ui,
                            at(r, 34., 33.),
                            bytes(&entry["size"]),
                            12.,
                            t.muted,
                            false,
                        );
                        let button = Rect::from_center_size(
                            r.right_center() - vec2(23., 0.),
                            Vec2::splat(44.),
                        );
                        if hit(ui, button, ("download", &path))
                            .on_hover_text("Télécharger")
                            .clicked()
                        {
                            download = Some(path.clone());
                        }
                        icon(ui, "Download", button.center(), 20., t.primary);
                    } else if !folder {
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
                            download = Some(path.clone());
                        }
                    }
                    if response.clicked() {
                        visit = Some((path, folder));
                    }
                }
            });
        if let Some(path) = download {
            self.file_download(d, &path);
        }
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
            ui.colored_label(Theme::new(ui.visuals().dark_mode).danger(), e);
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
        #[cfg(target_os = "android")]
        let opened = crate::android::open_url(&url);
        #[cfg(not(target_os = "android"))]
        let opened = open::that(url).is_ok();
        if !opened {
            self.notify("Impossible d’ouvrir le navigateur.", true);
        }
    }
    fn summary_ui(&mut self, ui: &mut Ui, t: Theme, d: &mut Drawer, c: &V) {
        let m = &self.state.live["containers"][short(&d.id)];
        let w = ui.available_width();
        let mobile = compact(ui);
        let (height, gap, stride) = if mobile {
            (64., 8., 72.)
        } else {
            (79., 14., 90.)
        };
        let a = ui.allocate_space(vec2(w, stride * 2. + height + 1.)).1;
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
                (i % 2) as f32 * (w + gap) / 2.,
                (i / 2) as f32 * stride,
                (w - gap) / 2.,
                height,
            );
            ui.painter()
                .rect(r, 12, t.hover, (1., t.line), StrokeKind::Inside);
            if mobile {
                label(ui, at(r, 10., 17.), k, 12., t.muted, false);
                ellipsis(
                    ui,
                    at(r, 10., 42.),
                    r.width() - 18.,
                    &value,
                    16.,
                    t.text,
                    true,
                );
            } else {
                label(ui, at(r, 15., 22.), k, 13., t.muted, false);
                label(ui, at(r, 15., 53.), value, 18., t.text, true);
            }
        }
        ui.separator();
        self.image_actions(ui, t, c);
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
            if mobile {
                ui.small(k);
                ui.add(Label::new(RichText::new(v).font(font(14., true)).color(t.text)).wrap());
                continue;
            }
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
                    && btn(
                        ui,
                        if mobile {
                            "Ouvrir"
                        } else {
                            "Ouvrir dans le navigateur"
                        },
                    )
                {
                    self.open_port(port, d.https);
                }
            });
        }
    }
    fn export_filtered(&mut self, filename: &str, text: &str) {
        let Some(path) = self.save_location(filename) else {
            return;
        };
        let result = (|| -> std::io::Result<()> {
            let mut tmp = tempfile::NamedTempFile::new_in(
                path.parent().ok_or(std::io::ErrorKind::InvalidInput)?,
            )?;
            std::io::Write::write_all(&mut tmp, remote::redact(text).as_bytes())?;
            tmp.as_file().sync_all()?;
            #[cfg(target_os = "android")]
            tmp.persist_noclobber(&path)?;
            #[cfg(not(target_os = "android"))]
            tmp.persist(&path)?;
            Ok(())
        })();
        if result.is_err() {
            self.notify("Écriture impossible.", true)
        } else {
            self.notify(format!("Copie filtrée dans {}", path.display()), false)
        }
    }
    fn logs_ui(&mut self, ui: &mut Ui, d: &mut Drawer) {
        let pending = self.state.pending.contains_key("logs");
        ui.add(
            TextEdit::singleline(&mut d.search)
                .hint_text("Rechercher dans les journaux")
                .desired_width(f32::INFINITY),
        );
        let mut save = false;
        ui.horizontal_wrapped(|ui| {
            if btn(
                ui,
                if d.follow {
                    "Pause"
                } else {
                    "Reprendre le direct"
                },
            ) {
                d.follow = !d.follow;
                if d.follow {
                    d.log_wide = false;
                    d.log_time = 0;
                    d.logs.clear();
                }
                self.state.pending.remove("logs");
                self.state.polls.remove("logs");
            }
            if !pending && btn(ui, "10 000 lignes") {
                d.follow = false;
                d.log_wide = true;
                d.log_time = 0;
                d.logs.clear();
                self.call("logs", json!({"id":d.id,"tail":10000}));
            }
            save = btn(ui, "Exporter le filtre");
        });
        ui.collapsing("Chercher autour d’une heure UTC", |ui| {
            ui.label("Date et heure UTC · fenêtre de cinq minutes de chaque côté");
            ui.add(
                TextEdit::singleline(&mut d.archive_at)
                    .hint_text("2026-12-25 13:45")
                    .char_limit(16),
            );
            if !pending && btn(ui, "Lire cette période") {
                if let Some(time) = log_time_utc(&d.archive_at) {
                    d.follow = false;
                    d.log_time = time;
                    d.logs.clear();
                    self.call("logs", json!({"id":d.id,"around":time,"tail":10000}));
                } else {
                    self.notify("Saisissez une date UTC au format AAAA-MM-JJ HH:MM.", true);
                }
            }
        });
        if pending {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(format!(
                    "Lecture · {} s / 30 s",
                    self.state
                        .polls
                        .get("logs")
                        .map(|v| v.elapsed().as_secs())
                        .unwrap_or_default()
                ));
                if btn(ui, "Annuler") {
                    self.state.pending.remove("logs");
                    d.follow = false;
                }
            });
        }
        if let Some(e) = self.state.errors.get("logs") {
            ui.colored_label(Theme::new(self.dark).danger(), e);
        }
        if d.log_time > 0 {
            ui.label(format!(
                "Incident du {} · ±5 min",
                operations::clock(&json!(d.log_time))
            ));
        }
        let cap = if d.log_wide || d.log_time > 0 {
            10000
        } else {
            500
        };
        let n = d.logs.lines().count();
        if !pending && d.logs.is_empty() {
            ui.label("Aucune ligne disponible. Docker peut avoir supprimé cet historique.");
        }
        if n >= cap {
            ui.small("Limite atteinte. Des lignes antérieures peuvent manquer.");
        }
        ui.small("Masquage partiel. Relisez le texte avant de le partager.");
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
        ui.small(format!(
            "{} / {n} lignes · limite {cap}{}",
            text.lines().count(),
            if d.follow {
                " · direct 2 s"
            } else {
                " · pause"
            }
        ));
        console(ui, &text, d.follow);
        if save {
            self.export_filtered("journaux.log", &text)
        }
    }
    fn edit_config(&mut self, ui: &mut Ui, d: &mut Drawer) {
        self.feedback(ui, "config");
        self.feedback(ui, "recreate");
        if d.original.is_null() {
            return;
        }
        for (i, (k, title)) in FIELDS.iter().enumerate() {
            ui.horizontal_wrapped(|ui| {
                ui.label(*title);
                if *k == "environment" {
                    ui.toggle_value(
                        &mut d.reveal,
                        if compact(ui) {
                            "Afficher"
                        } else {
                            "Afficher les valeurs"
                        },
                    );
                }
            });
            if *k == "environment" {
                editor::variable_index(ui, &d.fields[i]);
                if !d.reveal {
                    ui.small("Valeurs masquées");
                    continue;
                }
            }
            let field = &mut d.fields[i];
            let response = if matches!(*k, "volumes" | "ports" | "environment") {
                ui.add(
                    TextEdit::multiline(field)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .font(TextStyle::Monospace)
                        .margin(8),
                )
            } else {
                ui.add(
                    TextEdit::singleline(field)
                        .desired_width(f32::INFINITY)
                        .margin(8),
                )
            };
            if compact(ui) && response.gained_focus() {
                response.scroll_to_me(Some(Align::Center));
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
    fn service_actions(&mut self, ui: &mut Ui, d: &mut Drawer, c: &V) {
        let mobile = compact(ui);
        ui.add_enabled_ui(!self.busy(), |ui| {
            ui.horizontal(|ui| {
                let width = (ui.available_width() - ui.spacing().item_spacing.x * 2.) / 3.;
                let (title, op) = if running(c) {
                    ("Arrêter", "stop")
                } else {
                    ("Démarrer", "start")
                };
                for (title, action) in [
                    (title, op),
                    ("Redémarrer", "restart"),
                    ("Supprimer", "remove"),
                ] {
                    let remove = action == "remove";
                    let clicked = if mobile {
                        let text = RichText::new(title).font(font(12., true));
                        let button = if remove {
                            Button::new(text.color(WHITE))
                                .fill(RED)
                                .stroke(Stroke::NONE)
                        } else {
                            Button::new(text)
                        };
                        ui.add_sized(vec2(width, 42.), button.truncate()).clicked()
                    } else if remove {
                        colored(ui, title, RED)
                    } else {
                        btn(ui, title)
                    };
                    if clicked {
                        d.removing = remove;
                        self.act(c, action);
                    }
                }
            });
        });
    }

    fn terminal_ui(&mut self, ui: &mut Ui, d: &mut Drawer, c: &V) {
        if compact(ui) {
            ui.small("/bin/sh · Les commandes modifient le conteneur.");
        } else {
            ui.label("Session /bin/sh · Les commandes peuvent modifier les données du conteneur.");
        }
        if self.demo() {
            ui.label("Terminal interactif disponible après connexion SSH.");
        } else if self.state.pending.contains_key("terminalOpen") {
            ui.spinner();
        } else if d.ended || self.state.errors.contains_key("terminalOpen") {
            self.feedback(ui, "terminalOpen");
            ui.horizontal_wrapped(|ui| {
                ui.label("Terminal fermé · Lecture seule");
                let title = if compact(ui) {
                    "Rouvrir"
                } else {
                    "Rouvrir le terminal"
                };
                if running(c) && btn(ui, title) {
                    self.switch_tab(d, c, 2);
                }
            });
            console(ui, d.term.transcript(), true);
        } else {
            for (op, args) in d.term.ui(ui) {
                self.call(op, args);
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
        let size = ctx.content_rect().size();
        let mobile = size.x < 900.;
        let frame = if mobile {
            Frame::new()
                .fill(t.panel_bg)
                .inner_margin(Margin::symmetric(12, 8))
        } else {
            t.panel()
        };
        let modal = Modal::new(id)
            .area(Modal::default_area(id).anchor(Align2::RIGHT_TOP, Vec2::ZERO))
            .frame(frame)
            .show(ctx, |ui| {
                if mobile {
                    ui.set_width((size.x - 24.).max(1.));
                    ui.set_height((size.y - 16.).max(1.));
                    ui.spacing_mut().item_spacing = vec2(5., 6.);
                    ui.spacing_mut().button_padding = vec2(5., 5.);
                    ui.spacing_mut().interact_size.y = 40.;
                } else {
                    ui.set_width(620.);
                    ui.set_height(size.y - 45.);
                }
                let head = ui.allocate_space(vec2(ui.available_width(), 42.)).1;
                service_icon(ui, s(&c["name"]), at(head, 20., 21.));
                let (st, clr) = status(&c, t);
                if mobile {
                    ellipsis(
                        ui,
                        at(head, 48., 11.),
                        head.width() - 96.,
                        s(&c["name"]),
                        17.,
                        t.text,
                        true,
                    );
                    if !c.is_null() {
                        ui.painter().circle_filled(at(head, 52., 32.), 3.5, clr);
                        label(ui, at(head, 62., 32.), st, 12., clr, true);
                    }
                    let button = Rect::from_center_size(
                        head.right_center() - vec2(21., 0.),
                        Vec2::splat(42.),
                    );
                    close = hit(ui, button, "close-service")
                        .on_hover_text("Fermer")
                        .clicked();
                    icon(ui, "X", button.center(), 22., t.body);
                } else {
                    ellipsis(
                        ui,
                        at(head, 50., 21.),
                        510.,
                        s(&c["name"]),
                        19.,
                        t.text,
                        true,
                    );
                    close = tool(ui, t, head.right_center() - vec2(15., 0.), "X", "Fermer");
                }
                if c.is_null() {
                    ui.label("Ce conteneur n’est plus disponible.");
                    return;
                }
                if !mobile {
                    ui.horizontal(|ui| {
                        let p = ui.allocate_space(vec2(210., 30.)).1;
                        pill(ui, p.min, st, clr);
                        self.service_actions(ui, &mut d, &c);
                    });
                }
                if !running(&c) {
                    if d.tab == 3 {
                        self.switch_tab(&mut d, &c, 0);
                    }
                    if d.tab == 2 && !d.ended && !self.demo() {
                        d.ended = true;
                        self.call("terminalClose", json!({}));
                    }
                }
                ui.horizontal(|ui| {
                    let tabs = if mobile { SHORT_TABS } else { TABS };
                    if mobile {
                        ui.spacing_mut().item_spacing.x = 2.;
                        ui.spacing_mut().button_padding.x = 2.;
                    }
                    let width = (ui.available_width() - 8.) / tabs.len() as f32;
                    for (i, title) in tabs.into_iter().enumerate() {
                        let button = if mobile {
                            let text = RichText::new(title)
                                .font(font(if width < 65. { 11.5 } else { 13. }, true));
                            let tab =
                                Button::selectable(d.tab == i, text).min_size(vec2(width, 40.));
                            if d.tab == i {
                                tab.fill(t.soft).stroke((1., t.primary))
                            } else {
                                tab
                            }
                        } else {
                            Button::selectable(d.tab == i, title)
                        };
                        let response = ui
                            .add_enabled(tab_enabled(i, &c), button)
                            .on_disabled_hover_text(
                                "Démarrez le conteneur pour accéder à cet outil.",
                            );
                        if response.clicked() && i != d.tab {
                            self.switch_tab(&mut d, &c, i);
                        }
                    }
                });
                ui.separator();
                if self.state.pending.contains_key("action") {
                    ui.spinner();
                }
                match d.tab {
                    1 => self.logs_ui(ui, &mut d),
                    2 => self.terminal_ui(ui, &mut d, &c),
                    3 => self.files_ui(ui, t, &mut d, &c),
                    _ => {
                        ScrollArea::vertical()
                            .id_salt(("service-tab", d.tab))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                if d.tab == 4 && !s(&c["project"]).is_empty() {
                                    ui.label(format!(
                                        "Ce service est défini dans le projet Compose « {} ».",
                                        s(&c["project"])
                                    ));
                                    compose = primary(ui, "Modifier le projet Compose");
                                } else if d.tab == 4 {
                                    self.edit_config(ui, &mut d);
                                } else {
                                    if mobile {
                                        self.service_actions(ui, &mut d, &c);
                                    }
                                    self.summary_ui(ui, t, &mut d, &c);
                                }
                            });
                    }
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
    fn service_tabs_fit_above_mobile_keyboard() {
        let ctx = Context::default();
        let mut app = Pilot::new(&ctx);
        let id = "ad0f400e4321";
        app.state.inv = json!({"containers":[{
            "id":id, "name":"un_nom_de_service_particulierement_long",
            "state":"running", "mounts":["/config","/data"],
            "ports":[{"host":65535,"container":65535,"protocol":"tcp"}]
        }]});
        for (tab, preview) in [
            (0, false),
            (1, false),
            (2, false),
            (3, false),
            (3, true),
            (4, false),
        ] {
            let mut d = Drawer {
                id: id.into(),
                tab,
                original: json!({}),
                logs: "ligne ".repeat(512),
                entries: json!([{"name":"fichier.txt","size":1440,"dir":false}]),
                path: "/dossier".repeat(12),
                ..Default::default()
            };
            if preview {
                d.file = format!("{}/long.txt", d.path);
                d.preview = "données ".repeat(512);
            }
            app.state.drawer = Some(d);
            let size = vec2(320., 410.);
            for _ in 0..3 {
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| app.service_ui(ctx, Theme::new(false)));
            }
            let rect = ctx.memory(|m| m.area_rect(Id::new("service"))).unwrap();
            assert!(
                rect.width() <= size.x + 1. && rect.height() <= size.y + 1.,
                "tab {tab} overflowed at {rect:?}"
            );
        }
    }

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
