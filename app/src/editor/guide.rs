use super::params::{self, Catalog, PRESETS, Parameter};
use super::source;
use super::*;

#[derive(Default)]
pub(super) struct Guide {
    catalog: Option<Catalog>,
    query: String,
    category: Option<&'static str>,
    filter: Filter,
    general: bool,
    edit: Option<Draft>,
    limit: usize,
    error: Option<&'static str>,
    field_id: u64,
    // Only keep snapshots in memory during the lifetime of this modal.
    history: VecDeque<(usize, String)>,
}

#[derive(Default, Debug, PartialEq, Clone, Copy)]
enum Filter {
    #[default]
    All,
    Variables,
    Advice,
    Sensitive,
}

#[derive(Default)]
struct Draft {
    row: Option<usize>,
    preset: usize,
    name: String,
    value: String,
    reveal: bool,
}

impl Draft {
    fn modified(&self, catalog: &Catalog, doc: &Yaml) -> bool {
        self.row
            .map_or(!self.name.is_empty() || !self.value.is_empty(), |i| {
                catalog.params[i]
                    .initial(doc)
                    .is_some_and(|v| v != self.value)
            })
    }
}

enum Action {
    Open(usize),
    Add,
    Back,
    Apply,
    Source,
    Undo,
}

impl Guide {
    pub fn invalidate(&mut self) {
        self.catalog = None;
        self.edit = None;
        self.error = None;
    }

    pub fn reset(&mut self) {
        self.invalidate();
        self.general = false;
        self.query.clear();
        self.category = None;
        self.filter = Filter::All;
        self.limit = 40;
    }

    pub fn editing(&self) -> bool {
        self.edit.is_some()
    }

    pub fn modified(&self, doc: Option<&Yaml>) -> bool {
        matches!((&self.edit,&self.catalog, doc), (Some(draft),Some(catalog),Some(doc)) if draft.modified(catalog,doc))
    }

    pub fn manual(&mut self) {
        self.history.clear();
        self.invalidate();
    }

    fn remember(&mut self, file: usize, before: String) {
        self.history.push_back((file, before));
        while self.history.len() > 16
            || self.history.iter().map(|(_, s)| s.len()).sum::<usize>() > 4 * 1024 * 1024
        {
            self.history.pop_front();
        }
    }

    fn filter_ui(&mut self, ui: &mut Ui, phone: bool, size: Vec2) {
        let catalog = self.catalog.as_ref().unwrap();
        let advice = catalog.params.iter().filter(|p| p.advice.is_some()).count();
        let field = TextEdit::singleline(&mut self.query)
            .hint_text("Rechercher un réglage ou une clé")
            .id_salt("setting-filter")
            .char_limit(90);
        let changed = if phone {
            phone_edit(ui, field, size)
        } else {
            ui.add(
                field
                    .margin(Margin::symmetric(10, 8))
                    .desired_width(f32::INFINITY),
            )
            .changed()
        };
        if changed {
            self.limit = 40;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4., 4.);
            ui.spacing_mut().button_padding = vec2(6., 5.);
            ui.spacing_mut().interact_size.y = if phone { 36. } else { 30. };
            if ui
                .selectable_label(
                    self.filter == Filter::All && self.category.is_none(),
                    format!("Tous · {}", catalog.params.len()),
                )
                .clicked()
            {
                self.filter = Filter::All;
                self.category = None;
                self.query.clear();
                self.limit = 40;
            }
            if ui
                .selectable_label(self.filter == Filter::Variables, "Variables")
                .clicked()
            {
                self.filter = Filter::Variables;
                self.category = None;
            }
            ComboBox::from_id_salt("category")
                .width(if phone { 84. } else { 136. })
                .truncate()
                .selected_text(if self.filter == Filter::Sensitive {
                    "Sensibles"
                } else {
                    self.category.unwrap_or("Catégorie")
                })
                .show_ui(ui, |ui| {
                    for &category in &catalog.categories {
                        if ui
                            .selectable_label(self.category == Some(category), category)
                            .clicked()
                        {
                            self.category = Some(category);
                            self.filter = Filter::All;
                        }
                    }
                    if ui
                        .selectable_label(self.filter == Filter::Sensitive, "Sensibles")
                        .clicked()
                    {
                        self.category = None;
                        self.filter = Filter::Sensitive;
                    }
                });
            if advice > 0
                && ui
                    .selectable_label(
                        self.filter == Filter::Advice,
                        format!("Conseils · {advice}"),
                    )
                    .clicked()
            {
                self.filter = Filter::Advice;
                self.category = None;
            }
        });
    }

    fn list_ui(&mut self, ui: &mut Ui, t: Theme, phone: bool, size: Vec2) -> Option<Action> {
        let mut action = None;
        self.filter_ui(ui, phone, size);
        let catalog = self.catalog.as_ref()?;
        let query = params::fold(&self.query);
        let mut count = 0;
        let mut visible = Vec::new();
        for (i, p) in catalog.params.iter().enumerate() {
            if self.category.is_some_and(|c| p.hint.category != c)
                || !p.matches(&query)
                || !match self.filter {
                    Filter::All => true,
                    Filter::Advice => p.advice.is_some(),
                    Filter::Variables => {
                        p.name.starts_with("environment.") || !p.variables.is_empty()
                    }
                    Filter::Sensitive => p.hint.sensitive,
                }
            {
                continue;
            }
            count += 1;
            if count > self.limit.max(40) {
                continue;
            }
            visible.push((i, p));
        }
        let mut render = |ui: &mut Ui, i: usize, p: &Parameter| {
            if ui.push_id(i, |ui| parameter_card(ui, t, p)).inner {
                action = Some(Action::Open(i));
            }
        };
        if ui.available_width() >= 620. {
            for pair in visible.chunks(2) {
                ui.columns(2, |cols| {
                    for (col, &(i, p)) in cols.iter_mut().zip(pair) {
                        render(col, i, p);
                    }
                });
            }
        } else {
            for (i, p) in visible {
                render(ui, i, p);
            }
        }
        if count == 0 {
            ui.label("Aucun paramètre dans cette sélection.");
            if btn(ui, "Effacer les filtres") {
                self.query.clear();
                self.category = None;
                self.filter = Filter::All;
            }
        } else if count > self.limit.max(40) && btn(ui, "Afficher 40 paramètres de plus") {
            self.limit = self.limit.max(40) + 40;
        }
        if catalog.truncated {
            ui.colored_label(
                t.muted,
                "Index limité pour préserver la mémoire. Le YAML affiche le fichier complet.",
            );
        }
        action
    }

    fn apply(&self, input: &str, doc: &Yaml, service: &str) -> Result<String, &'static str> {
        let draft = self.edit.as_ref().ok_or("Sélectionnez un réglage.")?;
        let catalog = self.catalog.as_ref().ok_or("Relisez les paramètres.")?;
        if let Some(i) = draft.row {
            let param = &catalog.params[i];
            let value = param.replacement(doc, &draft.value)?;
            catalog
                .source
                .replace(input, doc, &param.path, value)
                .ok_or("Modification ambiguë. La source est inchangée. Utilisez le YAML.")
        } else {
            params::add(
                &catalog.source,
                input,
                doc,
                service,
                PRESETS[draft.preset].0,
                draft.name.trim(),
                &draft.value,
            )
        }
    }
}

fn parameter_card(ui: &mut Ui, t: Theme, p: &Parameter) -> bool {
    let width = ui.available_width();
    let mut frame = Frame::new()
        .inner_margin(Margin::symmetric(12, 9))
        .corner_radius(10)
        .stroke((1., t.line))
        .fill(t.bg)
        .begin(ui);
    let content = &mut frame.content_ui;
    content.set_width((width - 26.).max(40.));
    content.spacing_mut().item_spacing.y = 4.;
    content.style_mut().interaction.selectable_labels = false;
    let header = content
        .allocate_space(vec2(content.available_width(), 21.))
        .1;
    let (glyph, tint) = if p.hint.sensitive {
        ("LockKeyhole", t.primary)
    } else if p.advice.is_some() {
        ("AlertCircle", t.primary)
    } else {
        match p.hint.category {
            "Réseau" => ("Network", t.primary),
            "Stockage" => ("HardDrive", t.primary),
            "Service" => ("Box", t.primary),
            "Accès" => ("ShieldCheck", t.primary),
            "Ressources" => ("Cpu", t.primary),
            _ => ("Settings2", t.primary),
        }
    };
    icon(
        content,
        glyph,
        header.left_center() + vec2(8., 0.),
        16.,
        tint,
    );
    ellipsis(
        content,
        header.left_center() + vec2(24., 0.),
        header.width() - 45.,
        &p.hint.title,
        14.,
        t.text,
        true,
    );
    icon(
        content,
        "ChevronRight",
        header.right_center() - vec2(7., 0.),
        15.,
        t.muted,
    );
    let info = if let Some(v) = &p.preview {
        format!("{}  ·  {}", p.name, v)
    } else {
        p.name.clone()
    };
    content.add(Label::new(RichText::new(info).monospace().size(12.).color(t.primary)).truncate());
    if let Some(advice) = p.advice {
        content.label(RichText::new(advice).small().color(t.body));
    } else if p.hint.inferred {
        content.label(RichText::new("Suggestion locale").small().color(t.muted));
    }
    let resp = frame
        .allocate_space(ui)
        .interact(Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if resp.hovered() {
        frame.frame.fill = t.soft;
    }
    frame.paint(ui);
    resp.clicked()
}

fn draft_ui(
    ui: &mut Ui,
    t: Theme,
    phone: bool,
    size: Vec2,
    draft: &mut Draft,
    catalog: &Catalog,
    doc: &Yaml,
) -> Option<Action> {
    let mut action = None;
    let changed = draft.modified(catalog, doc);
    if btn(
        ui,
        if changed {
            "Annuler la modification"
        } else {
            "Retour aux paramètres"
        },
    ) {
        action = Some(Action::Back);
    }
    let mut editable = true;
    let mut masked = false;
    let mut boolean = false;
    let restart;
    let mut hint = "";
    if let Some(i) = draft.row {
        let p = &catalog.params[i];
        heading(ui, &p.hint.title);
        ui.label(RichText::new(&p.name).monospace().color(t.primary));
        ui.label(&p.hint.help);
        let mut info = p.hint.category.to_owned();
        if let Some(line) = p.line {
            let _ = write!(info, "  ·  Ligne {line}");
        }
        if p.hint.inferred {
            info.push_str("  ·  Suggestion locale à vérifier");
        }
        ui.colored_label(t.muted, info);
        if p.hint.sensitive {
            ui.colored_label(t.primary, "Paramètre potentiellement sensible");
        }
        if let Some(advice) = p.advice {
            ui.label(advice);
        }
        if !p.variables.is_empty() {
            ui.label(format!(
                "Variables utilisées  ·  {}",
                p.variables.join(", ")
            ));
        }
        ui.separator();
        editable = p.editable;
        masked = p.masked;
        boolean = source::at(doc, &p.path).is_some_and(Yaml::is_bool) && !masked;
        restart = p.name == "restart";
    } else {
        heading(ui, "Ajouter un paramètre");
        let previous = draft.preset;
        ComboBox::from_id_salt("preset")
            .width(ui.available_width())
            .selected_text(PRESETS[draft.preset].1)
            .show_ui(ui, |ui| {
                for (i, (_, label, _)) in PRESETS.iter().enumerate() {
                    ui.selectable_value(&mut draft.preset, i, *label);
                }
            });
        if draft.preset != previous {
            draft.reveal = false;
            draft.name.clear();
            draft.value.clear();
        }
        let (key, _, example) = PRESETS[draft.preset];
        hint = example;
        if key == "environment" {
            masked = true;
            let name = TextEdit::singleline(&mut draft.name)
                .id_salt("variable-name")
                .hint_text("Ex. POSTGRES_DB")
                .char_limit(128);
            if phone {
                phone_edit(ui, name, size);
            } else {
                ui.add(name.desired_width(f32::INFINITY).margin(8));
            }
        }
        let description = if key == "environment" && params::env_name(draft.name.trim()) {
            assistant::describe(&[key, draft.name.trim()])
        } else {
            assistant::describe(&[key])
        };
        ui.label(RichText::new(description.title).font(font(14., true)));
        ui.label(description.help);
        if description.inferred {
            ui.small("Suggestion locale à vérifier");
        }
        restart = key == "restart";
    }
    if editable {
        if boolean {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut draft.value, "true".into(), "Oui");
                ui.selectable_value(&mut draft.value, "false".into(), "Non");
            });
        } else {
            if restart {
                ui.horizontal_wrapped(|ui| {
                    for (key, label) in [
                        ("no", "Jamais"),
                        ("always", "Toujours"),
                        ("unless-stopped", "Sauf arrêt manuel"),
                        ("on-failure", "Sur erreur"),
                    ] {
                        ui.selectable_value(&mut draft.value, key.to_owned(), label);
                    }
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("Valeur");
                if masked {
                    ui.checkbox(&mut draft.reveal, "Afficher");
                }
            });
            let field = TextEdit::singleline(&mut draft.value)
                .password(masked && !draft.reveal)
                .id_salt(("value", draft.row, draft.preset))
                .hint_text(hint);
            if phone {
                phone_edit(ui, field, size);
            } else {
                ui.add(field.desired_width(f32::INFINITY).margin(8));
            }
        }
        if primary(ui, "Appliquer au brouillon") {
            action = Some(Action::Apply);
        }
        ui.small("Le serveur reste inchangé jusqu’au déploiement.");
    } else {
        ui.label("Ce champ est hérité ou utilise une syntaxe avancée. Modifiez-le dans la source pour garder sa structure.");
    }
    if draft.row.is_some() && !changed && btn(ui, "Voir dans le YAML · valeurs visibles") {
        action = Some(Action::Source);
    }
    action
}

impl Editor {
    pub(crate) fn conceal(&mut self) {
        self.reveal = false;
        if let Some(draft) = &mut self.guide.edit {
            draft.reveal = false;
        }
        // Keep the draft in memory, but leave the raw source on focus loss.
        if self.yaml {
            self.yaml = false;
            self.guided = true;
        }
    }

    pub(super) fn guided_change(&mut self, after: String) {
        if self.contents[self.index] != after {
            let before = std::mem::replace(&mut self.contents[self.index], after);
            self.guide.remember(self.index, before);
        }
        self.guide.invalidate();
        self.refresh();
    }

    fn guided_action(&mut self, action: Action) {
        self.guide.error = None;
        // A text field's undo history must never cross settings or services.
        self.guide.field_id = self.guide.field_id.wrapping_add(1);
        match action {
            Action::Open(i) => {
                let Some(catalog) = &self.guide.catalog else {
                    return;
                };
                let row = &catalog.params[i];
                let value = self
                    .parsed
                    .as_ref()
                    .and_then(|d| row.initial(d))
                    .unwrap_or_default();
                self.guide.edit = Some(Draft {
                    row: Some(i),
                    value,
                    ..Default::default()
                });
            }
            Action::Add => self.guide.edit = Some(Draft::default()),
            Action::Back => self.guide.edit = None,
            Action::Source => {
                self.jump_line = self
                    .guide
                    .edit
                    .as_ref()
                    .and_then(|draft| draft.row)
                    .and_then(|i| self.guide.catalog.as_ref()?.params.get(i)?.line);
                self.guide.edit = None;
                self.yaml = true;
            }
            Action::Apply => {
                let Some(doc) = &self.parsed else {
                    return;
                };
                match self
                    .guide
                    .apply(&self.contents[self.index], doc, &self.service)
                {
                    Ok(next) => self.guided_change(next),
                    Err(message) => self.guide.error = Some(message),
                }
            }
            Action::Undo => {
                if let Some((index, before)) = self.guide.history.pop_back() {
                    self.index = index;
                    self.contents[index] = before;
                    self.refresh();
                }
            }
        }
    }

    pub(super) fn guided_ui(&mut self, ui: &mut Ui, t: Theme, phone: bool) {
        let mut action = None;
        if self.parsed.is_none() {
            ui.label("Vérifiez la syntaxe du fichier pour retrouver vos paramètres.");
            if btn(ui, "Modifier le YAML") {
                self.yaml = true;
            }
            return;
        }
        if !self.guide.editing() {
            let general = self.services.is_empty() || self.guide.general;
            let current = if general {
                "Projet · réglages globaux"
            } else {
                &self.service
            };
            let mut select = None;
            ui.horizontal(|ui| {
                ComboBox::from_id_salt("guided-service")
                    .width((ui.available_width() - if phone { 91. } else { 160. }).max(60.))
                    .truncate()
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        ui.set_max_width((ui.ctx().content_rect().width() - 90.).clamp(120., 600.));
                        for name in &self.services {
                            if ui
                                .selectable_label(!general && name == &self.service, name)
                                .clicked()
                            {
                                select = Some(name.clone());
                            }
                        }
                        if ui
                            .selectable_label(general, "Projet · réglages globaux")
                            .clicked()
                        {
                            select = Some(String::new());
                        }
                    });
                if ui
                    .button(if phone {
                        "+ Service"
                    } else {
                        "+ Ajouter un service"
                    })
                    .on_hover_text("Ajouter un service")
                    .clicked()
                {
                    self.adding = !self.adding;
                    self.issue.clear();
                }
            });
            if let Some(next) = select {
                self.guide.reset();
                self.guide.general = next.is_empty();
                if !next.is_empty() {
                    self.service = next;
                    self.choose_service();
                }
                self.adding = false;
            }
            if self.adding {
                let edit = TextEdit::singleline(&mut self.new_service)
                    .hint_text("Nom du service")
                    .char_limit(128);
                if phone {
                    phone_edit(ui, edit, self.phone_size);
                } else {
                    ui.add(edit.margin(8));
                }
                ui.horizontal_wrapped(|ui| {
                    if primary(ui, "Ajouter le service") {
                        self.add_service();
                    }
                    if btn(ui, "Annuler l’ajout") {
                        self.adding = false;
                        self.issue.clear();
                    }
                });
            }
        }
        let Some(doc) = &self.parsed else {
            return;
        };
        let service =
            (!self.guide.general && !self.service.is_empty()).then_some(self.service.as_str());
        if self.guide.catalog.is_none() {
            self.guide.catalog = Some(Catalog::new(&self.contents[self.index], doc, service));
        }
        if let Some(draft) = &mut self.guide.edit {
            action = ui
                .push_id(("setting", self.guide.field_id), |ui| {
                    draft_ui(
                        ui,
                        t,
                        phone,
                        self.phone_size,
                        draft,
                        self.guide.catalog.as_ref().unwrap(),
                        doc,
                    )
                })
                .inner;
        } else {
            ui.horizontal_wrapped(|ui| {
                let mark = ui.allocate_space(vec2(18., 18.)).1;
                icon(ui, "Cpu", mark.center(), 18., t.primary);
                ui.label(
                    RichText::new("IA locale")
                        .font(font(14., true))
                        .color(t.primary),
                );
                if !phone {
                    ui.small("Analyse des noms sur cet appareil");
                }
                if service.is_some() && btn(ui, "+ Paramètre") {
                    action = Some(Action::Add);
                }
                if !self.guide.history.is_empty() && btn(ui, "Annuler l’édition") {
                    action = Some(Action::Undo);
                }
            });
            if phone {
                ui.small("Analyse des noms sur cet appareil");
            }
            action = action.or_else(|| self.guide.list_ui(ui, t, phone, self.phone_size));
        }
        if let Some(action) = action {
            self.guided_action(action);
        }
        if let Some(message) = self.guide.error {
            ui.colored_label(Theme::new(ui.visuals().dark_mode).danger(), message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guided_draft_can_be_undone_without_changing_the_other_file() {
        let project = json!({"name":"media","files":["/a.yml","/b.yml"]});
        let mut e = Editor::new(Some(&project));
        let base = "services:\n  api:\n    image: nginx # conserver\n    environment: [TOKEN=do-not-log]\n";
        e.loaded(json!({"contents":[base,EXAMPLE]}));
        e.guide.catalog = Some(Catalog::new(base, e.parsed.as_ref().unwrap(), Some("api")));
        e.guided_action(Action::Open(1));
        assert!(!e.guide.edit.as_ref().unwrap().reveal);
        e.guide.edit.as_mut().unwrap().value = "new=value".into();
        e.guided_action(Action::Apply);
        assert_eq!(e.contents[0], base.replace("do-not-log", "new=value"));
        assert_eq!(e.contents[1], EXAMPLE);
        assert!(e.dirty());
        e.index = 1;
        e.refresh();
        e.guided_action(Action::Undo);
        assert_eq!(e.index, 0);
        assert!(!e.dirty());
        assert_eq!(e.contents[0], base);
        e.contents[0] = "services: []".into();
        e.guided = false;
        e.refresh();
        e.new_service = "api".into();
        e.add_service();
        assert!(!e.issue.is_empty());
    }

    #[test]
    fn phone_touch_opens_the_masked_setting_and_project_scan_is_scoped() {
        let ctx = Context::default();
        let mut app = Pilot::new(&ctx);
        app.state.demo = Some(Default::default());
        app.go(Page::Projects);
        app.call("inventory", json!({}));
        app.process();
        let cloud = arr(&app.state.inv["projects"])
            .iter()
            .find(|p| p["name"] == "cloud")
            .unwrap()
            .clone();
        app.open_editor(Some(&cloud));
        let mut time = 0.;
        let mut frame = |app: &mut Pilot, events| {
            time += 0.05;
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(390., 844.))),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw(ctx),
            );
        };
        let mut click = |app: &mut Pilot, pos| {
            for _ in 0..5 {
                frame(app, vec![]);
            }
            frame(app, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(
                    app,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::default(),
                    }],
                );
            }
        };
        click(&mut app, pos2(138., 570.));
        let editor = app.state.editor.as_mut().unwrap();
        let draft = editor.guide.edit.as_ref().unwrap();
        assert!(!draft.reveal);
        assert!(
            editor.guide.catalog.as_ref().unwrap().params[draft.row.unwrap()]
                .hint
                .sensitive
        );
        editor.guided_action(Action::Back);
        click(&mut app, pos2(146., 47.));
        assert!(app.state.editor.is_none());
        assert!(app.state.page == Page::Containers && app.state.updates.open);
        assert!(app.state.pending.contains_key("checkUpdates"));
    }
}
