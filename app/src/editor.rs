mod assistant;
mod guide;
mod params;
mod source;

use super::visuals::Theme;
use super::*;
use egui_extras::syntax_highlighting::{CodeTheme, highlight};
use serde_yaml::Value as Yaml;
use similar::{ChangeTag, TextDiff};
use std::fmt::Write as _;

const EXAMPLE: &str = "services:\n  web:\n    image: nginx:alpine\n    ports:\n      - \"8080:80\"\n    restart: unless-stopped\n";
const KEYS: [&str; 7] = [
    "image",
    "ports",
    "volumes",
    "environment",
    "cpus",
    "mem_limit",
    "restart",
];

pub(super) struct Editor {
    pub(super) validating: bool,
    token: Instant,
    name: String,
    files: Vec<String>,
    fresh: bool,
    originals: Vec<String>,
    contents: Vec<String>,
    index: usize,
    yaml: bool,
    jump_line: Option<usize>,
    guided: bool,
    guide: guide::Guide,
    simple: bool,
    issue: String,
    service: String,
    services: Vec<String>,
    parsed: Option<Yaml>,
    fields: Option<[String; 7]>,
    pub(super) reveal: bool,
    adding: bool,
    new_service: String,
    phone_size: Vec2,
}

/// Also explain variables on individual containers without revealing values.
pub(super) fn variable_index(ui: &mut Ui, lines: &str) {
    if lines.is_empty() {
        return;
    }
    ui.collapsing("IA locale · Comprendre les variables", |ui| {
        ui.small("Seuls les noms sont analysés sur cet appareil.");
        for line in lines.lines().take(256) {
            let name = line.split_once('=').map_or(line, |(name, _)| name);
            if !params::env_name(name) {
                continue;
            }
            let hint = assistant::describe(&["environment", name]);
            ui.separator();
            ui.label(RichText::new(hint.title).font(font(14., true)));
            ui.monospace(name);
            ui.small(hint.help);
            if hint.inferred {
                ui.small("Suggestion locale à vérifier");
            }
        }
    });
}

fn names(input: &V) -> Vec<String> {
    arr(input)
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect()
}

fn project_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with(['_', '-'])
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
}

fn simple_fields(service: &Yaml) -> Option<[String; 7]> {
    let fields = service.as_mapping()?;
    let mut result: [String; 7] = Default::default();
    for (i, key) in KEYS.iter().enumerate() {
        let Some(value) = fields.get(*key) else {
            continue;
        };
        result[i] = match value {
            Yaml::Sequence(seq) if (1..=3).contains(&i) => {
                let mut lines = Vec::new();
                for item in seq {
                    let val = item.as_str()?;
                    if val.contains(['\n', '\r']) {
                        return None;
                    }
                    lines.push(val);
                }
                lines.join("\n")
            }
            Yaml::Mapping(map) if i == 3 => {
                let mut lines = vec![];
                for (k, v) in map {
                    let k = k.as_str()?;
                    if k.contains(['=', '\n', '\r']) {
                        return None;
                    }
                    let value = match v {
                        Yaml::Null => k.to_string(),
                        Yaml::String(s) if !s.contains(['\n', '\r']) => format!("{k}={s}"),
                        Yaml::Number(n) => format!("{k}={n}"),
                        Yaml::Bool(b) => format!("{k}={b}"),
                        _ => return None,
                    };
                    lines.push(value);
                }
                lines.join("\n")
            }
            Yaml::String(s) if !(1..=3).contains(&i) && !s.contains(['\n', '\r']) => s.clone(),
            Yaml::Number(n) if (4..=5).contains(&i) => n.to_string(),
            _ => return None,
        };
    }
    Some(result)
}

impl Editor {
    fn new(project: Option<&V>) -> Self {
        let mut editor = Self {
            token: Instant::now(),
            validating: false,
            name: project
                .map(|p| s(&p["name"]).to_owned())
                .unwrap_or_default(),
            files: project.map(|p| names(&p["files"])).unwrap_or_default(),
            fresh: project.is_none(),
            originals: vec![],
            contents: vec![],
            index: 0,
            yaml: false,
            jump_line: None,
            guided: true,
            guide: guide::Guide::default(),
            simple: false,
            issue: String::new(),
            service: String::new(),
            services: vec![],
            parsed: None,
            fields: None,
            adding: false,
            reveal: false,
            new_service: String::new(),
            phone_size: Vec2::ZERO,
        };
        if editor.fresh {
            editor.contents.push(EXAMPLE.into());
            editor.refresh();
        }
        editor
    }

    pub(super) fn loaded(&mut self, v: V) {
        self.originals = names(&v["contents"]);
        if self.originals.len() != self.files.len() || self.originals.is_empty() {
            self.issue = "Le serveur n’a pas renvoyé tous les fichiers Compose.".into();
            return;
        }
        self.contents.clone_from(&self.originals);
        self.index = 0;
        self.refresh();
    }

    fn dirty(&self) -> bool {
        if self.guide.modified(self.parsed.as_ref()) {
            return true;
        }
        if self.fresh {
            !self.name.is_empty() || self.contents[0] != EXAMPLE
        } else {
            !self.contents.is_empty() && self.contents != self.originals
        }
    }

    fn refresh(&mut self) {
        self.guide.invalidate();
        self.simple = false;
        self.issue.clear();
        self.parsed = None;
        self.services.clear();
        self.fields = None;
        self.reveal = false;
        let source = &self.contents[self.index];
        let doc = match serde_yaml::from_str::<Yaml>(source) {
            Ok(doc) => doc,
            Err(e) => {
                self.issue = format!(
                    "YAML invalide, ligne {}, colonne {}. Vérifiez le retrait, les guillemets et les clés en double.",
                    e.location().map_or(1, |p| p.line()),
                    e.location().map_or(1, |p| p.column())
                );
                return;
            }
        };
        // A round trip in the quick form would strip comments, tags and
        // anchors. The guided editor changes only verified spans instead.
        self.simple = !source.contains(['#', '&', '*', '!']) && !source.contains("<<:");
        let Some(services) = doc.get("services").and_then(Yaml::as_mapping) else {
            self.service.clear();
            self.parsed = Some(doc);
            return;
        };
        self.services = services
            .keys()
            .filter_map(|k| k.as_str().filter(|name| *name != "<<").map(String::from))
            .collect();
        if !self.services.contains(&self.service) {
            self.service = self.services.first().cloned().unwrap_or_default();
        }
        self.parsed = Some(doc);
        self.choose_service();
    }

    fn choose_service(&mut self) {
        self.guide.invalidate();
        if !self.simple {
            self.fields = None;
            self.reveal = false;
            return;
        }
        self.reveal = false;
        self.fields = self
            .parsed
            .as_ref()
            .and_then(|d| simple_fields(&d["services"][self.service.as_str()]));
    }

    fn write_doc(&mut self) {
        if !self.simple {
            return;
        }
        self.guide.manual();
        if let Some(doc) = &self.parsed {
            match serde_yaml::to_string(doc) {
                Ok(s) => {
                    self.contents[self.index] = s;
                    self.issue.clear();
                }
                Err(_) => self.issue = "Enregistrement impossible. Vérifiez la source YAML.".into(),
            }
        }
    }

    fn update_field(&mut self, i: usize) {
        let (Some(doc), Some(fields)) = (&mut self.parsed, &self.fields) else {
            return;
        };
        let Some(mapping) = doc["services"][self.service.as_str()].as_mapping_mut() else {
            return;
        };
        let value = &fields[i];
        if value.is_empty() {
            mapping.remove(KEYS[i]);
        } else {
            let item = if (1..=3).contains(&i) {
                Yaml::Sequence(
                    value
                        .lines()
                        .filter(|v| !v.is_empty())
                        .map(|v| Yaml::String(v.to_string()))
                        .collect(),
                )
            } else {
                Yaml::String(value.clone())
            };
            mapping.insert(Yaml::String(KEYS[i].into()), item);
        }
        self.write_doc();
    }

    fn add_service(&mut self) {
        let name = self.new_service.trim();
        if !name.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            || self.services.iter().any(|s| s == name)
        {
            self.issue = "Choisissez un nom de service unique, sans espaces.".into();
            return;
        }
        let Some(doc) = &self.parsed else {
            return;
        };
        let input = &self.contents[self.index];
        let mut service = serde_yaml::Mapping::new();
        service.insert("image".into(), "nginx:alpine".into());
        let next = source::Source::read(input).and_then(|src| {
            src.insert(
                input,
                doc,
                &["services".into()],
                Some(name),
                Yaml::Mapping(service),
            )
        });
        let Some(next) = next else {
            self.issue = "Ajoutez le service dans la section services du YAML.".into();
            return;
        };
        self.service = name.into();
        self.guide.reset();
        self.new_service.clear();
        self.adding = false;
        self.guided_change(next);
    }

    fn changes(&self) -> (String, String) {
        let mut counts = String::new();
        let mut lines = String::new();
        for (i, after) in self.contents.iter().enumerate() {
            let before = self.originals.get(i).map_or("", String::as_str);
            if before == after {
                continue;
            }
            let path = self.files.get(i).map_or("compose.yaml", String::as_str);
            if before.len() + after.len() > 512 * 1024 || lines.len() > 64 * 1024 {
                let _ = writeln!(
                    counts,
                    "Fichier {} modifié, aperçu volumineux. Vérifiez le YAML.",
                    i + 1
                );
                continue;
            }
            let diff = TextDiff::configure()
                .timeout(Duration::from_millis(100))
                .diff_lines(before, after.as_str());
            let mut plus = 0;
            let mut minus = 0;
            let _ = writeln!(lines, "{path}");
            let mut truncated = false;
            for change in diff.iter_all_changes() {
                let sign = match change.tag() {
                    ChangeTag::Delete => {
                        minus += 1;
                        '-'
                    }
                    ChangeTag::Insert => {
                        plus += 1;
                        '+'
                    }
                    ChangeTag::Equal => continue,
                };
                if lines.len() + change.value().len() <= 64 * 1024 {
                    let _ = writeln!(
                        lines,
                        "{sign} {}",
                        change.value().trim_end_matches(['\n', '\r'])
                    );
                } else if !truncated {
                    lines.push_str("… Aperçu tronqué. Consultez la source complète.\n");
                    truncated = true;
                }
            }
            let _ = writeln!(counts, "Fichier {}  ·  +{plus}  /  −{minus} lignes", i + 1);
        }
        (counts, lines)
    }

    fn form_ui(&mut self, ui: &mut Ui, t: Theme) {
        if self.parsed.is_some() {
            let previous = self.service.clone();
            ui.horizontal(|ui| {
                ui.label("Service");
                ComboBox::from_id_salt("service")
                    .selected_text(&self.service)
                    .width(260.)
                    .show_ui(ui, |ui| {
                        for name in &self.services {
                            ui.selectable_value(&mut self.service, name.clone(), name);
                        }
                    });
                if btn(ui, "+  Ajouter un service") {
                    self.adding = !self.adding;
                    self.issue.clear();
                }
            });
            if previous != self.service {
                self.choose_service();
            }
            if self.adding {
                ui.horizontal(|ui| {
                    ui.add(
                        TextEdit::singleline(&mut self.new_service)
                            .margin(Margin::symmetric(10, 7))
                            .hint_text(RichText::new("Nom du service").color(t.muted)),
                    );
                    if btn(ui, "Ajouter") {
                        self.add_service();
                    }
                });
            }
        }
        let Some(fields) = &mut self.fields else {
            ui.colored_label(t.muted,"Ce fichier utilise des options avancées. Passez en mode Guidé pour modifier ses paramètres sans perdre les commentaires.");
            if btn(ui, "Ouvrir en YAML") {
                self.yaml = true;
            }
            return;
        };
        let mut changed = None;
        ui.push_id(&self.service, |ui| {
            ui.spacing_mut().item_spacing.y = 6.;
            ui.label("Image Docker");
            if ui
                .add(
                    TextEdit::singleline(&mut fields[0])
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(10, 7))
                        .hint_text(RichText::new("Ex. nginx:alpine").color(t.muted)),
                )
                .changed()
            {
                changed = Some(0);
            }
            ui.columns(2, |cols| {
                for (col, i, title, example) in [
                    (0, 1, "Ports publiés", "8080:80"),
                    (1, 2, "Montages", "/source:/data:ro"),
                ] {
                    cols[col].label(title);
                    if cols[col]
                        .add(
                            TextEdit::multiline(&mut fields[i])
                                .desired_width(f32::INFINITY)
                                .desired_rows(2)
                                .margin(Margin::symmetric(10, 7))
                                .hint_text(RichText::new(format!("Ex. {example}")).color(t.muted)),
                        )
                        .changed()
                    {
                        changed = Some(i);
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("Variables d’environnement");
                if btn(
                    ui,
                    if self.reveal {
                        "Masquer"
                    } else {
                        "Afficher les valeurs"
                    },
                ) {
                    self.reveal = !self.reveal;
                }
            });
            if self.reveal
                && ui
                    .add(
                        TextEdit::multiline(&mut fields[3])
                            .desired_width(f32::INFINITY)
                            .desired_rows(3)
                            .margin(Margin::symmetric(10, 7))
                            .hint_text(RichText::new("NOM=valeur").color(t.muted)),
                    )
                    .changed()
            {
                changed = Some(3);
            }
            ui.colored_label(
                t.muted,
                "Saisissez un port, un montage ou une variable par ligne.",
            );
            ui.columns(3, |cols| {
                for (col, i, title, example) in [
                    (0, 4, "CPU (cœurs)", "1.5"),
                    (1, 5, "Mémoire", "512m"),
                    (2, 6, "Redémarrage", "unless-stopped"),
                ] {
                    cols[col].label(title);
                    if cols[col]
                        .add(
                            TextEdit::singleline(&mut fields[i])
                                .desired_width(f32::INFINITY)
                                .margin(Margin::symmetric(10, 7))
                                .hint_text(RichText::new(format!("Ex. {example}")).color(t.muted)),
                        )
                        .changed()
                    {
                        changed = Some(i);
                    }
                }
            });
        });
        if let Some(i) = changed {
            self.update_field(i);
        }
    }

    fn source_ui(&mut self, ui: &mut Ui, t: Theme) {
        ui.colored_label(t.muted,"La source peut contenir des secrets. Vérifiez les chemins et les montages avant le déploiement.");
        let phone = ui.ctx().content_rect().width() < 900.0;
        let theme = CodeTheme::from_style(ui.style());
        let mut layout = |ui: &Ui, buf: &dyn TextBuffer, width: f32| {
            let mut job = highlight(ui.ctx(), ui.style(), &theme, buf.as_str(), "yaml");
            job.wrap.max_width = width;
            if phone {
                job.wrap.break_anywhere = true;
            }
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let source = &mut self.contents[self.index];
        let use_color = source.len() <= 256 * 1024;
        let jump = self.jump_line.take().and_then(|line| {
            let mut rows = source.split_inclusive('\n');
            let first = rows
                .by_ref()
                .take(line.saturating_sub(1))
                .map(|r| r.chars().count())
                .sum::<usize>();
            let last = first + rows.next()?.trim_end().chars().count();
            Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(first),
                egui::text::CCursor::new(last),
            ))
        });
        let mut editor = TextEdit::multiline(source)
            .code_editor()
            .margin(Margin::symmetric(10, 8))
            .desired_rows(if phone { 10 } else { 17 })
            .desired_width(f32::INFINITY)
            .id_salt("yaml");
        if use_color {
            editor = editor.layouter(&mut layout);
        }
        let changed = if let Some(selection) = jump {
            let mut output = editor.show(ui);
            let caret = output
                .galley
                .pos_from_cursor(selection.secondary)
                .translate(output.galley_pos.to_vec2());
            output.state.cursor.set_char_range(Some(selection));
            output.state.store(ui.ctx(), output.response.id);
            output.response.request_focus();
            ui.scroll_to_rect(caret.expand(14.), Some(Align::Center));
            output.response.changed()
        } else if phone {
            phone_edit(ui, editor, self.phone_size)
        } else {
            ui.add(editor).changed()
        };
        if changed {
            self.guide.manual();
            self.refresh();
        }
    }

    fn phone_form(&mut self, ui: &mut Ui, t: Theme) {
        if self.parsed.is_some() {
            if !self.services.is_empty() {
                ui.label("Service");
                let mut index = self
                    .services
                    .iter()
                    .position(|v| v == &self.service)
                    .unwrap_or_default();
                if phone_picker(ui, "service", &self.services, &mut index) {
                    self.service.clone_from(&self.services[index]);
                    self.choose_service();
                }
            }
            if btn(
                ui,
                if self.adding {
                    "Annuler l’ajout"
                } else {
                    "+  Ajouter un service"
                },
            ) {
                self.adding = !self.adding;
                self.issue.clear();
            }
            if self.adding {
                phone_edit(
                    ui,
                    TextEdit::singleline(&mut self.new_service)
                        .id_salt("new-service")
                        .hint_text("Nom du service"),
                    self.phone_size,
                );
                if primary(ui, "Ajouter") {
                    self.add_service();
                }
            }
        }
        let Some(fields) = self.fields.as_mut() else {
            ui.colored_label(
                t.muted,
                "Passez en mode Guidé pour préserver les commentaires et les options avancées.",
            );
            if btn(ui, "Ouvrir en YAML") {
                self.yaml = true;
            }
            return;
        };
        let mut changed = None;
        ui.push_id(&self.service, |ui| {
            for (i, (label, hint)) in [
                ("Image Docker", "Ex. nginx:alpine"),
                ("Ports publiés", "Ex. 8080:80"),
                ("Montages", "Ex. /source:/data:ro"),
                ("Variables d’environnement", "NOM=valeur"),
                ("CPU (cœurs)", "Ex. 1.5"),
                ("Mémoire", "Ex. 512m"),
                ("Redémarrage", "Ex. unless-stopped"),
            ]
            .into_iter()
            .enumerate()
            {
                ui.label(label);
                if i == 3 {
                    if btn(
                        ui,
                        if self.reveal {
                            "Masquer les valeurs"
                        } else {
                            "Afficher les valeurs"
                        },
                    ) {
                        self.reveal = !self.reveal;
                    }
                    if !self.reveal {
                        continue;
                    }
                }
                let field = if (1..=3).contains(&i) {
                    TextEdit::multiline(&mut fields[i]).desired_rows(2)
                } else {
                    TextEdit::singleline(&mut fields[i])
                };
                if phone_edit(
                    ui,
                    field
                        .id_salt(KEYS[i])
                        .hint_text(RichText::new(hint).color(t.muted)),
                    self.phone_size,
                ) {
                    changed = Some(i);
                }
                if i == 1 {
                    ui.colored_label(t.muted, "Un port, un montage ou une variable par ligne.");
                }
            }
        });
        if let Some(i) = changed {
            self.update_field(i);
        }
    }

    fn modes(&mut self, ui: &mut Ui) {
        ui.add_enabled_ui(!self.guide.editing(), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 5.;
                let previous = (self.yaml, self.guided);
                if ui
                    .selectable_label(!self.yaml && self.guided, "Guidé")
                    .clicked()
                {
                    self.yaml = false;
                    self.guided = true;
                }
                if ui
                    .selectable_label(!self.yaml && !self.guided, "Rapide")
                    .clicked()
                {
                    self.yaml = false;
                    self.guided = false;
                }
                if ui.selectable_label(self.yaml, "YAML").clicked() {
                    self.yaml = true;
                }
                if previous != (self.yaml, self.guided) {
                    self.adding = false;
                    self.reveal = false;
                    self.guide.reset();
                    self.refresh();
                }
            });
        });
    }

    fn phone_ui(&mut self, ui: &mut Ui, t: Theme, state: &Session) -> (bool, Option<Op>) {
        let size = ui.ctx().content_rect().size();
        ui.set_width((size.x - 44.).clamp(160., 680.));
        ui.set_max_height((size.y - 46.).max(80.));
        ui.spacing_mut().interact_size.y = 44.;
        ui.spacing_mut().button_padding = vec2(7., 8.);
        ui.spacing_mut().item_spacing = vec2(6., 8.);
        ui.spacing_mut().scroll = egui::style::ScrollStyle::thin();
        ui.style_mut().wrap_mode = Some(TextWrapMode::Wrap);
        let mut action = None;
        let mut cancel = false;
        // Keep only the action bar fixed. Everything else, including long paths
        // and the YAML editor, scrolls in the same viewport above the keyboard.
        let body = ScrollArea::vertical()
            .id_salt((
                self.token,
                "compose-body",
                self.guide.editing(),
                self.yaml,
                self.guided,
            ))
            .animated(self.phone_size == size)
            .max_height((size.y - 102.).clamp(28., 840.))
            .min_scrolled_height(20.)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if self.fresh {
                    heading(ui, "Nouveau projet Compose");
                } else {
                    ui.horizontal_wrapped(|ui| {
                        heading(ui, &self.name);
                        if !self.contents.is_empty()
                            && !self.dirty()
                            && !self.guide.editing()
                            && btn(ui, "Vérifier les images")
                        {
                            action = Some("checkProject");
                        }
                        if !self.fresh
                            && !self.contents.is_empty()
                            && !self.dirty()
                            && !self.guide.editing()
                            && btn(ui, "Migrer")
                        {
                            action = Some("migrateProject");
                        }
                    });
                }
                if self.contents.is_empty() {
                    if state.pending.contains_key("composeRead") {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Lecture des fichiers…");
                        });
                    } else {
                        ui.colored_label(
                            Theme::new(ui.visuals().dark_mode).danger(),
                            state.errors.get("composeRead").unwrap_or(&self.issue),
                        );
                    }
                    return;
                }
                if self.fresh {
                    ui.label("Nom du projet");
                    phone_edit(
                        ui,
                        TextEdit::singleline(&mut self.name)
                            .id_salt("project-name")
                            .char_limit(128)
                            .hint_text(RichText::new("Ex. mon-projet").color(t.muted)),
                        self.phone_size,
                    );
                    if !self.name.is_empty() && !project_name(&self.name) {
                        ui.colored_label(
                            Theme::new(ui.visuals().dark_mode).danger(),
                            "Utilisez des minuscules, chiffres, tirets ou _.",
                        );
                    }
                    ui.label(
                        RichText::new(format!(
                            "/opt/dockpilot/projects/{}/compose.yaml",
                            if self.name.is_empty() {
                                "…"
                            } else {
                                &self.name
                            }
                        ))
                        .monospace()
                        .small()
                        .color(t.muted),
                    );
                } else {
                    if self.files.len() > 1 {
                        ui.label("Fichier Compose");
                        if ui
                            .add_enabled_ui(!self.guide.editing(), |ui| {
                                phone_picker(ui, "source-file", &self.files, &mut self.index)
                            })
                            .inner
                        {
                            self.guide.reset();
                            self.refresh();
                        }
                    }
                    ui.label(
                        RichText::new(&self.files[self.index])
                            .monospace()
                            .small()
                            .color(t.muted),
                    );
                }
                self.modes(ui);
                if self.dirty() {
                    ui.colored_label(t.muted, "Modifications non déployées");
                }
                ui.separator();
                ui.push_id((self.token, self.index), |ui| {
                    if self.yaml {
                        self.source_ui(ui, t);
                    } else if self.guided {
                        self.guided_ui(ui, t, true);
                    } else {
                        self.phone_form(ui, t);
                    }
                });
                if !self.fresh && !self.guide.editing() {
                    ui.separator();
                    ui.collapsing("Maintenance du projet", |ui| {
                        if btn(ui, "Tout actualiser et déployer") {
                            action = Some("update");
                        }
                        let dirty = self.dirty();
                        if dirty {
                            ui.colored_label(
                                t.muted,
                                "Déployez ou annulez les modifications avant ces opérations.",
                            );
                        }
                        ui.add_enabled_ui(!dirty, |ui| {
                            if btn(ui, "Restaurer") {
                                action = Some("restore");
                            }
                            if btn(ui, "Retirer") {
                                action = Some("down");
                            }
                            if colored(ui, "Purger", RED) {
                                action = Some("purge");
                            }
                        });
                    });
                }
                if !self.issue.is_empty() {
                    ui.colored_label(Theme::new(ui.visuals().dark_mode).danger(), &self.issue);
                } else if let Some(error) = state.errors.get("composeApply") {
                    ui.colored_label(Theme::new(ui.visuals().dark_mode).danger(), error);
                }
            });
        if self.contents.is_empty() {
            cancel = btn(ui, "Fermer");
        } else if state.pending.contains_key("composeApply") {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Opération en cours…");
            });
        } else {
            ui.columns(3, |cols| {
                let valid =
                    project_name(&self.name) && self.issue.is_empty() && !self.guide.editing();
                for (i, title) in ["Annuler", "Valider", "Déployer"].into_iter().enumerate() {
                    let mut button = Button::new(title);
                    if i == 2 {
                        button = Button::new(RichText::new(title).color(WHITE)).fill(BLUE);
                    }
                    let width = cols[i].available_width();
                    if cols[i]
                        .add_enabled_ui(i == 0 || valid, |ui| {
                            ui.add_sized([width, 44.], button).clicked()
                        })
                        .inner
                    {
                        match i {
                            0 => cancel = true,
                            1 => action = Some("validate"),
                            _ => action = Some("deploy"),
                        }
                    }
                }
            });
        }
        // A centered modal may still use the previous frame's height just
        // after the keyboard appears. Recheck the focused field once settled.
        if self.phone_size != size && !ui.ctx().content_rect().contains_rect(body.inner_rect) {
            ui.ctx().request_repaint();
        } else {
            self.phone_size = size;
        }
        (cancel, action)
    }
}

// TextEdit scrolls when the caret moves. An IME resize can hide a stationary
// caret too, so reveal it once on resize without fighting subsequent drags.
pub(super) fn phone_edit(ui: &mut Ui, editor: TextEdit<'_>, previous: Vec2) -> bool {
    let output = editor
        .desired_width(f32::INFINITY)
        .margin(Margin::symmetric(10, 13))
        .show(ui);
    if output.response.has_focus()
        && previous != ui.ctx().content_rect().size()
        && ui.clip_rect().is_positive()
        && let Some(cursor) = output.cursor_range
    {
        let caret = output
            .galley
            .pos_from_cursor(cursor.primary)
            .translate(output.galley_pos.to_vec2());
        ui.scroll_to_rect(caret.expand(10.), Some(Align::Center));
    }
    output.response.changed()
}

fn phone_picker(ui: &mut Ui, id: &str, items: &[String], index: &mut usize) -> bool {
    let previous = *index;
    let width = ui.available_width();
    let title = |i: usize| {
        format!(
            "{}  ·  {}",
            i + 1,
            items[i].rsplit('/').next().unwrap_or_default()
        )
    };
    ComboBox::from_id_salt(id)
        .width(width)
        .truncate()
        .height((ui.ctx().content_rect().height() * 0.45).clamp(60., 285.))
        .selected_text(title(previous))
        .show_ui(ui, |ui| {
            ui.set_max_width((width - 20.).max(60.));
            for i in 0..items.len() {
                if ui
                    .add(Button::selectable(*index == i, title(i)).wrap())
                    .clicked()
                {
                    *index = i;
                }
            }
        });
    *index != previous
}

impl Pilot {
    pub(super) fn open_editor(&mut self, project: Option<&V>) {
        self.close_service();
        self.state.errors.remove("composeRead");
        self.state.errors.remove("composeApply");
        self.state.pending.remove("composeRead");
        self.state.editor = Some(Editor::new(project));
        if let Some(p) = project {
            self.call("composeRead", json!({"name":p["name"],"files":p["files"]}));
        }
    }

    fn compose_action(&mut self, e: &mut Editor, action: &str) {
        let mut payload = json!({"name":e.name,"files":e.files,"contents":e.contents,
            "originals":e.originals,"action":action});
        e.validating = action == "validate";
        if e.validating {
            self.call("composeApply", payload);
            return;
        }
        let (verb, description) = match action {
            "purge" => (
                "Purger",
                "Les conteneurs, les réseaux du projet et ses volumes locaux identifiés et inutilisés seront supprimés définitivement. Les fichiers, les volumes externes et ceux encore utilisés seront conservés.",
            ),
            "down" => (
                "Retirer",
                "Les conteneurs et réseaux propres au projet seront supprimés. Les volumes et les fichiers resteront sur le serveur.",
            ),
            "restore" => (
                "Restaurer",
                "La version précédente des fichiers Compose sera déployée. Les données des volumes ne seront pas restaurées.",
            ),
            "update" => (
                "Tout actualiser et déployer",
                "DockPilot arrêtera le projet pendant la copie des volumes locaux et des dossiers accessibles en écriture. Compose appliquera aussi vos modifications et téléchargera les images. Prévoyez assez d’espace sur le serveur et une sauvegarde séparée des données externes.",
            ),
            _ => (
                "Déployer",
                "Le déploiement peut recréer les services et interrompre leurs connexions. Vérifiez les chemins et les montages.",
            ),
        };
        let danger = matches!(action, "purge" | "down");
        if action == "purge" {
            payload["confirm"] = json!(e.name);
        }
        self.ask(
            &format!("{verb} {} ?", e.name),
            description,
            verb,
            "composeApply",
            payload,
            danger,
        );
        if let Some(q) = &mut self.state.confirm {
            let impacted: Vec<_> = arr(&self.state.inv["containers"])
                .iter()
                .filter(|c| c["project"] == e.name)
                .map(|c| s(&c["name"]))
                .collect();
            let names = impacted
                .iter()
                .take(8)
                .copied()
                .collect::<Vec<_>>()
                .join(", ");
            if !impacted.is_empty() {
                let _ = write!(
                    q.description,
                    "\n\n{} conteneur(s) du projet susceptibles d’être interrompus · {}{}",
                    impacted.len(),
                    names,
                    if impacted.len() > 8 { "…" } else { "" }
                );
            }
            if action == "update" {
                q.description.push_str("\nCopie à froid des montages locaux éligibles. Hors copie · bases externes, volumes en lecture seule, fichiers non montés, données temporaires.");
            } else if action != "validate" {
                q.description.push_str("\nAucune nouvelle copie automatique des données pour cette commande. Vérifiez votre sauvegarde avant de poursuivre.");
            }
            if action == "purge" {
                q.check = e.name.clone();
            }
            if action == "update"
                && arr(&self.state.inv["containers"])
                    .iter()
                    .any(|c| c["project"] == e.name && migration::needs_migration(c))
            {
                q.description.push_str("\n\nAttention, un tag flottant Immich peut changer de version majeure. Préférez « Migrer » pour choisir la version, vérifier les prérequis et coordonner les services.");
                q.check = e.name.clone();
            }
            if matches!(action, "deploy" | "update") {
                let (summary, diff) = e.changes();
                if !summary.is_empty() {
                    q.description.push_str("\n\n");
                    q.description.push_str(summary.trim_end());
                }
                q.changes = diff;
            }
        }
    }

    pub(super) fn editor_ui(&mut self, ctx: &Context, t: Theme) {
        let Some(mut e) = self.state.editor.take() else {
            return;
        };
        let mut cancel = false;
        let mut action = None;
        let blocked = self.busy() || self.state.confirm.is_some();
        let phone = ctx.content_rect().width() < 900.0 || ctx.content_rect().height() < 650.;
        let modal = Modal::new(Id::new("compose-editor"))
            .frame(if phone {
                t.panel().inner_margin(12)
            } else {
                t.panel()
            })
            .show(ctx, |ui| {
                if phone {
                    (cancel, action) = ui
                        .add_enabled_ui(!blocked, |ui| e.phone_ui(ui, t, &self.state))
                        .inner;
                    return;
                }
                ui.set_width(740.);
                let title = if e.fresh {
                    "Nouveau projet Compose"
                } else {
                    &e.name
                };
                heading(ui, title);
                if e.contents.is_empty() {
                    if self.state.pending.contains_key("composeRead") {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Lecture des fichiers Compose…");
                        });
                    } else {
                        ui.colored_label(
                            Theme::new(ui.visuals().dark_mode).danger(),
                            self.state.errors.get("composeRead").unwrap_or(&e.issue),
                        );
                    }
                    cancel = btn(ui, "Fermer");
                    return;
                }
                ui.add_enabled_ui(!blocked, |ui| {
                    if e.fresh {
                        ui.horizontal(|ui| {
                            ui.label("Nom du projet");
                            ui.add(
                                TextEdit::singleline(&mut e.name)
                                    .margin(Margin::symmetric(10, 7))
                                    .hint_text(RichText::new("Ex. mon-projet").color(t.muted))
                                    .char_limit(128),
                            );
                            if !e.name.is_empty() && !project_name(&e.name) {
                                ui.colored_label(
                                    Theme::new(ui.visuals().dark_mode).danger(),
                                    "Minuscules, chiffres, tirets ou _",
                                );
                            }
                        });
                        ui.monospace(format!(
                            "/opt/dockpilot/projects/{}/compose.yaml",
                            if e.name.is_empty() { "…" } else { &e.name }
                        ));
                    } else if e.files.len() > 1 {
                        let prev = e.index;
                        ui.add_enabled_ui(!e.guide.editing(), |ui| {
                            ComboBox::from_id_salt("source-file")
                                .width(685.)
                                .truncate()
                                .selected_text(&e.files[e.index])
                                .show_ui(ui, |ui| {
                                    for (i, file) in e.files.iter().enumerate() {
                                        ui.selectable_value(&mut e.index, i, file);
                                    }
                                });
                        });
                        if prev != e.index {
                            e.guide.reset();
                            e.refresh();
                        }
                    } else {
                        ui.monospace(&e.files[0]);
                    }
                    ui.horizontal_wrapped(|ui| {
                        e.modes(ui);
                        if !e.fresh
                            && !e.dirty()
                            && !e.guide.editing()
                            && btn(ui, "Vérifier les images")
                        {
                            action = Some("checkProject");
                        }
                        if !e.fresh
                            && !e.contents.is_empty()
                            && !e.dirty()
                            && !e.guide.editing()
                            && btn(ui, "Migrer")
                        {
                            action = Some("migrateProject");
                        }
                        if e.dirty() {
                            ui.colored_label(t.muted, "Modifications non déployées");
                        }
                    });
                    ui.separator();
                    ui.push_id((e.token, e.index), |ui| {
                        ScrollArea::vertical()
                            .id_salt((e.yaml, e.guided, e.guide.editing()))
                            .max_height((ctx.content_rect().height() - 332.).clamp(240., 520.))
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                if e.yaml {
                                    e.source_ui(ui, t);
                                } else if e.guided {
                                    e.guided_ui(ui, t, false);
                                } else {
                                    e.form_ui(ui, t);
                                }
                            });
                    });
                    if !e.fresh && !e.guide.editing() {
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.colored_label(t.muted, "Maintenance");
                            if btn(ui, "Tout actualiser et déployer") {
                                action = Some("update");
                            }
                            ui.add_enabled_ui(!e.dirty(), |ui| {
                                if btn(ui, "Restaurer") {
                                    action = Some("restore");
                                }
                                if btn(ui, "Retirer") {
                                    action = Some("down");
                                }
                                if colored(ui, "Purger", RED) {
                                    action = Some("purge");
                                }
                            });
                        });
                    }
                    if !e.issue.is_empty() {
                        ui.colored_label(Theme::new(ui.visuals().dark_mode).danger(), &e.issue);
                    } else if let Some(error) = self.state.errors.get("composeApply") {
                        ui.colored_label(Theme::new(ui.visuals().dark_mode).danger(), error);
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        cancel = btn(ui, "Annuler");
                        if self.state.pending.contains_key("composeApply") {
                            ui.spinner();
                            ui.label("Opération en cours…");
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add_enabled_ui(
                                project_name(&e.name) && e.issue.is_empty() && !e.guide.editing(),
                                |ui| {
                                    if primary(ui, "Déployer") {
                                        action = Some("deploy");
                                    }
                                    if btn(ui, "Valider") {
                                        action = Some("validate");
                                    }
                                },
                            );
                        });
                    });
                });
            });
        if !blocked && (cancel || modal.should_close()) {
            if e.dirty() {
                self.ask(
                    "Abandonner les modifications ?",
                    "Les changements non déployés seront perdus.",
                    "Abandonner",
                    "discard",
                    V::Null,
                    true,
                );
            } else {
                self.state.pending.remove("composeRead");
                return;
            }
        } else if action == Some("migrateProject") && !e.dirty() && !e.fresh {
            if self.start_migration(&e.name, &e.service) {
                return;
            }
        } else if action == Some("checkProject") && !e.dirty() && !e.fresh {
            self.go(Page::Containers);
            self.project_updates(&e.name);
            return;
        } else if let Some(action) = action
            && !e.guide.editing()
        {
            self.compose_action(&mut e, action);
        }
        self.state.editor = Some(e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn simple_edits_preserve_unrelated_options_and_other_files() {
        let project = json!({"name":"media","files":["/a.yaml","/b.yaml"]});
        let mut e = Editor::new(Some(&project));
        let base = "services:\n  web:\n    image: nginx\n    environment:\n      SECRET: abc\n    labels:\n      key: keep\n";
        let overlay = "services:\n  db:\n    image: postgres\n";
        e.loaded(json!({"contents":[base,overlay]}));
        assert!(!e.dirty() && !e.reveal);
        assert_eq!(e.fields.as_ref().unwrap()[3], "SECRET=abc");
        e.fields.as_mut().unwrap()[1] = "8080:80".into();
        e.update_field(1);
        let doc = serde_yaml::from_str::<Yaml>(&e.contents[0]).unwrap();
        assert_eq!(doc["services"]["web"]["labels"]["key"], "keep");
        assert_eq!(doc["services"]["web"]["environment"]["SECRET"], "abc");
        assert_eq!(e.contents[1], overlay);
        assert!(!e.changes().0.contains("abc"));
    }
    #[test]
    fn service_creation_rejects_duplicates_and_preserves_advanced_yaml() {
        let mut e = Editor::new(None);
        e.new_service = "web".into();
        e.add_service();
        assert!(!e.issue.is_empty());
        e.new_service = "gateway".into();
        e.add_service();
        assert_eq!(e.services, ["gateway", "web"]);
        e.contents[0].push_str("# source comment\n");
        e.refresh();
        assert!(e.parsed.is_some() && e.fields.is_none() && !e.simple);
        assert!(project_name("media-lab_2") && !project_name("../media"));
    }

    #[test]
    fn phone_form_and_yaml_fit_after_keyboard_resize() {
        let ctx = Context::default();
        visuals::init(&ctx, false);
        let theme = Theme::new(false);
        let state = Session::default();
        let project = json!({"name":"media","files":[format!("/srv/{}/compose.yaml","a".repeat(90)),"/srv/override.yml"]});
        let mut editor = Editor::new(Some(&project));
        editor.loaded(json!({"contents":[EXAMPLE,EXAMPLE]}));
        editor.adding = true;
        editor.reveal = true;
        for size in [
            vec2(320., 620.),
            vec2(320., 180.),
            vec2(390., 844.),
            vec2(520., 270.),
        ] {
            for yaml in [false, true] {
                editor.yaml = yaml;
                let viewport = Rect::from_min_size(Pos2::ZERO, size);
                let mut bounds = Rect::NOTHING;
                for _ in 0..3 {
                    let _ = ctx.run(
                        RawInput {
                            screen_rect: Some(viewport),
                            ..Default::default()
                        },
                        |ctx| {
                            let modal = Modal::new(Id::new("compose-editor"))
                                .frame(theme.panel().inner_margin(12))
                                .show(ctx, |ui| editor.phone_ui(ui, theme, &state));
                            bounds = modal.response.rect;
                        },
                    );
                }
                assert!(viewport.contains_rect(bounds), "{size:?} {bounds:?}");
            }
        }
    }
}
