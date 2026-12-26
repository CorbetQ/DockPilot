//! Touch layout. The workspace shares the desktop session, request queue and dialogs.
use super::dashboard::{
    FILTERS, ServiceHealth, available, bytes, clock, cpu, matches_state, number, rate, running,
    service_health, status, telemetry,
};
use super::*;

const TABS: [(Page, &str, &str); 5] = [
    (Page::Home, "Accueil", "LayoutDashboard"),
    (Page::Containers, "Services", "Box"),
    (Page::Projects, "Projets", "Boxes"),
    (Page::Performance, "Activité", "ChartNoAxesCombined"),
    (Page::Storage, "Stockage", "HardDrive"),
];
const RANGES: [u32; 5] = [1, 6, 24, 168, 720];

fn row(ui: &mut Ui, height: f32) -> Rect {
    ui.allocate_space(vec2(ui.available_width(), height)).1
}

fn divider(ui: &Ui, r: Rect, t: Theme) {
    ui.painter()
        .line_segment([r.left_top(), r.right_top()], (1., t.line));
}

pub(super) fn action(ui: &mut Ui, title: &str, color: Option<Color32>) -> bool {
    let mut button = Button::new(title).corner_radius(12);
    if let Some(color) = color {
        button = Button::new(RichText::new(title).color(WHITE))
            .fill(color)
            .stroke(Stroke::NONE)
            .corner_radius(12);
    }
    ui.add_sized([ui.available_width(), 48.], button)
        .on_hover_cursor(CursorIcon::PointingHand)
        .clicked()
}

pub(super) fn card(ui: &mut Ui, t: Theme, show: impl FnOnce(&mut Ui)) {
    t.panel().inner_margin(15).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 9.;
        show(ui)
    });
}

fn segments(ui: &mut Ui, t: Theme, id: &str, items: &[&str], current: usize) -> usize {
    let r = row(ui, 48.);
    ui.painter()
        .rect(r, 13, t.panel_bg, (1., t.line), StrokeKind::Inside);
    let mut next = current;
    let width = (r.width() - 4.) / items.len() as f32;
    for (i, title) in items.iter().enumerate() {
        let area = box_at(r, 2. + i as f32 * width, 0., width, r.height());
        let res = hit(ui, area, (id, i));
        res.widget_info(|| {
            WidgetInfo::selected(WidgetType::SelectableLabel, true, i == current, *title)
        });
        if res.clicked() {
            next = i
        }
        if i == current || res.hovered() {
            ui.painter().rect_filled(
                area.shrink2(vec2(1., 4.)),
                10,
                if i == current { t.soft } else { t.hover },
            );
        }
        centered(
            ui,
            area.center(),
            title,
            12.,
            if i == current { t.primary } else { t.body },
            true,
        );
    }
    next
}

fn ratio(cur: &V, total: &V) -> Option<f64> {
    Some(100. * cur.as_f64()? / total.as_f64().filter(|n| *n > 0.)?)
}

fn pct(n: Option<f64>) -> String {
    n.map(|v| format!("{v:.0} %"))
        .unwrap_or_else(|| "—".to_owned())
}

fn meter(ui: &Ui, t: Theme, r: Rect, amount: Option<f64>, color: Color32) {
    ui.painter().rect_filled(r, 5, t.line);
    if let Some(value) = amount.filter(|v| *v > 0.) {
        let mut fill = r;
        fill.set_width(r.width() * (value as f32 / 100.).min(1.));
        ui.painter().rect_filled(fill, 5, color);
    }
}

fn section(ui: &mut Ui, t: Theme, title: &str, link: &str) -> bool {
    let r = row(ui, 48.);
    label(ui, r.left_center(), title, 17., t.text, true);
    if link.is_empty() {
        return false;
    }
    let target = box_at(r, r.width() - 106., 0., 106., 48.);
    right(
        ui,
        target.right_center() - vec2(21., 0.),
        link,
        13.,
        t.primary,
        true,
    );
    icon(
        ui,
        "ArrowRight",
        target.right_center() - vec2(8., 0.),
        16.,
        t.primary,
    );
    hit(ui, target, ("link", title)).clicked()
}

impl Pilot {
    pub(super) fn mobile_workspace(&mut self, ctx: &Context, t: Theme) {
        let mut logout = false;
        CentralPanel::default()
            .frame(Frame::new().fill(t.bg))
            .show(ctx, |ui| {
                let screen = ui.max_rect().intersect(ctx.content_rect());
                let compact = screen.height() < 530.;
                let head = box_at(
                    screen,
                    0.,
                    0.,
                    screen.width(),
                    if compact { 53. } else { 63. },
                );
                let height = if compact { 54. } else { 64. };
                let foot = box_at(screen, 0., screen.height() - height, screen.width(), height);
                if foot.top() - head.bottom() < 12. {
                    return;
                }
                self.mobile_bars(ui, t, head, foot);
                let inset = if screen.width() < 360. { 11. } else { 15. };
                let width = (screen.width() - inset * 2.).min(680.);
                let area = rect(
                    pos2(screen.center().x - width / 2., head.bottom()),
                    width,
                    foot.top() - head.bottom(),
                );
                let page = self.state.page;
                let mut view = child(ui, area, ("mobile", page as u8));
                view.spacing_mut().interact_size.y = 48.;
                view.spacing_mut().item_spacing = vec2(8., 11.);
                ScrollArea::vertical()
                    .id_salt(("page", page as u8, self.state.updates.open))
                    .scroll_bar_visibility(scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .auto_shrink([false, false])
                    .show(&mut view, |ui| {
                        ui.set_width(width);
                        ui.add_space(13.);
                        self.state.sampling_notice(ui, t);
                        for op in ["inventory", "hostLive", "live"] {
                            if let Some(e) = self.state.errors.get(op) {
                                ui.colored_label(t.danger(), e);
                            }
                        }
                        if self.state.inv.is_null()
                            && self.state.pending.contains_key("inventory")
                            && !matches!(page, Page::Settings | Page::Storage)
                        {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Lecture de Docker…");
                            });
                        } else {
                            match page {
                                Page::Home => self.mobile_overview(ui, t),
                                Page::Containers => self.mobile_containers(ui, t),
                                Page::Projects => self.mobile_projects(ui, t),
                                Page::Performance => self.mobile_performance(ui, t),
                                Page::Storage => self.mobile_storage(ui, t),
                                Page::Settings => logout = self.mobile_settings(ui, t),
                            }
                        }
                        ui.add_space(16.);
                    });
            });
        if logout {
            self.logout("")
        }
    }

    fn mobile_bars(&mut self, ui: &Ui, t: Theme, head: Rect, foot: Rect) {
        let paint = ui.painter();
        paint.rect_filled(head, 0, t.panel_bg);
        paint.rect_filled(foot, 0, t.panel_bg);
        divider(ui, foot, t);
        paint.line_segment([head.left_bottom(), head.right_bottom()], (1., t.line));
        let tab_width = foot.width() / TABS.len() as f32;
        for (i, (page, title, symbol)) in TABS.iter().copied().enumerate() {
            let item = box_at(foot, i as f32 * tab_width, 0., tab_width, foot.height());
            let res = hit(ui, item, ("tab", i));
            res.widget_info(|| {
                WidgetInfo::selected(
                    WidgetType::SelectableLabel,
                    true,
                    self.state.page == page,
                    title,
                )
            });
            if res.clicked() {
                self.go(page)
            }
            let active = self.state.page == page;
            let c = if active { t.primary } else { t.muted };
            let center = item.center() - vec2(0., 8.);
            if active || res.hovered() {
                paint.rect_filled(
                    Rect::from_center_size(center, vec2(48., 28.)),
                    14,
                    if active { t.soft } else { t.hover },
                );
            }
            icon(ui, symbol, center, 20., c);
            centered(
                ui,
                item.center() + vec2(0., 14.),
                title,
                if tab_width < 70. { 11.5 } else { 12.5 },
                c,
                active,
            );
        }
        let mut start = head.left_center() + vec2(14., 0.);
        let home = self.state.page == Page::Home;
        if home && head.width() >= 350. {
            Image::new(egui::include_image!("../../assets/logo.svg")).paint_at(
                ui,
                Rect::from_center_size(start + vec2(16., 0.), Vec2::splat(33.)),
            );
            start.x += 42.;
        }
        let name = if home {
            "DockPilot"
        } else {
            PAGES.iter().find(|p| p.0 == self.state.page).unwrap().1
        };
        let space = head.right() - start.x - 153.;
        ellipsis(
            ui,
            start - vec2(0., 10.),
            space,
            name,
            if home { 19. } else { 17. },
            t.text,
            true,
        );
        let (color, state) = if let Some(issue) = self.state.sampling_warning() {
            (t.danger(), issue)
        } else if self.state.live.is_null() {
            (t.muted, "Connexion…".into())
        } else {
            (
                t.green,
                format!(
                    "{} · {}",
                    if self.demo() { "Démo" } else { "En direct" },
                    clock(&self.state.live["time"], "%H:%M:%S")
                ),
            )
        };
        paint.circle_filled(start + vec2(3.5, 11.), 3.5, color);
        ellipsis(
            ui,
            start + vec2(13., 11.),
            space - 13.,
            &state,
            11.5,
            t.muted,
            false,
        );
        for (i, (symbol, title)) in [
            ("RefreshCw", "Actualiser"),
            (if t.dark { "Sun" } else { "Moon" }, "Changer de thème"),
            ("Settings", "Paramètres"),
        ]
        .into_iter()
        .enumerate()
        {
            let center = head.right_center() - vec2(125. - i as f32 * 48., 0.);
            let target = Rect::from_center_size(center, Vec2::splat(48.));
            let res = hit(ui, target, ("top", i)).on_hover_text(title);
            res.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, title));
            let active = i == 2 && self.state.page == Page::Settings;
            if active || res.hovered() {
                paint.rect_filled(target.shrink(4.), 11, t.soft);
            }
            if i == 0 && self.state.pending.contains_key("inventory") {
                Spinner::new().size(19.).paint_at(ui, target.shrink(12.));
            } else {
                icon(
                    ui,
                    symbol,
                    center,
                    20.,
                    if active { t.primary } else { t.body },
                );
            }
            if res.clicked() {
                match i {
                    0 => self.state.polls.clear(),
                    1 => self.toggle(),
                    _ => self.go(Page::Settings),
                }
            }
        }
    }

    fn mobile_overview(&mut self, ui: &mut Ui, t: Theme) {
        let inv = &self.state.inv;
        let v = &self.state.live;
        let hero = row(ui, 104.);
        let illustration = box_at(hero, hero.width() - 119., 8., 115., 88.);
        ui.painter().rect_filled(hero, 17, t.soft);
        art(ui, illustration);
        let x = hero.width() - 135.;
        let name = inv["hostname"].as_str().unwrap_or_else(|| self.host());
        ellipsis(ui, at(hero, 16., 24.), x, name, 19., t.text, true);
        ellipsis(
            ui,
            at(hero, 16., 49.),
            x,
            s(&inv["os"]),
            12.5,
            t.body,
            false,
        );
        let up = v["uptime"]
            .as_f64()
            .map(|n| {
                let hours = n as u64 / 3600;
                if hours >= 24 {
                    format!("{} j {} h", hours / 24, hours % 24)
                } else {
                    format!("{hours} h {} min", n as u64 / 60 % 60)
                }
            })
            .unwrap_or_else(|| "—".into());
        icon(ui, "Clock", at(hero, 24., 77.), 15., t.primary);
        ellipsis(
            ui,
            at(hero, 37., 77.),
            x - 21.,
            &format!("En ligne · {up}"),
            12.,
            t.primary,
            true,
        );
        let open_settings = hit(ui, hero, "server-summary").clicked();

        let cs = arr(&inv["containers"]);
        let active = cs.iter().filter(|v| available(v)).count();
        let mem = ratio(&v["ram"], &v["ramTotal"]);
        let disk = ratio(&v["disk"], &v["diskTotal"]);
        let online = if cs.is_empty() {
            None
        } else {
            Some(active as f64 / cs.len() as f64 * 100.)
        };
        let metrics = [
            (
                "Processeur",
                "Cpu",
                pct(v["cpu"].as_f64()),
                v["cpu"].as_f64(),
                t.primary,
                Page::Performance,
            ),
            (
                "Mémoire",
                "MemoryStick",
                pct(mem),
                mem,
                PURPLE,
                Page::Performance,
            ),
            (
                "Stockage",
                "HardDrive",
                pct(disk),
                disk,
                rgb(0xf19a39),
                Page::Storage,
            ),
            (
                "Conteneurs",
                "Box",
                format!("{active} / {}", cs.len()),
                online,
                if cs
                    .iter()
                    .any(|c| service_health(c) == ServiceHealth::Failed)
                {
                    t.danger()
                } else if cs
                    .iter()
                    .all(|c| service_health(c) == ServiceHealth::Healthy)
                {
                    t.green
                } else {
                    t.primary
                },
                Page::Containers,
            ),
        ];
        let grid = row(ui, 190.);
        let w = (grid.width() - 10.) / 2.;
        let mut target = open_settings.then_some(Page::Settings);
        for (i, (name, symbol, value, amount, color, page)) in metrics.into_iter().enumerate() {
            let tile = box_at(
                grid,
                (i % 2) as f32 * (w + 10.),
                (i / 2) as f32 * 100.,
                w,
                90.,
            );
            t.card(ui, tile);
            icon(ui, symbol, at(tile, 21., 22.), 17., color);
            label(ui, at(tile, 36., 22.), name, 12.5, t.body, true);
            ellipsis(ui, at(tile, 14., 51.), w - 26., &value, 23., t.text, true);
            meter(ui, t, box_at(tile, 14., 73., w - 28., 5.), amount, color);
            let res = hit(ui, tile, ("metric", i));
            res.widget_info(|| {
                WidgetInfo::labeled(WidgetType::Button, true, format!("{name} · {value}"))
            });
            if res.clicked() {
                target = Some(page)
            }
        }
        if section(ui, t, "Activité du serveur", "Détails") {
            target = Some(Page::Performance)
        }
        self.mobile_chart(ui, t, true);
        if section(ui, t, "Conteneurs", "Tout voir") {
            target = Some(Page::Containers)
        }
        let mut preview = cs.iter().collect::<Vec<_>>();
        preview.sort_by_key(|v| service_health(v) != ServiceHealth::Failed);
        preview.truncate(5);
        let selected = compact_list(ui, t, &preview, "home");
        if let Some(c) = selected {
            self.open_service(&c, 0)
        }
        if let Some(page) = target {
            self.go(page)
        }
    }

    fn mobile_containers(&mut self, ui: &mut Ui, t: Theme) {
        let mut search = row(ui, 48.);
        let width = (search.width() * 0.43).min(160.);
        let button =
            Rect::from_min_max(search.right_top() - vec2(width, 0.), search.right_bottom());
        self.updates_button(ui, t, button);
        if self.state.updates.open {
            label(ui, search.left_center(), "Mises à jour", 17., t.text, true);
            self.updates_page(ui, t);
            return;
        }
        search.max.x = button.left() - 8.;
        let st = &mut self.state;
        let mut field = child(ui, search.expand(1.), "find");
        let text = TextEdit::singleline(&mut st.query)
            .hint_text("Rechercher…")
            .desired_width(search.width())
            .margin(Margin::symmetric(12, 10));
        let edit = field.put(search, text);
        if st.focus_search {
            edit.request_focus();
            st.focus_search = false
        }
        let filters = row(ui, 48.);
        let w = (filters.width() - 8.) / 2.;
        let mut projects = child(ui, box_at(filters, 0., 0., w, 48.), "groups");
        let mut states = child(ui, box_at(filters, w + 8., 0., w, 48.), "states");
        let title = if st.group.is_empty() {
            "Tous les projets"
        } else {
            &st.group
        };
        ComboBox::from_id_salt("group")
            .width(w)
            .height(240.)
            .truncate()
            .selected_text(title)
            .show_ui(&mut projects, |ui| {
                ui.set_width((w - 16.).max(95.));
                ui.selectable_value(&mut st.group, String::new(), "Tous les projets");
                for project in arr(&st.inv["projects"]) {
                    let name = s(&project["name"]);
                    ui.selectable_value(&mut st.group, name.to_owned(), name);
                }
            });
        let titles = FILTERS;
        ComboBox::from_id_salt("state")
            .width(w)
            .truncate()
            .show_index(&mut states, &mut st.state, titles.len(), |i| titles[i]);
        let q = st.query.trim().to_lowercase();
        let list = arr(&st.inv["containers"])
            .iter()
            .filter(|c| {
                matches_state(c, st.state)
                    && (st.group.is_empty() || c["project"] == st.group)
                    && ["name", "image", "project"]
                        .iter()
                        .any(|k| s(&c[k]).to_lowercase().contains(&q))
            })
            .collect::<Vec<_>>();
        let count = list.len();
        let filtered = st.state != 0 || !q.is_empty() || !st.group.is_empty();
        let title = format!("{} conteneur{}", count, if count > 1 { "s" } else { "" });
        if section(ui, t, &title, if filtered { "Effacer" } else { "" }) {
            st.query.clear();
            st.state = 0;
            st.group.clear();
        }
        if list.is_empty() {
            ui.label(if filtered {
                "Aucun résultat pour ces filtres."
            } else {
                "Aucun conteneur sur ce serveur."
            });
        }
        let mut open = None;
        let mut change = None;
        for c in list {
            let r = row(ui, 88.);
            if !ui.is_rect_visible(r) {
                continue;
            }
            t.card(ui, r);
            let id = s(&c["id"]);
            let w = r.width();
            let title = box_at(r, 0., 0., w - 100., 88.);
            let hover = hit(ui, title, ("service", id));
            hover.widget_info(|| {
                WidgetInfo::labeled(
                    WidgetType::Button,
                    true,
                    format!("{} · {}", s(&c["name"]), status(c, t).0),
                )
            });
            if hover.clicked() {
                open = Some((c.clone(), 0))
            }
            service_icon(ui, s(&c["name"]), at(r, 31., 30.));
            ellipsis(
                ui,
                at(r, 58., 20.),
                w - 162.,
                s(&c["name"]),
                14.,
                t.text,
                true,
            );
            ellipsis(
                ui,
                at(r, 58., 41.),
                w - 162.,
                s(&c["image"]),
                11.5,
                t.muted,
                false,
            );
            let online = running(c);
            for (i, (symbol, help)) in [
                ("ScrollText", "Journaux"),
                if online {
                    ("Square", "Arrêter")
                } else {
                    ("Play", "Démarrer")
                },
            ]
            .into_iter()
            .enumerate()
            {
                let area = box_at(r, w - 100. + 48. * i as f32, 8., 48., 48.);
                let res = hit(ui, area, ("quick", id, i)).on_hover_text(help);
                res.widget_info(|| {
                    WidgetInfo::labeled(
                        WidgetType::Button,
                        true,
                        format!("{} · {}", help, s(&c["name"])),
                    )
                });
                let color = if i == 0 {
                    t.primary
                } else if online {
                    t.body
                } else {
                    t.green
                };
                ui.painter().rect_filled(
                    area.shrink(4.),
                    11,
                    if res.hovered() { t.soft } else { t.hover },
                );
                icon(ui, symbol, area.center(), 18., color);
                if res.clicked() {
                    if i == 0 {
                        open = Some((c.clone(), 1))
                    } else {
                        change = Some((c.clone(), if online { "stop" } else { "start" }))
                    }
                }
            }
            let (name, color) = status(c, t);
            let metrics = &st.live["containers"][short(id)];
            ui.painter().circle_filled(at(r, 17., 68.), 3.5, color);
            label(ui, at(r, 27., 68.), name, 12., color, true);
            if online {
                let middle = (w * 0.39).max(117.);
                ellipsis(
                    ui,
                    at(r, middle, 68.),
                    w * 0.29,
                    &format!("CPU {}", cpu(&metrics["cpu"])),
                    12.,
                    t.body,
                    false,
                );
                right(
                    ui,
                    at(r, w - 14., 68.),
                    bytes(&metrics["ram"]),
                    12.,
                    t.body,
                    true,
                );
            }
        }
        if let Some((c, tab)) = open {
            self.open_service(&c, tab)
        }
        if let Some((c, verb)) = change
            && !self.busy()
        {
            self.act(&c, verb)
        }
    }

    fn mobile_projects(&mut self, ui: &mut Ui, t: Theme) {
        if action(ui, "+  Nouveau projet", Some(BLUE)) {
            self.open_editor(None)
        }
        let inv = &self.state.inv;
        if s(&inv["compose"]).is_empty() {
            ui.label("Docker Compose v2 est introuvable sur ce serveur.");
        }
        let projects = arr(&inv["projects"]);
        if projects.is_empty() {
            ui.label("Aucun projet détecté.");
        }
        let mut edit = None;
        let mut open = None;
        for p in projects {
            let name = s(&p["name"]);
            let members = arr(&inv["containers"])
                .iter()
                .filter(|c| c["project"] == p["name"])
                .collect::<Vec<_>>();
            let r = row(ui, 91. + members.len() as f32 * 59.);
            if !ui.is_rect_visible(r) {
                continue;
            }
            t.card(ui, r);
            let w = r.width();
            let title = box_at(r, 0., 0., w, 90.);
            icon(ui, "FolderGit2", at(title, 30., 31.), 24., t.primary);
            ellipsis(ui, at(title, 55., 21.), w - 138., name, 16., t.text, true);
            ellipsis(
                ui,
                at(title, 55., 43.),
                w - 138.,
                s(&p["status"]),
                12.,
                t.muted,
                false,
            );
            right(ui, at(title, w - 31., 30.), "Gérer", 13., t.primary, true);
            icon(ui, "ChevronRight", at(title, w - 18., 30.), 16., t.primary);
            ellipsis(
                ui,
                at(title, 15., 69.),
                w - 30.,
                p["files"][0].as_str().unwrap_or("Source inconnue"),
                12.,
                t.muted,
                false,
            );
            if hit(ui, title, ("edit", name)).clicked() {
                edit = Some(p.clone())
            }
            for (i, c) in members.into_iter().enumerate() {
                let item = box_at(r, 1., 90. + 59. * i as f32, w - 2., 59.);
                divider(ui, item, t);
                if compact_row(ui, t, item, c, name) {
                    open = Some(c.clone())
                }
            }
        }
        if let Some(project) = edit {
            self.open_editor(Some(&project))
        }
        if let Some(c) = open {
            self.open_service(&c, 0)
        }
    }
}

fn compact_row(ui: &Ui, t: Theme, r: Rect, c: &V, group: &str) -> bool {
    if !ui.is_rect_visible(r) {
        return false;
    }
    let w = r.width();
    service_icon(ui, s(&c["name"]), at(r, 30., 29.));
    ellipsis(
        ui,
        at(r, 56., 20.),
        w - 160.,
        s(&c["name"]),
        13.5,
        t.text,
        true,
    );
    ellipsis(
        ui,
        at(r, 56., 40.),
        w - 160.,
        s(&c["image"]),
        11.5,
        t.muted,
        false,
    );
    let (state, color) = status(c, t);
    right(ui, at(r, w - 27., 29.), state, 11.5, color, true);
    icon(ui, "ChevronRight", at(r, w - 14., 29.), 15., t.muted);
    hit(ui, r, ("compact", group, s(&c["id"]))).clicked()
}

fn compact_list(ui: &mut Ui, t: Theme, cs: &[&V], group: &str) -> Option<V> {
    if cs.is_empty() {
        ui.label("Aucun conteneur sur ce serveur.");
        return None;
    }
    let area = row(ui, cs.len() as f32 * 59. + 2.);
    t.card(ui, area);
    let mut selected = None;
    for (i, &c) in cs.iter().enumerate() {
        let r = box_at(area, 1., 1. + i as f32 * 59., area.width() - 2., 59.);
        if i != 0 {
            divider(ui, r, t)
        }
        if compact_row(ui, t, r, c, group) {
            selected = Some(c.clone())
        }
    }
    selected
}

// Draw each uninterrupted series separately. A gap means no readings were received.
fn area_line(ui: &Ui, points: &[Pos2], floor: f32, color: Color32) {
    if points.len() < 2 {
        return;
    }
    let mut mesh = Mesh::default();
    for &p in points {
        let i = mesh.vertices.len() as u32;
        mesh.colored_vertex(p, color.gamma_multiply(0.18));
        mesh.colored_vertex(pos2(p.x, floor), color.gamma_multiply(0.01));
        if i >= 2 {
            mesh.add_triangle(i - 2, i - 1, i);
            mesh.add_triangle(i - 1, i, i + 1);
        }
    }
    ui.painter().add(Shape::mesh(mesh));
    ui.painter().add(Shape::line(points.to_vec(), (2., color)));
}

impl Pilot {
    fn mobile_chart(&self, ui: &mut Ui, t: Theme, compact: bool) {
        let st = &self.state;
        let kind = if compact { 0 } else { st.chart };
        let board = row(ui, if compact { 190. } else { 243. });
        if !ui.is_rect_visible(board) {
            return;
        }
        t.card(ui, board);
        let w = board.width();
        let data = st.chart_points(kind);
        let first = data.first().map_or(0, |p| p.time);
        let last = data.last().map_or(0, |p| p.time);
        let max = data
            .iter()
            .flat_map(|p| p.mean.iter().chain(&p.peak).flatten())
            .copied()
            .fold(0., f64::max);
        let top = if kind == 0 {
            (max / 25.).ceil().max(4.) * 25.
        } else {
            max.max(1.) * 1.04
        };
        let fmt = |v: f64| {
            if kind == 0 {
                pct(Some(v))
            } else {
                rate(&json!(v))
            }
        };
        let names = match kind {
            0 => ["CPU", "Mémoire"],
            1 => ["Réception", "Émission"],
            _ => ["Lecture", "Écriture"],
        };
        let colors = [
            if t.dark { t.primary } else { BLUE },
            if t.dark { rgb(0xb794ff) } else { PURPLE },
        ];
        let plot = Rect::from_min_max(
            at(board, if kind == 0 { 50. } else { 79. }, 54.),
            board.right_bottom() - vec2(17., 36.),
        );
        let map_x = |ts: i64| {
            plot.left()
                + plot.width() * ts.saturating_sub(first) as f32
                    / last.saturating_sub(first).max(1) as f32
        };
        let map_y = |v: f64| plot.bottom() - plot.height() * (v / top).clamp(0., 1.) as f32;
        let usable = last > first && data.iter().any(|p| p.mean.iter().any(Option::is_some));
        // A tap pins the reading. Use click-only sensing so vertical swipes
        // starting on the graph still scroll the entire page.
        let key = ui.id().with(("sample", kind, st.hours, &st.source));
        let mut pinned = ui
            .data(|d| d.get_temp::<i64>(key))
            .filter(|&ts| ts >= first && ts <= last);
        let gesture = hit(ui, board, "inspect-chart");
        if usable
            && gesture.clicked()
            && let Some(p) = gesture.interact_pointer_pos()
        {
            let nearest = data
                .iter()
                .min_by(|a, b| {
                    (map_x(a.time) - p.x)
                        .abs()
                        .total_cmp(&(map_x(b.time) - p.x).abs())
                })
                .map(|point| point.time);
            pinned = if nearest == pinned || p.y < plot.top() - 12. || p.y > plot.bottom() {
                None
            } else {
                nearest
            };
            ui.data_mut(|d| {
                if let Some(ts) = pinned {
                    d.insert_temp(key, ts)
                } else {
                    d.remove::<i64>(key)
                }
            });
        }
        let selected = data.iter().find(|p| Some(p.time) == pinned);
        if let Some(caption) = telemetry::graph_caption(&data, kind, pinned) {
            ellipsis(
                ui,
                at(board, 15., 39.),
                w - 30.,
                &caption,
                11.,
                t.muted,
                false,
            );
        }
        let current = selected.or_else(|| data.last());
        for i in 0..2 {
            let text = current
                .and_then(|p| p.mean[i])
                .map(fmt)
                .unwrap_or_else(|| "—".to_owned());
            let left = 16. + i as f32 * (w / 2. - 5.);
            ui.painter()
                .circle_filled(at(board, left + 3., 22.), 4., colors[i]);
            ellipsis(
                ui,
                at(board, left + 13., 22.),
                w / 2. - 25.,
                &format!("{}  {text}", names[i]),
                if w < 340. { 11.5 } else { 12.5 },
                t.body,
                true,
            );
        }
        if !usable {
            let message = if st.pending.contains_key("history") {
                "Lecture des mesures…"
            } else if !st.source.is_empty() {
                "Aucune mesure sur cette période"
            } else {
                "En attente du prochain relevé…"
            };
            centered(ui, board.center(), message, 13., t.muted, false);
            return;
        }
        let marks = if compact { 2 } else { 4 };
        for i in 0..=marks {
            let value = top * f64::from(i) / f64::from(marks);
            let y = map_y(value);
            let caption = fmt(value);
            right(
                ui,
                pos2(plot.left() - 7., y),
                &caption,
                10.5,
                t.muted,
                false,
            );
            ui.painter()
                .line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], (1., t.line));
        }
        let gap = if self.demo() {
            i64::MAX
        } else {
            match st.hours {
                720 => 7_500_000,
                168 => 1_900_000,
                _ => 145_000,
            }
        };
        for (i, color) in colors.into_iter().enumerate() {
            let mut curve = Vec::new();
            let mut previous = first;
            for point in &data {
                let ts = point.time;
                let values = point.mean;
                if values[i].is_none() || ts.saturating_sub(previous) > gap {
                    area_line(ui, &curve, plot.bottom(), color);
                    curve.clear()
                }
                if let Some(v) = values[i] {
                    let pos = pos2(map_x(ts), map_y(v));
                    curve.push(pos);
                    if let Some(peak) = point.peak[i].filter(|n| *n > v) {
                        let high = pos2(pos.x, map_y(peak));
                        ui.painter()
                            .line_segment([pos, high], (1., color.gamma_multiply(0.55)));
                        ui.painter().circle_filled(high, 1.8, color);
                    }
                }
                previous = ts;
            }
            area_line(ui, &curve, plot.bottom(), color)
        }
        let bottom = board.bottom() - 16.;
        if let Some(selected) = selected {
            let stamp = selected.time;
            let values = selected.mean;
            let x = map_x(stamp);
            ui.painter()
                .line_segment([pos2(x, plot.top()), pos2(x, plot.bottom())], (1., t.muted));
            for i in 0..2 {
                if let Some(value) = values[i] {
                    ui.painter()
                        .circle(pos2(x, map_y(value)), 4., colors[i], (1.5, t.panel_bg));
                }
            }
            label(
                ui,
                pos2(board.left() + 15., bottom),
                clock(&json!(stamp), "%d/%m · %H:%M:%S"),
                12.,
                t.primary,
                true,
            );
            right(
                ui,
                pos2(board.right() - 15., bottom),
                "Retour au direct",
                11.5,
                t.primary,
                false,
            );
        } else {
            let span = last.saturating_sub(first);
            let format = if span > 86_400_000 {
                "%d/%m"
            } else if span < 120_000 {
                "%H:%M:%S"
            } else {
                "%H:%M"
            };
            for i in 0..=2 {
                let ts = first + span * i / 2;
                let x = map_x(ts).min(board.right() - 35.);
                centered(
                    ui,
                    pos2(x, bottom),
                    &clock(&json!(ts), format),
                    11.,
                    t.muted,
                    false,
                );
            }
        }
    }

    fn mobile_performance(&mut self, ui: &mut Ui, t: Theme) {
        let st = &mut self.state;
        let cs = arr(&st.inv["containers"]);
        let previous = st.source.clone();
        let source_name = cs
            .iter()
            .find(|c| c["id"] == st.source)
            .map(|c| s(&c["name"]));
        if source_name.is_none() && !st.inv.is_null() {
            st.source.clear()
        }
        let width = ui.available_width();
        ComboBox::from_id_salt("metrics-source")
            .width(width)
            .height(240.)
            .truncate()
            .selected_text(source_name.unwrap_or("Serveur complet"))
            .show_ui(ui, |ui| {
                ui.set_width(width - 20.);
                ui.selectable_value(&mut st.source, String::new(), "Serveur complet");
                for c in cs {
                    ui.selectable_value(&mut st.source, s(&c["id"]).to_owned(), s(&c["name"]));
                }
            });
        self.state.chart = segments(
            ui,
            t,
            "metric-kind",
            &["CPU / RAM", "Réseau", "Disque"],
            self.state.chart,
        );
        let selected = RANGES
            .iter()
            .position(|&n| n == self.state.hours)
            .unwrap_or(0);
        let range = segments(
            ui,
            t,
            "hours",
            &["1 h", "6 h", "24 h", "7 j", "30 j"],
            selected,
        );
        if range != selected || previous != self.state.source {
            self.state.hours = RANGES[range];
            self.new_history();
        }
        self.mobile_chart(ui, t, false);
        if let Some(error) = self.state.errors.get("history") {
            ui.colored_label(t.muted, error);
        } else if arr(&self.state.past).is_empty() && !self.state.pending.contains_key("history") {
            ui.label(
                RichText::new("Les mesures disponibles couvrent cette session.")
                    .color(t.muted)
                    .font(font(12., false)),
            );
        }
        let host = self.state.source.is_empty();
        let v = if host {
            &self.state.live
        } else {
            &self.state.live["containers"][short(&self.state.source)]
        };
        let extra = if host {
            (
                "Température",
                v["temp"]
                    .as_f64()
                    .map(|n| format!("{} °C", number(n)))
                    .unwrap_or_else(|| "—".into()),
            )
        } else {
            ("Limite mémoire", bytes(&v["ramTotal"]))
        };
        let fields = [
            ("Processeur", cpu(&v["cpu"])),
            ("Mémoire", bytes(&v["ram"])),
            ("Réception", rate(&v["rx"])),
            ("Émission", rate(&v["tx"])),
            ("Lecture", rate(&v["read"])),
            ("Écriture", rate(&v["write"])),
            extra,
            if host {
                ("Disque utilisé", bytes(&v["disk"]))
            } else {
                let info = arr(&self.state.inv["containers"])
                    .iter()
                    .find(|c| c["id"] == self.state.source);
                (
                    "État",
                    info.map(|c| status(c, t).0).unwrap_or("—").to_owned(),
                )
            },
        ];
        card(ui, t, |ui| {
            heading(ui, "Derniers relevés");
            ui.label(self.state.coverage_label());
            for pair in fields.chunks(2) {
                let line = row(ui, 48.);
                for (j, (key, text)) in pair.iter().enumerate() {
                    let x = j as f32 * (line.width() / 2. + 6.);
                    label(ui, at(line, x, 10.), key, 12., t.muted, false);
                    ellipsis(
                        ui,
                        at(line, x, 32.),
                        line.width() / 2. - 7.,
                        text,
                        16.,
                        t.text,
                        true,
                    );
                }
            }
        });
        if !host {
            ui.label("Pour un conteneur, 100 % de CPU correspond à un cœur.");
        }
        if action(ui, "Suivi continu", None) {
            self.go(Page::Settings)
        }
    }

    fn mobile_storage(&mut self, ui: &mut Ui, t: Theme) {
        telemetry::volume_cards(ui, t, &self.state.live);
        let st = &mut self.state;
        if let Some(error) = st.errors.get("storage") {
            ui.colored_label(t.danger(), error);
            if action(ui, "Réessayer", None) {
                st.polls.remove("storage");
            }
            return;
        }
        let storage = &st.storage;
        if storage.is_null() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Mesure du stockage…");
            });
            return;
        }
        for item in arr(&storage["disks"]) {
            let path = s(&item["path"]);
            let amount = ratio(&item["used"], &item["total"]);
            let r = row(ui, 94.);
            t.card(ui, r);
            icon(ui, "HardDrive", at(r, 24., 23.), 19., t.primary);
            ellipsis(
                ui,
                at(r, 42., 23.),
                r.width() - 114.,
                path,
                14.,
                t.text,
                true,
            );
            right(
                ui,
                r.right_top() + vec2(-15., 23.),
                pct(amount),
                14.,
                t.text,
                true,
            );
            let color = if amount.is_some_and(|v| v > 90.) {
                rgb(0xe6803c)
            } else {
                t.primary
            };
            meter(
                ui,
                t,
                box_at(r, 15., 45., r.width() - 30., 7.),
                amount,
                color,
            );
            label(
                ui,
                at(r, 15., 72.),
                format!(
                    "{} utilisés sur {}",
                    bytes(&item["used"]),
                    bytes(&item["total"])
                ),
                12.5,
                t.body,
                false,
            );
        }
        let volumes = arr(&storage["volumes"]);
        let images = arr(&storage["images"]);
        let choice = segments(
            ui,
            t,
            "storage-type",
            &[
                &format!("Volumes ({})", volumes.len()),
                &format!("Images ({})", images.len()),
            ],
            st.images as usize,
        );
        st.images = choice == 1;
        let rows = if st.images { images } else { volumes };
        if rows.is_empty() {
            ui.label(if st.images {
                "Aucune image."
            } else {
                "Aucun volume."
            });
        }
        for (i, obj) in rows.iter().enumerate() {
            let id = ui.id().with(("disk", choice, i, s(&obj["name"])));
            let expanded = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or_default();
            let r = row(ui, 70.);
            if ui.is_rect_visible(r) {
                t.card(ui, r);
                let name = s(&obj["name"]);
                icon(
                    ui,
                    if st.images { "Layers3" } else { "Database" },
                    at(r, 23., 24.),
                    17.,
                    t.muted,
                );
                ellipsis(
                    ui,
                    at(r, 40., 23.),
                    r.width() - 134.,
                    name,
                    13.5,
                    t.text,
                    true,
                );
                right(
                    ui,
                    r.right_top() + vec2(-15., 23.),
                    bytes(&obj["size"]),
                    13.,
                    t.text,
                    true,
                );
                let desc = if st.images {
                    short(s(&obj["id"]).trim_start_matches("sha256:"))
                } else {
                    s(&obj["driver"])
                };
                let refs = obj["refs"].as_u64().unwrap_or_default();
                ellipsis(
                    ui,
                    at(r, 16., 48.),
                    r.width() - 48.,
                    &format!(
                        "{desc} · {refs} conteneur{}",
                        if refs > 1 { "s" } else { "" }
                    ),
                    12.,
                    t.muted,
                    false,
                );
                icon(
                    ui,
                    if expanded {
                        "ChevronDown"
                    } else {
                        "ChevronRight"
                    },
                    r.right_top() + vec2(-21., 48.),
                    14.,
                    t.muted,
                );
                if hit(ui, r, id).clicked() {
                    ui.data_mut(|d| d.insert_temp(id, !expanded));
                }
            }
            if expanded {
                card(ui, t, |ui| {
                    ui.add(Label::new(s(&obj["name"])).wrap());
                    if st.images {
                        ui.add(Label::new(RichText::new(s(&obj["id"])).small()).wrap());
                    }
                });
            }
        }
    }

    fn mobile_settings(&mut self, ui: &mut Ui, t: Theme) -> bool {
        #[cfg(target_os = "android")]
        if self.demo() {
            self.notification_settings(ui, t);
        }
        let mut logout = false;
        let demo = self.demo();
        card(ui, t, |ui| {
            let inv = &self.state.inv;
            heading(
                ui,
                if demo {
                    "Connexion simulée"
                } else {
                    if self.on_api() {
                        "API HTTPS"
                    } else {
                        "Connexion SSH"
                    }
                },
            );
            for (title, value) in [
                ("Serveur", s(&inv["hostname"])),
                ("Adresse IP", self.host()),
                ("Identifiant", if demo { "root" } else { &self.form.user }),
                (
                    "Droits",
                    if demo {
                        "Simulation"
                    } else {
                        self.form.access.label()
                    },
                ),
                (
                    if self.on_api() {
                        "Port HTTPS"
                    } else {
                        "Port SSH"
                    },
                    if demo { "22" } else { &self.form.port },
                ),
                ("Système", s(&inv["os"])),
                ("Docker Engine", s(&inv["engine"])),
                ("Docker Compose", s(&inv["compose"])),
            ] {
                let value = if value.is_empty() { "—" } else { value };
                let height = if ui
                    .painter()
                    .layout_no_wrap(value.into(), font(13., true), t.text)
                    .size()
                    .x
                    > ui.available_width() - 125.
                {
                    42.
                } else {
                    22.
                };
                let r = row(ui, height);
                label(ui, at(r, 0., 11.), title, 13., t.muted, false);
                if height > 22. {
                    ellipsis(ui, at(r, 0., 32.), r.width(), value, 13., t.text, true)
                } else {
                    right(ui, r.right_center(), value, 13., t.text, true)
                }
            }
            self.account_settings(ui);
            logout = action(
                ui,
                if demo {
                    "Quitter la démo"
                } else {
                    "Se déconnecter"
                },
                None,
            );
        });
        self.api_settings(ui, t);
        self.ssh_root_settings(ui, t);
        self.operations_ui(ui, t);
        #[cfg(target_os = "android")]
        if !self.demo() {
            self.notification_settings(ui, t);
        }
        card(ui, t, |ui| {
            heading(ui, "Suivi continu");
            ui.label("Une mesure par minute pendant 7 jours, puis moyennes, pics et couverture par heure jusqu’à 30 jours. La collecte continue lorsque l’application est fermée.");
            let data = &self.state.collector;
            if let Some(error) = self.state.errors.get("collector") {
                ui.colored_label(t.danger(), error);
            }
            if !data.is_null() {
                ui.colored_label(
                    if data["active"] == true && data["fresh"] == true {
                        t.green
                    } else if data["active"] == true {
                        t.danger()
                    } else {
                        t.muted
                    },
                    s(&data["detail"]),
                );
                if data["last"].is_number() {
                    ui.label(format!(
                        "Dernier relevé le {}",
                        clock(&data["last"], "%d/%m/%Y à %H:%M")
                    ));
                }
                let installed = data["installed"] == true;
                let caption = if installed {
                    "Mettre à jour"
                } else {
                    "Installer le collecteur"
                };
                ui.add_enabled_ui(!self.busy(),|ui|{
                    if action(ui,caption,Some(BLUE)){
                        self.ask("Activer la collecte continue ?","Le collecteur et son minuteur systemd seront installés avec les droits root. La base SQLite existante sera conservée. Aucun port ne sera ouvert.",caption,"collector",json!({"action":"install"}),false);
                    }
                    if installed && action(ui,"Désinstaller",None){
                        self.ask("Désinstaller le collecteur ?","La minuterie et les fichiers du service seront retirés. L’historique sera conservé.","Désinstaller","collector",json!({"action":"uninstall"}),true);
                    }
                });
            }
            if self.state.pending.contains_key("collector") {
                ui.spinner();
            }
        });
        if action(
            ui,
            if self.dark {
                "Passer en mode clair"
            } else {
                "Passer en mode sombre"
            },
            None,
        ) {
            self.toggle()
        }
        logout
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Event;

    #[test]
    fn touch_navigation() {
        for (width, height) in [(320., 720.), (520., 400.)] {
            let ctx = Context::default();
            let mut app = Pilot::new(&ctx);
            app.state.demo = Some(Default::default());
            let mut time = 0.;
            let mut frame = |app: &mut Pilot, events| {
                time += 0.05;
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, height))),
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| app.draw(ctx));
            };
            for _ in 0..4 {
                frame(&mut app, vec![]);
            }
            let mut tap = |app: &mut Pilot, x, y| {
                let pos = pos2(x, y);
                frame(app, vec![Event::PointerMoved(pos)]);
                for pressed in [true, false] {
                    frame(
                        app,
                        vec![Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::default(),
                        }],
                    );
                }
                for _ in 0..4 {
                    frame(app, vec![]);
                }
            };
            let tab_y = height - 28.;
            for (i, (page, title, _)) in TABS.iter().enumerate() {
                tap(&mut app, (i as f32 + 0.5) * width / 5., tab_y);
                assert!(app.state.page == *page, "{title} at {width} x {height}");
                match page {
                    Page::Performance => {
                        tap(&mut app, width * 0.5, 151.);
                        assert_eq!(app.state.chart, 1);
                        tap(&mut app, width * 0.9, 204.);
                        assert_eq!(app.state.hours, 720);
                    }
                    Page::Storage => {
                        tap(&mut app, width * 0.75, 301.);
                        assert!(app.state.images);
                    }
                    _ => {}
                }
            }
            tap(&mut app, width - 29., 27.);
            assert!(app.state.page == Page::Settings);
            tap(&mut app, width * 0.3, tab_y);
            tap(&mut app, width - 83., 268.);
            assert_eq!(app.state.drawer.as_ref().unwrap().tab, 1);
            assert!(app.state.errors.is_empty(), "{:?}", app.state.errors);
        }
    }
}
