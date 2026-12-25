use super::*;

const GUIDE: &str = "https://immich.app/blog/v4-migration";

fn link(ui: &mut Ui, title: &str, url: &str) {
    if ui.link(title).clicked() {
        #[cfg(target_os = "android")]
        let ok = crate::android::open_url(url);
        #[cfg(not(target_os = "android"))]
        let ok = open::that(url).is_ok();
        if !ok {
            ui.ctx().copy_text(url.to_owned());
        }
    }
}

fn caption(ui: &mut Ui, t: Theme, value: &str) {
    ui.label(RichText::new(value).small().color(t.muted));
}

fn mono(ui: &mut Ui, value: &str, color: Color32) {
    ui.add(
        Label::new(RichText::new(value).monospace().small().color(color))
            .wrap()
            .selectable(true),
    );
}

impl Migration {
    fn setup(&mut self, ui: &mut Ui, t: Theme) {
        ui.label("Service à mettre à jour");
        let before = self.index;
        ComboBox::from_id_salt(("migration-service", self.id))
            .selected_text(&self.services[self.index].name)
            .width(ui.available_width())
            .height((ui.ctx().content_rect().height() * 0.4).clamp(64., 300.))
            .truncate()
            .show_ui(ui, |ui| {
                for (i, c) in self.services.iter().enumerate() {
                    ui.selectable_value(&mut self.index, i, &c.name);
                }
            });
        if before != self.index {
            self.target = if self.immich() { "v4.0.1" } else { "" }.into();
            self.intermediate.clear();
            self.completed.clear();
            self.error.clear();
        }
        mono(ui, &self.services[self.index].image, t.muted);
        if self.immich() {
            t.panel().fill(t.soft).inner_margin(12).show(ui,|ui|{
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Immich  ·  Passage à la v4").font(font(15.,true)).color(t.primary));
                ui.label("Le serveur et le service de machine learning présent dans le projet seront mis à jour ensemble. PostgreSQL reste en place.");
                link(ui,"Guide officiel de migration",GUIDE);
            });
        }
        ui.label("Version cible");
        editor::phone_edit(
            ui,
            TextEdit::singleline(&mut self.target)
                .hint_text("Tag exact, par exemple 1.8.2")
                .id_salt("migration-tag"),
            self.size,
        );
        if self.immich() {
            ui.horizontal_wrapped(|ui| {
                for tag in ["v4.0.0", "v4.0.1"] {
                    if ui.selectable_label(self.target == tag, tag).clicked() {
                        self.target = tag.into();
                    }
                }
            });
            caption(
                ui,
                t,
                "La 4.0.1 corrige notamment la mise à jour des plugins.",
            );
        }
        CollapsingHeader::new("Versions intermédiaires").id_salt(("via",self.id))
            .default_open(!self.intermediate.is_empty()).show(ui,|ui| {
                ui.label("Indiquez les tags dans l’ordre, séparés par des virgules. Chaque palier sera contrôlé et confirmé séparément.");
                editor::phone_edit(ui,TextEdit::singleline(&mut self.intermediate).hint_text("Facultatif").id_salt("migration-via"),self.size);
            });
        ui.separator();
        ui.label(
            RichText::new("Procédure de l’éditeur  ·  IA locale")
                .font(font(14., true))
                .color(t.primary),
        );
        caption(
            ui,
            t,
            "Facultatif. Collez les consignes sans secrets. Les notes restent ici et aucune commande du texte ne sera exécutée.",
        );
        editor::phone_edit(
            ui,
            TextEdit::multiline(&mut self.notes)
                .desired_rows(3)
                .id_salt("migration-notes")
                .hint_text("Consignes en français ou en anglais…"),
            self.size,
        );
        #[cfg(target_os = "android")]
        if btn(ui, "Coller les consignes") {
            if let Some(value) = crate::android::paste() {
                self.notes = value;
            } else {
                self.error = "Aucun texte à coller.".into();
            }
        }
        if !self.notes.is_empty() {
            ui.horizontal_wrapped(|ui| {
                if btn(ui, "Effacer les notes") {
                    self.notes.clear();
                }
                caption(
                    ui,
                    t,
                    &format!(
                        "{} lignes sur {} · {} Kio max.",
                        self.notes.lines().count(),
                        advisor::MAX_LINES,
                        advisor::MAX_BYTES / 1024
                    ),
                );
            });
        }
        caption(
            ui,
            t,
            "L’analyse vérifie le projet et les images du registre sans déployer de service.",
        );
    }

    fn changes(&self, ui: &mut Ui, t: Theme) {
        let v = &self.preview;
        let version = s(&v["version"]);
        let target = s(&v["target"]);
        let title = if version.is_empty() {
            format!("Cible · {target}")
        } else {
            format!("{version}  vers  {target}")
        };
        t.panel().inner_margin(12).fill(t.soft).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).color(t.primary).font(font(17., true)));
            for row in arr(&v["images"]) {
                ui.label(RichText::new(s(&row["service"])).font(font(14., true)));
                mono(ui, s(&row["from"]), t.muted);
                mono(ui, s(&row["to"]), t.primary);
            }
            ui.label(match (v["envChanged"] == true, v["yamlChanged"] == true) {
                (true, true) => "Modification de IMMICH_VERSION dans .env et des tags Compose",
                (true, false) => "Modification de IMMICH_VERSION dans .env",
                _ => "Modification des tags dans Compose",
            });
        });
        if self.remaining.len() > 1 {
            caption(
                ui,
                t,
                &format!(
                    "Paliers suivants · {}",
                    self.remaining
                        .iter()
                        .skip(1)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(" puis ")
                ),
            );
        }
        if self.immich() {
            if !s(&v["database"]).is_empty() {
                caption(ui, t, "Base conservée");
                mono(ui, s(&v["database"]), t.muted);
            }
            if v["cache"] == true {
                caption(ui, t, "Montage /cache détecté sur le serveur Immich.");
            }
            ui.horizontal_wrapped(|ui| {
                link(ui, "Guide Immich", GUIDE);
                link(
                    ui,
                    "Notes de version",
                    &format!("https://github.com/immich-app/immich/releases/tag/{target}"),
                );
            });
        }
        for message in arr(&v["warnings"]) {
            ui.label(RichText::new(s(message)).color(if t.dark {
                rgb(0xffd68c)
            } else {
                rgb(0x86520a)
            }));
        }
    }

    fn checklist(&mut self, ui: &mut Ui, t: Theme, after: bool) {
        let steps = self.checks.iter_mut().filter(|c| c.step.after == after);
        let mut total = 0;
        let mut count = 0;
        for check in steps {
            total += 1;
            count += usize::from(check.checked);
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(if after {
                    "Après la migration"
                } else {
                    "Avant la migration"
                })
                .font(font(15., true))
                .color(t.text),
            );
            ui.label(RichText::new(format!("{count} / {total}")).color(t.primary));
        });
        let (_, bar) = ui.allocate_space(vec2(ui.available_width(), 5.));
        ui.painter().rect_filled(bar, 3, t.line);
        if count > 0 {
            let filled =
                Rect::from_min_size(bar.min, vec2(bar.width() * count as f32 / total as f32, 5.));
            ui.painter()
                .rect_filled(filled, 3, if count == total { t.green } else { t.primary });
        }
        if !self.notes.is_empty() {
            caption(
                ui,
                t,
                "L’IA locale regroupe les lignes par sujet. Vérifiez le texte original et respectez l’ordre indiqué par l’éditeur.",
            );
        }
        for (i, check) in self
            .checks
            .iter_mut()
            .enumerate()
            .filter(|(_, c)| c.step.after == after)
        {
            ui.push_id(i, |ui| {
                let step = &check.step;
                let color = if check.checked { t.green } else { t.text };
                ui.checkbox(
                    &mut check.checked,
                    RichText::new(step.title).font(font(14., true)).color(color),
                );
                ui.label(step.detail);
                if !step.lines.is_empty() {
                    ui.collapsing(
                        if step.lines.len() == 1 {
                            format!("Consigne · ligne {}", step.lines[0])
                        } else {
                            format!("Consignes · {} lignes", step.lines.len())
                        },
                        |ui| {
                            for (index, line) in self.notes.lines().enumerate() {
                                if step.lines.contains(&(index + 1)) {
                                    mono(ui, &format!("{}  {line}", index + 1), t.body);
                                }
                            }
                        },
                    );
                }
                ui.separator();
            });
        }
    }

    fn content(&mut self, ui: &mut Ui, t: Theme) {
        if !self.completed.is_empty() {
            ui.colored_label(
                t.green,
                format!("Déployé · {}", self.completed.join(" puis ")),
            );
        }
        match self.phase {
            Phase::Setup => {
                if !self.error.is_empty() {
                    ui.colored_label(if t.dark { rgb(0xffa0ab) } else { RED }, &self.error);
                }
                self.setup(ui, t);
            }
            Phase::Inspecting | Phase::Applying => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if self.applying() {
                        "Migration en cours…"
                    } else {
                        "Vérification du projet et des images…"
                    });
                });
                if self.applying() {
                    self.changes(ui, t);
                    ui.label("Gardez la session ouverte pendant le téléchargement, la sauvegarde de la configuration, le déploiement et le contrôle des services.");
                }
            }
            Phase::Review => {
                self.changes(ui, t);
                ui.separator();
                self.checklist(ui, t, false);
                ui.collapsing("Contrôles prévus après le déploiement", |ui| {
                    for c in self.checks.iter().filter(|c| c.step.after) {
                        ui.label(c.step.detail);
                        for (i, line) in self.notes.lines().enumerate() {
                            if c.step.lines.contains(&(i + 1)) {
                                mono(ui, &format!("{}  {line}", i + 1), t.body);
                            }
                        }
                    }
                });
            }
            Phase::Confirm => {
                self.changes(ui, t);
                ui.label("Seuls les services listés seront recréés. Une interruption est possible. DockPilot sauvegarde la configuration. Les données et migrations de schéma ne sont pas restaurées automatiquement.");
                ui.checkbox(
                    &mut self.backup,
                    "J’ai vérifié mes sauvegardes des données et de la base.",
                );
                ui.label(format!("Saisissez « {} » pour déployer.", self.project));
                editor::phone_edit(
                    ui,
                    TextEdit::singleline(&mut self.confirm)
                        .id_salt("confirm-project")
                        .hint_text("Nom du projet"),
                    self.size,
                );
            }
            Phase::Done => {
                ui.label(&self.result);
                self.checklist(ui, t, true);
                if !self.remaining.is_empty() {
                    caption(
                        ui,
                        t,
                        "Contrôlez le service avant de préparer la version suivante. Fermer arrête la procédure ici.",
                    );
                }
            }
            Phase::Failed => {
                ui.colored_label(if t.dark { rgb(0xffa0ab) } else { RED }, &self.error);
                ui.label("La procédure est interrompue. Vérifiez l’état du projet, ses journaux et la base avant toute nouvelle tentative.");
            }
        }
    }

    fn controls(&mut self, ui: &mut Ui) -> (bool, Option<V>) {
        let mut close = false;
        let mut send = None;
        ui.horizontal_wrapped(|ui| match self.phase {
            Phase::Setup => {
                close = btn(ui, "Fermer");
                if primary(ui, "Préparer le plan") {
                    match self.inspect() {
                        Ok(p) => send = Some(p),
                        Err(e) => {
                            self.error = e.into();
                            self.id = Instant::now();
                        }
                    }
                }
            }
            Phase::Review => {
                if btn(ui, "Retour") {
                    self.phase = Phase::Setup;
                }
                let count = self
                    .checks
                    .iter()
                    .filter(|c| !c.step.after && !c.checked)
                    .count();
                ui.add_enabled_ui(count == 0, |ui| {
                    let title = if count == 0 {
                        "Continuer".into()
                    } else {
                        format!("{count} à vérifier")
                    };
                    if primary(ui, &title) {
                        self.phase = Phase::Confirm;
                    }
                });
            }
            Phase::Confirm => {
                if btn(ui, "Retour") {
                    self.phase = Phase::Review;
                    self.backup = false;
                    self.confirm.clear();
                }
                ui.add_enabled_ui(self.backup && self.confirm == self.project, |ui| {
                    if primary(ui, "Déployer") {
                        send = self.apply();
                    }
                });
            }
            Phase::Done | Phase::Failed => {
                close = btn(ui, "Fermer");
                if self.phase == Phase::Done && !self.remaining.is_empty() {
                    ui.add_enabled_ui(self.ready(true), |ui| {
                        if primary(ui, "Palier suivant") {
                            self.next_stage();
                        }
                    });
                }
            }
            Phase::Inspecting | Phase::Applying => {}
        });
        (close, send)
    }
}

impl Pilot {
    pub(crate) fn migration_ui(&mut self, ctx: &Context, t: Theme) {
        let Some(mut m) = self.state.migration.take() else {
            return;
        };
        if self.state.drawer.is_some() {
            self.close_service();
        }
        let size = ctx.content_rect().size();
        let phone = size.x < 700. || size.y < 660.;
        let demo = self.demo();
        let (close, send) = Modal::new(Id::new("guided-migration"))
            .frame(t.panel().inner_margin(if phone { 12 } else { 20 }))
            .show(ctx, |ui| {
                ui.set_width((size.x - 46.).clamp(160., 630.));
                ui.spacing_mut().item_spacing = vec2(7., 8.);
                ui.style_mut().wrap_mode = Some(TextWrapMode::Wrap);
                if phone {
                    ui.spacing_mut().interact_size.y = 44.;
                    ui.spacing_mut().button_padding = vec2(7., 7.);
                    ui.spacing_mut().scroll = egui::style::ScrollStyle::thin();
                }
                let phase = m.phase;
                let id = (m.id, phase, m.completed.len(), !m.error.is_empty());
                ScrollArea::vertical()
                    .id_salt(id)
                    .auto_shrink([false, true])
                    .min_scrolled_height(24.)
                    .max_height((size.y - if phone { 108. } else { 125. }).clamp(36., 790.))
                    .show(ui, |ui| {
                        let heading_text = match phase {
                            Phase::Setup | Phase::Inspecting => "Migration guidée",
                            Phase::Review => "Plan de migration",
                            Phase::Confirm => "Confirmer la migration",
                            Phase::Applying => "Déploiement",
                            Phase::Done => "Déploiement terminé",
                            Phase::Failed => "Migration interrompue",
                        };
                        heading(ui, heading_text);
                        caption(
                            ui,
                            t,
                            &format!(
                                "{}{}  ·  Docker Compose",
                                if demo { "Démo  ·  " } else { "" },
                                m.project
                            ),
                        );
                        ui.separator();
                        m.content(ui, t);
                    });
                m.size = size;
                ui.separator();
                m.controls(ui)
            })
            .inner;
        if !close {
            self.state.migration = Some(m);
            if let Some(p) = send {
                self.call("composeMigrate", p);
            }
        }
    }
}
