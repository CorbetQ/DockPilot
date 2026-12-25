use super::*;

impl Pilot {
    pub(crate) fn updates_button(&mut self, ui: &mut Ui, t: Theme, r: Rect) {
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
                self.scan_matching(|u, c| u.in_scope(c));
            }
        }
    }

    pub(crate) fn updates_page(&mut self, ui: &mut Ui, t: Theme) {
        let demo = self.demo();
        let busy = self.busy() || self.state.updates.occupied();
        let u = &mut self.state.updates;
        if std::mem::take(&mut u.show_progress) {
            ui.scroll_to_cursor(Some(Align::Min));
        }
        let mut review = false;
        let mut scan = None;
        let mut list = Vec::new();
        let containers = arr(&self.state.inv["containers"]);
        t.panel().inner_margin(14).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(8., 8.);
            scan = u.overview(ui, t, demo, busy, containers);
            let query = u.query.trim().to_lowercase();
            let matches = containers
                .iter()
                .filter(|c| u.in_scope(c) && Updates::matches(c, &query))
                .collect::<Vec<_>>();
            if matches.is_empty() && query.is_empty() {
                ui.label(if u.project.is_empty() {
                    "Aucun conteneur à vérifier."
                } else {
                    "Aucun conteneur pour ce projet. Déployez d’abord ses services depuis Compose."
                });
                return;
            }
            u.filters(ui, &matches);
            list = matches
                .into_iter()
                .filter(|c| u.filter == Filter::All || u.kind(c) == u.filter)
                .cloned()
                .collect();
            list.sort_by(|a, b| {
                (u.kind(a) as u8, s(&a["name"])).cmp(&(u.kind(b) as u8, s(&b["name"])))
            });
            if list.is_empty() {
                ui.label("Aucun résultat pour ces filtres.");
                if btn(ui, "Réinitialiser les filtres") {
                    u.query.clear();
                    u.filter = Filter::All;
                }
            }
            if !busy {
                review = u.selection_bar(ui, &list);
            }
        });
        if let Some(kind) = scan {
            self.scan_matching(|u, c| u.in_scope(c) && (kind == Filter::All || u.kind(c) == kind));
        }
        if review {
            self.ask_selection();
        }
        if ui.available_width() >= 860. {
            for pair in list.chunks(2) {
                ui.columns(2, |cols| {
                    for (col, c) in cols.iter_mut().zip(pair) {
                        self.image_card(col, t, c);
                    }
                });
            }
        } else {
            for c in &list {
                self.image_card(ui, t, c);
            }
        }
    }

    fn image_card(&mut self, ui: &mut Ui, t: Theme, c: &V) {
        let id = s(&c["id"]);
        let busy = self.busy() || self.state.updates.occupied();
        ui.push_id(id, |ui| {
            let selected = self.state.updates.picked(id);
            let mut card = t.panel().inner_margin(14);
            if selected {
                card = card.stroke((1., t.primary)).fill(t.soft);
            }
            card.show(ui, |ui| {
                let u = &mut self.state.updates;
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.;
                let header = ui.allocate_space(vec2(ui.available_width(), 44.)).1;
                service_icon(ui, s(&c["name"]), at(header, 20., 22.));
                let mut width = header.width() - 50.;
                if !busy && let Some(step) = Step::checked(c, u.record(id)) {
                    width -= 44.;
                    let area = Rect::from_center_size(
                        header.right_center() - vec2(22., 0.),
                        Vec2::splat(44.),
                    );
                    let pick = hit(ui, area, "pick").on_hover_text("Inclure dans la sélection");
                    pick.widget_info(|| {
                        WidgetInfo::selected(
                            WidgetType::Checkbox,
                            ui.is_enabled(),
                            selected,
                            s(&c["name"]),
                        )
                    });
                    ui.painter().rect(
                        area.shrink(11.),
                        6,
                        if selected { BLUE } else { t.panel_bg },
                        (
                            if pick.hovered() || pick.has_focus() {
                                2.
                            } else {
                                1.
                            },
                            t.primary,
                        ),
                        StrokeKind::Inside,
                    );
                    if selected {
                        icon(ui, "Check", area.center(), 16., WHITE);
                    }
                    if pick.clicked() {
                        if !selected {
                            u.selection.push(step);
                        } else {
                            u.deselect(id);
                        }
                    }
                }
                ellipsis(
                    ui,
                    at(header, 50., 10.),
                    width,
                    s(&c["name"]),
                    14.5,
                    t.text,
                    true,
                );
                let image = s(&u.record(id)["image"]);
                ellipsis(
                    ui,
                    at(header, 50., 32.),
                    width,
                    if image.is_empty() {
                        s(&c["image"])
                    } else {
                        image
                    },
                    12.,
                    t.muted,
                    false,
                );
                let project = s(&c["project"]);
                let state = match s(&c["state"]) {
                    "running" => "En ligne",
                    "exited" | "created" => "À l’arrêt",
                    _ => s(&c["state"]),
                };
                let group = if project.is_empty() {
                    "Autonome".into()
                } else {
                    format!("Projet {project}")
                };
                ui.label(
                    RichText::new(format!("{group} · {state}"))
                        .small()
                        .color(t.muted),
                );
                self.image_controls(ui, t, c, true);
            });
        });
    }

    pub(crate) fn image_actions(&mut self, ui: &mut Ui, t: Theme, c: &V) {
        self.image_controls(ui, t, c, false);
    }

    fn image_controls(&mut self, ui: &mut Ui, t: Theme, c: &V, on_page: bool) {
        let id = s(&c["id"]);
        let u = &self.state.updates;
        let r = u.record(id);
        let active = u.deploying.as_deref() == Some(id);
        let checking = u.batch.iter().any(|i| i == id);
        let (label, color) = if active {
            ("Déploiement en cours…", t.primary)
        } else if checking {
            ("Vérification en cours…", t.primary)
        } else if u.queue.iter().flatten().any(|i| i == id) {
            ("Vérification en attente", t.muted)
        } else {
            match s(&r["status"]) {
                "available" => ("Mise à jour disponible", t.primary),
                "current" => ("À jour pour ce tag", t.green),
                "pinned" => ("Image figée", t.muted),
                "unsupported" => ("Contrôle indisponible", t.muted),
                "error" => ("Vérification impossible", error_color(t)),
                _ => ("Non vérifiée", t.muted),
            }
        };
        let wide = ui.available_width() >= 380.;
        ui.horizontal_wrapped(|ui| {
            if active || checking {
                ui.spinner();
            }
            ui.label(RichText::new(label).color(color).font(font(13., true)));
            if r["status"] == "available" && !active && !checking && wide {
                ui.small(format!(
                    "{} vers {}",
                    digest(&r["current"]),
                    digest(&r["target"])
                ));
            }
        });
        if active || checking {
            return;
        }
        if !s(&r["message"]).is_empty() && r["status"] != "current" && r["status"] != "available" {
            ui.label(s(&r["message"]));
        }
        if !s(&r["target"]).is_empty() || !s(&r["reference"]).is_empty() {
            let platform = s(&r["platform"]);
            ui.collapsing(
                if platform.is_empty() {
                    "Détails de l’image".into()
                } else {
                    format!("Détails · {platform}")
                },
                |ui| {
                    for (key, label) in [
                        ("reference", "Dépôt et tag"),
                        ("current", "Image locale"),
                        ("target", "Image du registre"),
                        ("manifest", "Manifeste du registre"),
                    ] {
                        let value = s(&r[key]);
                        if !value.is_empty() {
                            ui.small(label);
                            ui.add(
                                Label::new(RichText::new(value).monospace().small())
                                    .wrap()
                                    .selectable(true),
                            );
                        }
                    }
                },
            );
        }
        let available = Step::checked(c, r).is_some();
        let unchecked = r.is_null();
        let compose = if !s(&c["project"]).is_empty() {
            arr(&self.state.inv["projects"])
                .iter()
                .find(|p| p["name"] == c["project"] && !arr(&p["files"]).is_empty())
                .cloned()
        } else {
            None
        };
        let skipped = on_page && Filter::of(r) == Filter::Skipped;
        let migrate = compose.is_some() && !s(&c["service"]).is_empty();
        let immich = migration::immich_image(s(&c["image"]));
        if migrate && immich {
            ui.label(
                RichText::new("Migration Immich v4 · serveur et machine learning")
                    .color(t.primary)
                    .small(),
            );
        }
        let picked = on_page && u.picked(id);
        let n = u.selection.len();
        ui.add_enabled_ui(!self.busy() && !u.occupied(), |ui| {
            ui.horizontal_wrapped(|ui| {
                if migrate && immich && primary(ui, "Migrer Immich") {
                    self.start_migration(s(&c["project"]), s(&c["service"]));
                }
                if picked {
                    if primary(ui, &format!("Revoir ({n})")) {
                        self.ask_selection();
                    }
                } else if available && primary(ui, "Mettre à jour") {
                    self.ask_update(c);
                }
                if migrate && !immich && btn(ui, "Changer de version") {
                    self.start_migration(s(&c["project"]), s(&c["service"]));
                }
                if skipped
                    && let Some(project) = compose
                    && btn(ui, "Ouvrir Compose")
                {
                    self.open_editor(Some(&project));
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

fn digest(value: &V) -> &str {
    short(s(value).trim_start_matches("sha256:"))
}

fn error_color(t: Theme) -> Color32 {
    if t.dark { rgb(0xffa0ab) } else { RED }
}

impl Updates {
    fn overview(
        &mut self,
        ui: &mut Ui,
        t: Theme,
        demo: bool,
        busy: bool,
        containers: &[V],
    ) -> Option<Filter> {
        let mut scan = None;
        let has_services = containers.iter().any(|c| self.in_scope(c));
        ui.horizontal(|ui| {
            heading(ui, "Images Docker");
            if !self.occupied() && has_services {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let title = if self.project.is_empty() {
                        "Tout vérifier"
                    } else {
                        "Revérifier"
                    };
                    if ui
                        .add_enabled(
                            !busy,
                            Button::new(RichText::new(title).color(WHITE)).fill(BLUE),
                        )
                        .clicked()
                    {
                        scan = Some(Filter::All);
                    }
                });
            }
        });
        if demo || !self.last.is_empty() {
            let code = if demo {
                "Démo · registres simulés"
            } else {
                "Comparaison au même tag"
            };
            let last = if self.last.is_empty() {
                String::new()
            } else {
                format!("  ·  {}", self.last)
            };
            ui.label(
                RichText::new(format!("{code}{last}"))
                    .small()
                    .color(t.muted),
            );
        }
        if !self.project.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Projet · {}", self.project));
                if btn(ui, "Tous les projets") {
                    self.project.clear();
                }
            });
        }
        if !self.occupied()
            && let Some((msg, failed)) = &self.notice
        {
            ui.colored_label(if *failed { error_color(t) } else { t.green }, msg);
        }
        if !self.report.is_empty() {
            ui.collapsing(
                format!("Détail du dernier déploiement ({})", self.report.len()),
                |ui| {
                    for (line, failed) in &self.report {
                        ui.colored_label(if *failed { error_color(t) } else { t.body }, line);
                    }
                },
            );
        }
        if self.occupied() {
            self.progress(ui, t);
        } else {
            let failures = containers
                .iter()
                .filter(|c| self.in_scope(c) && self.kind(c) == Filter::Failed)
                .count();
            if failures > 0
                && ui
                    .add_enabled(
                        !busy,
                        Button::new(format!("Réessayer les erreurs ({failures})")),
                    )
                    .clicked()
            {
                scan = Some(Filter::Failed);
            }
        }
        ui.add(
            TextEdit::singleline(&mut self.query)
                .desired_width(f32::INFINITY)
                .margin(Margin::symmetric(10, 9))
                .hint_text("Service, image ou projet…"),
        );
        scan
    }

    fn selection_bar(&mut self, ui: &mut Ui, list: &[V]) -> bool {
        let available = list
            .iter()
            .filter_map(|c| Step::checked(c, self.record(s(&c["id"]))))
            .filter(|step| !self.picked(&step.id))
            .collect::<Vec<_>>();
        let n = self.selection.len();
        let mut review = false;
        if n > 0 || available.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                if n > 0 {
                    review = primary(ui, &format!("Revoir la sélection ({n})"));
                    if btn(ui, "Effacer") {
                        self.selection.clear();
                    }
                }
                if !available.is_empty() {
                    let action = if n > 0 {
                        "Ajouter au groupe"
                    } else {
                        "Tout sélectionner"
                    };
                    if btn(ui, &format!("{action} ({})", available.len())) {
                        self.selection.extend(available);
                    }
                }
            });
            if n > 0 {
                ui.small("La revue inclut les services sélectionnés hors filtre. Déploiement un par un après confirmation.");
            }
        }
        review
    }

    fn filters(&mut self, ui: &mut Ui, rows: &[&V]) {
        let mut counts = [0usize; Filter::TABS.len()];
        counts[0] = rows.len();
        for row in rows {
            counts[self.kind(row) as usize] += 1;
        }
        let label = |f: Filter| format!("{} · {}", Filter::TABS[f as usize].1, counts[f as usize]);
        let choices = |ui: &mut Ui, filter: &mut Filter| {
            for (f, _) in Filter::TABS {
                ui.selectable_value(filter, f, label(f));
            }
        };
        if ui.available_width() < 710. {
            let w = ui.available_width();
            ui.horizontal(|ui| {
                ComboBox::from_id_salt("images-filter")
                    .width((w * 0.56).max(125.))
                    .truncate()
                    .selected_text(label(self.filter))
                    .show_ui(ui, |ui| choices(ui, &mut self.filter));
                if self.filter != Filter::Available
                    && ui
                        .selectable_label(
                            false,
                            format!("{} dispo.", counts[Filter::Available as usize]),
                        )
                        .clicked()
                {
                    self.filter = Filter::Available;
                }
            });
        } else {
            ui.horizontal_wrapped(|ui| choices(ui, &mut self.filter));
        }
    }

    fn progress(&mut self, ui: &mut Ui, t: Theme) {
        if self.scanning() {
            let pending = self.queue.iter().map(Vec::len).sum::<usize>() + self.batch.len();
            let complete = self.total.saturating_sub(pending);
            if self.stopped {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label("Arrêt après le lot en cours…");
                });
            } else {
                ui.add(
                    ProgressBar::new(complete as f32 / self.total.max(1) as f32)
                        .animate(true)
                        .text(format!("Vérification · {complete} / {}", self.total)),
                );
                if !self.queue.is_empty() && btn(ui, "Arrêter après ce lot") {
                    self.stop_scan();
                }
            }
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                if let Some((index, total, name, _)) = self.running_step() {
                    ui.colored_label(t.primary, format!("Déploiement {index}/{total} · {name}"));
                } else {
                    ui.label("Déploiement en cours…");
                }
            });
            ui.small("Gardez la session ouverte pendant la vérification du service.");
            if self.running_step().is_some_and(|(_, _, _, more)| more)
                && btn(ui, "Annuler la suite")
            {
                self.cancel_following();
            }
        }
    }
}
