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
    issue: String,
    service: String,
    services: Vec<String>,
    parsed: Option<Yaml>,
    fields: Option<[String; 7]>,
    reveal: bool,
    adding: bool,
    new_service: String,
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
            issue: String::new(),
            service: String::new(),
            services: vec![],
            parsed: None,
            fields: None,
            adding: false,
            reveal: false,
            new_service: String::new(),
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
        if self.fresh {
            !self.name.is_empty() || self.contents[0] != EXAMPLE
        } else {
            !self.contents.is_empty() && self.contents != self.originals
        }
    }

    fn refresh(&mut self) {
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
                    "YAML invalide, ligne {}.",
                    e.location().map_or(1, |p| p.line())
                );
                return;
            }
        };
        // A structural YAML round-trip cannot retain comments, aliases or tags.
        // Leave these documents intact for the source editor.
        if source.contains('#')
            || source
                .split_whitespace()
                .any(|w| w.starts_with(['&', '*', '!']) || w == "<<:")
        {
            return;
        }
        let Some(services) = doc.get("services").and_then(Yaml::as_mapping) else {
            return;
        };
        self.services = services
            .keys()
            .filter_map(|k| k.as_str().map(String::from))
            .collect();
        if !self.services.contains(&self.service) {
            self.service = self.services.first().cloned().unwrap_or_default();
        }
        self.parsed = Some(doc);
        self.choose_service();
    }

    fn choose_service(&mut self) {
        self.reveal = false;
        self.fields = self
            .parsed
            .as_ref()
            .and_then(|d| simple_fields(&d["services"][self.service.as_str()]));
    }

    fn write_doc(&mut self) {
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
        if let Some(doc) = &mut self.parsed {
            doc["services"][name]["image"] = Yaml::String("nginx:alpine".into());
            self.service = name.into();
            self.new_service.clear();
            self.adding = false;
            self.write_doc();
            self.refresh();
        }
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
            ui.colored_label(t.muted,"Pour préserver les commentaires et les options avancées, modifiez directement le YAML.");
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
        let theme = CodeTheme::from_style(ui.style());
        let mut layout = |ui: &Ui, buf: &dyn TextBuffer, width: f32| {
            let mut job = highlight(ui.ctx(), ui.style(), &theme, buf.as_str(), "yaml");
            job.wrap.max_width = width;
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let source = &mut self.contents[self.index];
        let use_color = source.len() <= 256 * 1024;
        let mut editor = TextEdit::multiline(source)
            .code_editor()
            .margin(Margin::symmetric(10, 8))
            .desired_rows(17)
            .desired_width(f32::INFINITY)
            .id_salt("yaml");
        if use_color {
            editor = editor.layouter(&mut layout);
        }
        if ui.add(editor).changed() {
            self.refresh();
        }
    }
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
                "Actualiser",
                "Les images seront téléchargées avant le déploiement. La recréation de services peut interrompre leurs connexions.",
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
            if action == "purge" {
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
        let modal = Modal::new(Id::new("compose-editor"))
            .frame(t.panel())
            .show(ctx, |ui| {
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
                            RED,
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
                                ui.colored_label(RED, "Minuscules, chiffres, tirets ou _");
                            }
                        });
                        ui.monospace(format!(
                            "/opt/dockpilot/projects/{}/compose.yaml",
                            if e.name.is_empty() { "…" } else { &e.name }
                        ));
                    } else if e.files.len() > 1 {
                        let prev = e.index;
                        ComboBox::from_id_salt("source-file")
                            .width(685.)
                            .selected_text(&e.files[e.index])
                            .show_ui(ui, |ui| {
                                for (i, file) in e.files.iter().enumerate() {
                                    ui.selectable_value(&mut e.index, i, file);
                                }
                            });
                        if prev != e.index {
                            e.refresh();
                        }
                    } else {
                        ui.monospace(&e.files[0]);
                    }
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut e.yaml, false, "Formulaire");
                        ui.selectable_value(&mut e.yaml, true, "YAML");
                        if e.dirty() {
                            ui.colored_label(t.muted, "Modifications non déployées");
                        }
                    });
                    ui.separator();
                    ui.push_id((e.token, e.index), |ui| {
                        ScrollArea::vertical()
                            .id_salt(e.yaml)
                            .max_height((ctx.content_rect().height() - 332.).clamp(240., 520.))
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                if e.yaml {
                                    e.source_ui(ui, t);
                                } else {
                                    e.form_ui(ui, t);
                                }
                            });
                    });
                    if !e.fresh {
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.colored_label(t.muted, "Maintenance");
                            if btn(ui, "Actualiser les images") {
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
                        ui.colored_label(RED, &e.issue);
                    } else if let Some(error) = self.state.errors.get("composeApply") {
                        ui.colored_label(RED, error);
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        cancel = btn(ui, "Annuler");
                        if self.state.pending.contains_key("composeApply") {
                            ui.spinner();
                            ui.label("Opération en cours…");
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add_enabled_ui(project_name(&e.name) && e.issue.is_empty(), |ui| {
                                if primary(ui, "Déployer") {
                                    action = Some("deploy");
                                }
                                if btn(ui, "Valider") {
                                    action = Some("validate");
                                }
                            });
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
        } else if let Some(action) = action {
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
        assert_eq!(e.services, ["web", "gateway"]);
        e.contents[0].push_str("# source comment\n");
        e.refresh();
        assert!(e.parsed.is_none() && e.fields.is_none());
        assert!(project_name("media-lab_2") && !project_name("../media"));
    }
}
