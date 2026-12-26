pub(super) mod telemetry;
use super::*;
use chrono::{DateTime, Local};

pub(super) fn clock(v: &V, fmt: &str) -> String {
    v.as_i64()
        .and_then(DateTime::from_timestamp_millis)
        .map(|d| d.with_timezone(&Local).format(fmt).to_string())
        .unwrap_or("—".into())
}
pub(super) fn number(n: f64) -> String {
    if n.fract().abs() < 0.05 {
        format!("{n:.0}")
    } else {
        format!("{n:.1}").replace('.', ",")
    }
}
pub(super) fn bytes(v: &V) -> String {
    let Some(mut n) = v.as_f64().filter(|x| *x >= 0.) else {
        return "—".into();
    };
    let mut i = 0;
    while i < 4 && n >= 1024. {
        n /= 1024.;
        i += 1
    }
    format!("{} {}", number(n), ["o", "Ko", "Mo", "Go", "To"][i])
}
pub(super) fn rate(v: &V) -> String {
    if v.is_number() {
        format!("{}/s", bytes(v))
    } else {
        "—".into()
    }
}
fn percent(n: Option<f64>) -> String {
    n.map(|n| format!("{n:.0} %")).unwrap_or("—".into())
}
fn ratio(v: &V, k: &str) -> Option<f64> {
    Some(100. * v[k].as_f64()? / v[format!("{k}Total")].as_f64().filter(|v| *v > 0.)?)
}
pub(super) fn cpu(v: &V) -> String {
    v.as_f64()
        .map(|n| format!("{} %", number(n)))
        .unwrap_or("—".into())
}
pub(super) fn running(c: &V) -> bool {
    c["state"] == "running"
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ServiceHealth {
    Healthy,
    Unchecked,
    Starting,
    Failed,
    Stopped,
    Unknown,
}

/// "running" only says the process exists (used for terminal / stop permissions).
/// Keep health decisions shared between cards, filters and Android transitions.
pub(super) fn service_health(c: &V) -> ServiceHealth {
    use ServiceHealth::*;
    match s(&c["state"]) {
        "running" => match s(&c["health"]) {
            "healthy" => Healthy,
            "starting" => Starting,
            "unhealthy" => Failed,
            "" | "none" => Unchecked,
            _ => Unknown,
        },
        "restarting" | "dead" => Failed,
        "exited" | "created" | "paused" => Stopped,
        _ => Unknown,
    }
}

pub(super) const FILTERS: [&str; 7] = [
    "Tous les états",
    "Sains",
    "À l’arrêt",
    "Défaillants",
    "Démarrage",
    "Sans sonde",
    "Inconnus",
];
pub(super) fn matches_state(c: &V, filter: usize) -> bool {
    use ServiceHealth::*;
    filter == 0
        || [Healthy, Stopped, Failed, Starting, Unchecked, Unknown].get(filter - 1)
            == Some(&service_health(c))
}
pub(super) fn available(c: &V) -> bool {
    matches!(
        service_health(c),
        ServiceHealth::Healthy | ServiceHealth::Unchecked
    )
}
pub(super) fn status(c: &V, t: Theme) -> (&'static str, Color32) {
    use ServiceHealth::*;
    let bad = t.danger();
    match service_health(c) {
        Failed if c["state"] == "restarting" => ("Redémarrage", bad),
        Failed => ("Défaillant", bad),
        Starting => ("Démarrage", t.primary),
        Stopped if c["state"] == "paused" => ("En pause", t.muted),
        Stopped => ("Arrêté", t.muted),
        Healthy => ("Sain", t.green),
        Unchecked => ("Sans sonde", t.body),
        Unknown => ("Inconnu", t.muted),
    }
}
fn line(ui: &Ui, a: Pos2, b: Pos2, c: Color32) {
    ui.painter().line_segment([a, b], (1., c));
}
fn badge_row(ui: &Ui, t: Theme, r: Rect, name: &str, value: &str, ico: &str) {
    icon(ui, ico, at(r, 8., 14.), 16., t.muted);
    label(ui, at(r, 24., 14.), name, 13., t.muted, false);
    let g = ui
        .painter()
        .layout_no_wrap(value.into(), font(13., true), t.text);
    if g.size().x < r.width() - 130. {
        right(ui, r.right_center(), value, 13., t.text, true)
    } else {
        ellipsis(
            ui,
            at(r, 127., 14.),
            r.width() - 127.,
            value,
            12.,
            t.text,
            true,
        )
    }
}
fn trend(ui: &Ui, points: &[Pos2], floor: f32, color: Color32) {
    if points.len() < 2 {
        return;
    }
    let mut mesh = Mesh::default();
    let mut previous = None;
    for p in points {
        let idx = mesh.vertices.len() as u32;
        mesh.colored_vertex(*p, color.gamma_multiply(0.16));
        mesh.colored_vertex(pos2(p.x, floor), color.gamma_multiply(0.01));
        if let Some(q) = previous {
            mesh.add_triangle(q, q + 1, idx);
            mesh.add_triangle(q + 1, idx, idx + 1);
        }
        previous = Some(idx);
    }
    ui.painter().add(Shape::mesh(mesh));
    ui.painter().add(Shape::line(points.to_vec(), (2., color)));
}
fn spark(ui: &Ui, r: Rect, samples: &[&V], i: usize, color: Color32) {
    let values: Vec<_> = samples
        .iter()
        .rev()
        .take(38)
        .rev()
        .filter_map(|s| {
            if i == 0 {
                s["cpu"].as_f64()
            } else {
                ratio(s, "ram")
            }
        })
        .collect();
    if values.len() < 2 {
        return;
    }
    let min = values.iter().copied().fold(f64::MAX, f64::min);
    let range = (values.iter().copied().fold(0., f64::max) - min).max(0.01);
    let points: Vec<_> = values
        .iter()
        .enumerate()
        .map(|(i, x)| {
            pos2(
                r.left() + r.width() * i as f32 / (values.len() - 1) as f32,
                r.bottom() - 7. - ((x - min) / range) as f32 * (r.height() - 10.),
            )
        })
        .collect();
    trend(ui, &points, r.bottom(), color);
}
impl Pilot {
    pub fn workspace(&mut self, ctx: &Context, t: Theme) {
        let narrow = ctx.content_rect().width() < 1190.;
        let side = if narrow { 202. } else { 237. };
        let mut logout = false;
        SidePanel::left("sidebar")
            .exact_width(side)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(t.panel_bg))
            .show(ctx, |ui| {
                let r = ui.max_rect();
                let w = r.width();
                let pad = if narrow { 11. } else { 17. };
                let b = w - pad * 2.;
                line(ui, r.right_top(), r.right_bottom(), t.line);
                brand(ui, t, at(r, pad + 10., 26.));
                let server = box_at(r, pad, 88., b, 66.);
                t.card(ui, server);
                let ip = at(server, 29., 33.);
                ui.painter()
                    .rect_filled(Rect::from_center_size(ip, Vec2::splat(37.)), 11, t.soft);
                icon(ui, "Server", ip, 20., t.primary);
                ui.painter().circle_filled(ip + vec2(16., 13.), 5., GREEN);
                ellipsis(
                    ui,
                    at(server, 56., 23.),
                    b - 73.,
                    self.state.inv["hostname"].as_str().unwrap_or("Serveur"),
                    13.5,
                    t.text,
                    true,
                );
                ellipsis(
                    ui,
                    at(server, 56., 44.),
                    b - 74.,
                    self.host(),
                    12.,
                    t.muted,
                    false,
                );
                icon(
                    ui,
                    "ChevronRight",
                    server.right_center() - vec2(14., 0.),
                    14.,
                    t.muted,
                );
                if hit(ui, server, "server").clicked() {
                    self.go(Page::Settings)
                }
                let compact = r.height() < 800.;
                let mut y = if compact { 179. } else { 191. };
                for (i, (page, title)) in PAGES.iter().enumerate() {
                    if i == 0 || i == 3 {
                        if i == 3 {
                            y += if compact { 21. } else { 35. };
                        }
                        label(
                            ui,
                            at(r, pad + 12., y),
                            if i == 0 {
                                "ESPACE DE TRAVAIL"
                            } else {
                                "SYSTÈME"
                            },
                            10.,
                            t.muted,
                            true,
                        );
                        y += 19.;
                    }
                    let a = box_at(r, pad, y, b, 44.);
                    let active = *page == self.state.page;
                    let response = hit(ui, a, i);
                    if active || response.hovered() {
                        ui.painter()
                            .rect_filled(a, 10, if active { t.soft } else { t.hover });
                    }
                    let c = if active { t.primary } else { t.body };
                    icon(
                        ui,
                        [
                            "LayoutDashboard",
                            "Box",
                            "Boxes",
                            "ChartNoAxesCombined",
                            "HardDrive",
                            "Settings",
                        ][i],
                        at(a, 21., 22.),
                        18.,
                        c,
                    );
                    label(
                        ui,
                        at(a, 41., 22.),
                        title,
                        if narrow { 12.8 } else { 13.6 },
                        c,
                        active,
                    );
                    if i == 1 {
                        let p = a.right_center() - vec2(26., 0.);
                        ui.painter().rect_filled(
                            Rect::from_center_size(p, vec2(28., 21.)),
                            5,
                            t.hover,
                        );
                        centered(
                            ui,
                            p,
                            &arr(&self.state.inv["containers"]).len().to_string(),
                            11.,
                            t.muted,
                            true,
                        );
                    }
                    if response.clicked() {
                        self.go(*page)
                    }
                    y += if compact { 45. } else { 48. };
                }
                let bottom = box_at(r, pad, r.height() - 76., b, 76.);
                if self.demo() && y < bottom.top() - 82. {
                    let demo = box_at(
                        bottom,
                        0.,
                        -value_height(compact) - 10.,
                        b,
                        value_height(compact),
                    );
                    ui.painter().rect_filled(demo, 13, t.hover);
                    label(ui, at(demo, 13., 20.), "Mode démo", 13., t.text, true);
                    label(
                        ui,
                        at(demo, 13., 40.),
                        "Données simulées",
                        12.,
                        t.muted,
                        false,
                    );
                    label(
                        ui,
                        demo.left_bottom() + vec2(13., -18.),
                        "Connecter un serveur",
                        if narrow { 11.5 } else { 12.5 },
                        t.primary,
                        true,
                    );
                    icon(
                        ui,
                        "ArrowRight",
                        demo.left_bottom() + vec2(if narrow { 148. } else { 158. }, -18.),
                        14.,
                        t.primary,
                    );
                    logout |= hit(ui, demo, "end-demo").clicked()
                }
                line(ui, bottom.left_top(), bottom.right_top(), t.line);
                let user = if self.demo() {
                    "root"
                } else {
                    self.form.user.as_str()
                };
                let p = at(bottom, 27., 37.);
                ui.painter().circle_filled(p, 18., t.soft);
                centered(
                    ui,
                    p,
                    &user.chars().take(1).collect::<String>().to_uppercase(),
                    15.,
                    t.primary,
                    true,
                );
                ellipsis(ui, at(bottom, 55., 26.), b - 85., user, 13., t.text, true);
                label(
                    ui,
                    at(bottom, 55., 46.),
                    if self.demo() {
                        "Quitter la démo"
                    } else {
                        "Déconnexion"
                    },
                    11.7,
                    t.muted,
                    false,
                );
                icon(
                    ui,
                    "LogOut",
                    bottom.right_center() - vec2(14., 0.),
                    17.,
                    t.muted,
                );
                logout |= hit(ui, bottom, "logout").clicked();
            });
        let shortcut = ctx.input(|i| i.modifiers.command && i.key_pressed(Key::K))
            && self.state.drawer.is_none()
            && self.state.editor.is_none();
        CentralPanel::default()
            .frame(Frame::new().fill(t.bg))
            .show(ctx, |ui| {
                let pad = if narrow { 18. } else { 33. };
                let gap = if narrow { 13. } else { 20. };
                let area = ui.max_rect().shrink2(vec2(pad, 0.));
                let w = area.width();
                let top = box_at(
                    area,
                    0.,
                    0.,
                    w,
                    if area.height() < 800. { 72. } else { 88. },
                );
                label(
                    ui,
                    top.left_center(),
                    PAGES[self.state.page as usize].1,
                    26.,
                    t.text,
                    true,
                );
                if self.state.page == Page::Containers {
                    self.updates_button(
                        ui,
                        t,
                        Rect::from_center_size(top.left_center() + vec2(270., 0.), vec2(175., 38.)),
                    );
                }
                let mut p = top.right_center() - vec2(15., 0.);
                if self.state.page == Page::Projects {
                    if ui
                        .put(
                            Rect::from_center_size(p - vec2(64., 0.), vec2(156., 38.)),
                            Button::new(RichText::new("+  Nouveau projet").color(WHITE)).fill(BLUE),
                        )
                        .clicked()
                    {
                        self.open_editor(None)
                    }
                    p.x -= 175.;
                }
                if tool(
                    ui,
                    t,
                    p,
                    if t.dark { "Sun" } else { "Moon" },
                    "Changer de thème",
                ) {
                    self.toggle()
                }
                if tool(
                    ui,
                    t,
                    p - vec2(38., 0.),
                    "Search",
                    "Rechercher un conteneur  Ctrl + K",
                ) || shortcut
                {
                    self.go(Page::Containers);
                    self.state.updates.open = false;
                    self.state.focus_search = true;
                }
                line(ui, p - vec2(62., 10.), p - vec2(62., -10.), t.line);
                if tool(ui, t, p - vec2(89., 0.), "RefreshCw", "Actualiser") {
                    self.state.polls.clear()
                }
                right(
                    ui,
                    p - vec2(113., 0.),
                    clock(&self.state.live["time"], "%H:%M:%S"),
                    12.,
                    t.muted,
                    false,
                );
                if p.x - top.left() > 530. {
                    let warn = self.state.sampling_warning().is_some();
                    pill(
                        ui,
                        p - vec2(292., 12.),
                        if warn {
                            "Relevé partiel"
                        } else if self.demo() {
                            "Démo en direct"
                        } else {
                            "En direct"
                        },
                        if warn { t.danger() } else { t.green },
                    );
                }
                let mut u = child(ui, Rect::from_min_max(top.left_bottom(), area.max), "body");
                ScrollArea::vertical()
                    .id_salt((self.state.page as u8, self.state.updates.open))
                    .auto_shrink([false, false])
                    .show(&mut u, |ui| {
                        ui.spacing_mut().item_spacing.y = gap;
                        ui.set_width(w);
                        self.state.sampling_notice(ui, t);
                        for k in ["inventory", "hostLive", "live"] {
                            if let Some(e) = self.state.errors.get(k) {
                                ui.colored_label(Theme::new(ui.visuals().dark_mode).danger(), e);
                            }
                        }
                        match self.state.page {
                            Page::Home => {
                                self.metrics(ui, t, gap);
                                let h = if area.height() < 800. { 291. } else { 332. };
                                let r = ui.allocate_space(vec2(w, h)).1;
                                let rw = ((w - gap) * 0.34).max(265.);
                                self.graph(ui, t, box_at(r, 0., 0., w - gap - rw, h));
                                self.server_card(ui, t, box_at(r, w - rw, 0., rw, h));
                                self.table(ui, t, true)
                            }
                            Page::Containers if self.state.updates.open => self.updates_page(ui, t),
                            Page::Containers => self.table(ui, t, false),
                            Page::Projects => self.projects(ui, t),
                            Page::Performance => self.performance(ui, t),
                            Page::Storage => self.storage(ui, t),
                            Page::Settings => logout |= self.settings(ui, t),
                        }
                        ui.add_space(14.);
                    });
            });
        if logout {
            self.logout("")
        }
    }
    fn metrics(&mut self, ui: &mut Ui, t: Theme, gap: f32) {
        let h = if ui.ctx().content_rect().height() < 800. {
            128.
        } else {
            147.
        };
        let a = ui.allocate_space(vec2(ui.available_width(), h)).1;
        let w = (a.width() - gap * 3.) / 4.;
        let narrow = w < 225.;
        let mut go = None;
        let cs = arr(&self.state.inv["containers"]);
        let up = cs.iter().filter(|c| available(c)).count();
        let unchecked = cs
            .iter()
            .filter(|c| service_health(c) == ServiceHealth::Unchecked)
            .count();
        let v = &self.state.live;
        let all = self.state.selected_samples();
        for (i, (ico, name, color, val, note)) in [
            (
                "Cpu",
                "Processeur",
                rgb(0x2f6df5),
                percent(v["cpu"].as_f64()),
                v["temp"]
                    .as_f64()
                    .map(|n| format!("{} °C", number(n)))
                    .unwrap_or_else(|| "Utilisation CPU".into()),
            ),
            (
                "MemoryStick",
                "Mémoire",
                PURPLE,
                percent(ratio(v, "ram")),
                format!("{} / {}", bytes(&v["ram"]), bytes(&v["ramTotal"])),
            ),
            (
                "HardDrive",
                "Stockage",
                rgb(0xef8e2d),
                percent(ratio(v, "disk")),
                format!("{} / {}", bytes(&v["disk"]), bytes(&v["diskTotal"])),
            ),
            (
                "Box",
                "Conteneurs",
                GREEN,
                format!("{up} / {}", cs.len()),
                if cs.is_empty() {
                    "Aucun service".to_owned()
                } else if up != cs.len() {
                    format!("{} à vérifier", cs.len() - up)
                } else if unchecked > 0 {
                    format!("{unchecked} sans sonde")
                } else {
                    "Tous sains".to_owned()
                },
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let r = box_at(a, i as f32 * (w + gap), 0., w, h);
            t.card(ui, r);
            let x = if narrow { 15. } else { 21. };
            let p = at(r, x + 17., h * 0.25);
            ui.painter().rect_filled(
                Rect::from_center_size(p, Vec2::splat(35.)),
                11,
                color.gamma_multiply(0.12),
            );
            icon(ui, ico, p, 20., color);
            label(ui, at(r, x + 44., h * 0.25), name, 13., t.body, true);
            label(
                ui,
                at(r, x, h * 0.593),
                val,
                if narrow { 25. } else { 30. },
                t.text,
                true,
            );
            label(
                ui,
                at(r, x, h - 26.),
                note,
                if narrow { 11. } else { 12. },
                t.muted,
                false,
            );
            if i < 2 {
                spark(
                    ui,
                    box_at(
                        r,
                        w * 0.58,
                        h * 0.45,
                        w * 0.34,
                        if narrow { 31. } else { 40. },
                    ),
                    &all,
                    i,
                    color,
                )
            }
            if i == 2 {
                let center = at(r, w * 0.8, h * 0.585);
                let radius = if narrow { 16. } else { 22. };
                ui.painter()
                    .circle_stroke(center, radius, (5., color.gamma_multiply(0.19)));
                if let Some(n) = ratio(v, "disk") {
                    let points = (0..=50)
                        .map(|k| {
                            center
                                + Vec2::angled(
                                    std::f32::consts::TAU * (n as f32 * k as f32 / 5000. - 0.25),
                                ) * radius
                        })
                        .collect();
                    ui.painter().add(Shape::line(points, (5., color)));
                }
            }
            if i == 3 {
                let sz = if narrow { 10. } else { 15. };
                for (j, c) in cs.iter().take(12).enumerate() {
                    ui.painter().rect_filled(
                        rect(
                            at(
                                r,
                                w - 4. * sz - x + 2. + (j % 4) as f32 * sz,
                                h * 0.59 + ((j / 4) as f32 - 1.5) * (sz - 1.),
                            ),
                            sz - 3.,
                            sz - 4.,
                        ),
                        3,
                        status(c, t).1,
                    );
                }
            }
            let res = hit(ui, r, ("kpi", i));
            if res.hovered() {
                ui.painter()
                    .rect_stroke(r, 16, (1., color), StrokeKind::Inside);
            }
            if res.clicked() {
                go = Some(
                    [
                        Page::Performance,
                        Page::Performance,
                        Page::Storage,
                        Page::Containers,
                    ][i],
                )
            }
        }
        if let Some(p) = go {
            self.go(p)
        }
    }
    fn server_card(&mut self, ui: &Ui, t: Theme, r: Rect) {
        t.card(ui, r);
        let narrow = r.width() < 320.;
        let r = r.shrink(if narrow { 15. } else { 21. });
        let w = r.width();
        let h = r.height();
        label(ui, at(r, 0., 14.), "Serveur", 17., t.text, true);
        if tool(
            ui,
            t,
            at(r, w - 11., 14.),
            "Settings2",
            "Paramètres du serveur",
        ) {
            self.go(Page::Settings)
        }
        let info = &self.state.inv;
        let v = &self.state.live;
        let y = (h - 142.) / 2. + 12.;
        ellipsis(
            ui,
            at(r, 0., y - 13.),
            w * 0.56,
            s(&info["hostname"]),
            if narrow { 16. } else { 19. },
            t.text,
            true,
        );
        ellipsis(
            ui,
            at(r, 0., y + 12.),
            w * 0.56,
            self.host(),
            13.,
            t.muted,
            false,
        );
        let sz = (w * 0.48).min(157.).min((h - 163.) * 1.35);
        art(ui, box_at(r, w - sz + 6., y - sz * 0.385, sz, sz * 0.765));
        let up = v["uptime"]
            .as_f64()
            .map(|n| {
                let s = n as u64;
                format!(
                    "{} j {} h {} min",
                    s / 86400,
                    (s / 3600) % 24,
                    (s / 60) % 60
                )
            })
            .unwrap_or_else(|| "—".into());
        for (i, (name, val, ico)) in [
            ("Système", s(&info["os"]), "Layers3"),
            ("Docker", s(&info["engine"]), "Box"),
            ("En ligne depuis", up.as_str(), "Clock"),
        ]
        .iter()
        .enumerate()
        {
            badge_row(
                ui,
                t,
                box_at(r, 0., h - 148. + i as f32 * 32., w, 28.),
                name,
                val,
                ico,
            );
        }
        line(ui, at(r, 0., h - 43.), at(r, w, h - 43.), t.line);
        line(ui, at(r, w / 2., h - 23.), at(r, w / 2., h - 2.), t.line);
        for (i, k) in ["rx", "tx"].iter().enumerate() {
            let p = at(r, w * (0.25 + 0.5 * i as f32), h - 12.);
            icon(
                ui,
                if i == 0 { "ArrowDown" } else { "ArrowUp" },
                p - vec2(41., 0.),
                16.,
                if i == 0 { t.primary } else { GREEN },
            );
            centered(ui, p + vec2(9., 0.), &rate(&v[k]), 12., t.text, true);
        }
    }
    fn graph(&mut self, ui: &mut Ui, t: Theme, r: Rect) {
        t.card(ui, r);
        let r = r.shrink(20.);
        let w = r.width();
        let h = r.height();
        let source = &self.state.source;
        let title = arr(&self.state.inv["containers"])
            .iter()
            .find(|c| s(&c["id"]) == source)
            .map(|c| format!("Activité · {}", s(&c["name"])))
            .unwrap_or_else(|| "Activité du serveur".into());
        ellipsis(ui, at(r, 0., 15.), w - 120., &title, 17., t.text, true);
        let mut picker = child(ui, box_at(r, w - 100., -3., 104., 42.), "range");
        let title = |n| {
            if n <= 24 {
                format!("{n} h")
            } else {
                format!("{} jours", n / 24)
            }
        };
        let old = self.state.hours;
        ComboBox::from_id_salt("range")
            .width(97.)
            .selected_text(title(old))
            .show_ui(&mut picker, |ui| {
                for n in [1, 6, 24, 168, 720] {
                    ui.selectable_value(&mut self.state.hours, n, title(n));
                }
            });
        if old != self.state.hours {
            self.new_history()
        }
        for (i, (name, ico)) in [
            ("CPU et mémoire", "Cpu"),
            ("Réseau", "Network"),
            ("Disque", "HardDrive"),
        ]
        .into_iter()
        .enumerate()
        {
            let p = at(r, w - 81. + i as f32 * 33., 60.);
            let sel = i == self.state.chart;
            let a = Rect::from_center_size(p, Vec2::splat(28.));
            let res = hit(ui, a, ico).on_hover_text(name);
            if sel || res.hovered() {
                ui.painter().rect_filled(a, 8, t.soft);
            }
            icon(ui, ico, p, 16., if sel { t.primary } else { t.muted });
            if res.clicked() {
                self.state.chart = i
            }
        }
        let kind = self.state.chart;
        let colors = [rgb(0x3676ff), PURPLE];
        let names = [
            ["Processeur", "Mémoire"],
            ["Réception", "Émission"],
            ["Lecture", "Écriture"],
        ][kind];
        for i in 0..2 {
            let x = 105. * i as f32;
            ui.painter()
                .rect_filled(box_at(r, x, 55., 9., 9.), 3, colors[i]);
            label(ui, at(r, x + 16., 59.), names[i], 12., t.muted, false);
        }
        let a = box_at(
            r,
            if kind == 0 { 46. } else { 92. },
            94.,
            w - if kind == 0 { 59. } else { 105. },
            h - 128.,
        );
        let data = self.state.chart_points(kind);
        let start = data.first().map_or(0, |p| p.time);
        let end = data.last().map_or(0, |p| p.time);
        let mut top = data
            .iter()
            .flat_map(|p| p.mean.iter().chain(&p.peak))
            .flatten()
            .copied()
            .fold(if kind == 0 { 100. } else { 1. }, f64::max);
        if let Some(caption) = telemetry::graph_caption(&data, kind, None) {
            ellipsis(ui, at(r, 0., 36.), w - 2., &caption, 11., t.muted, false);
        }
        if kind != 0 {
            top *= 1.08
        }
        let fmt = |v: f64| {
            if kind == 0 {
                format!("{} %", number(v))
            } else {
                rate(&json!(v))
            }
        };
        for k in 0..=4 {
            let y = a.bottom() - a.height() * k as f32 / 4.;
            right(
                ui,
                pos2(a.left() - 10., y),
                fmt(top * k as f64 / 4.),
                11.,
                t.muted,
                false,
            );
            for x in (0..a.width() as usize).step_by(8) {
                let p = pos2(a.left() + x as f32, y);
                line(ui, p, p + vec2(4., 0.), t.line);
            }
        }
        if end <= start {
            centered(
                ui,
                a.center(),
                "En attente du prochain relevé…",
                13.,
                t.muted,
                false,
            );
            return;
        }
        let hist = !arr(&self.state.past).is_empty();
        let n = if w > 580. { 6 } else { 4 };
        for k in 0..=n {
            let stamp = start + (end - start) * k / n;
            centered(
                ui,
                pos2(
                    a.left() + a.width() * (k as f32 / n as f32),
                    a.bottom() + 22.,
                ),
                &clock(
                    &json!(stamp),
                    if end - start > 86400000 {
                        "%d/%m"
                    } else if end - start < 120000 {
                        "%H:%M:%S"
                    } else {
                        "%H:%M"
                    },
                ),
                11.,
                t.muted,
                false,
            );
        }
        let x = |ts: i64| a.left() + (ts - start) as f32 / (end - start) as f32 * a.width();
        let gap = if self.demo() {
            i64::MAX
        } else {
            match self.state.hours {
                720 => 7500000,
                168 => 1900000,
                _ => 145000,
            }
        };
        for j in 0..2 {
            let mut points = Vec::new();
            let mut last = start;
            for point in &data {
                let stamp = point.time;
                let pair = point.mean;
                if stamp - last > gap || pair[j].is_none() {
                    trend(ui, &points, a.bottom(), colors[j]);
                    points.clear()
                }
                if let Some(v) = pair[j] {
                    let pos = pos2(x(stamp), a.bottom() - a.height() * (v / top) as f32);
                    points.push(pos);
                    if let Some(peak) = point.peak[j].filter(|n| *n > v) {
                        let apogee = pos2(pos.x, a.bottom() - a.height() * (peak / top) as f32);
                        line(ui, pos, apogee, colors[j].gamma_multiply(0.55));
                        ui.painter().circle_filled(apogee, 1.8, colors[j]);
                    }
                }
                last = stamp;
            }
            trend(ui, &points, a.bottom(), colors[j]);
        }
        let hover = ui.interact(a, ui.id().with("chart-hover"), Sense::hover());
        if let Some(cursor) = hover.hover_pos()
            && let Some(point) = data
                .iter()
                .min_by_key(|p| (cursor.x - x(p.time)).abs() as i32)
        {
            let ts = point.time;
            let vals = point.mean;
            line(ui, pos2(x(ts), a.top()), pos2(x(ts), a.bottom()), t.muted);
            hover.on_hover_ui(|ui| {
                ui.label(clock(&json!(ts), "%d/%m • %H:%M:%S"));
                for j in 0..2 {
                    ui.colored_label(
                        colors[j],
                        format!("{}   {}", names[j], vals[j].map(fmt).unwrap_or("—".into())),
                    );
                    if let (Some(peak), Some(valid), Some(expected)) =
                        (point.peak[j], point.valid[j], point.expected)
                    {
                        ui.label(format!(
                            "Maximum {} · {valid}/{expected} mesures",
                            fmt(peak)
                        ));
                    }
                }
            });
        }
        if !hist {
            label(
                ui,
                at(r, 0., 36.),
                "Session en cours · historique indisponible",
                11.,
                t.muted,
                false,
            )
        }
    }
    fn table(&mut self, ui: &mut Ui, t: Theme, compact: bool) {
        let cs = arr(&self.state.inv["containers"]);
        let mut list = cs
            .iter()
            .filter(|c| {
                if compact {
                    return true;
                }
                let st = &self.state;
                matches_state(c, st.state)
                    && (st.group.is_empty() || c["project"] == st.group)
                    && ["name", "image", "project"]
                        .iter()
                        .any(|k| s(&c[k]).to_lowercase().contains(&st.query.to_lowercase()))
            })
            .collect::<Vec<_>>();
        if compact {
            list.sort_by_key(|c| service_health(c) != ServiceHealth::Failed)
        }
        let n = if compact {
            list.len().min(5)
        } else {
            list.len()
        };
        let w = ui.available_width();
        let h = 104. + n.max(1) as f32 * 64.;
        let r = ui.allocate_space(vec2(w, h)).1;
        t.card(ui, r);
        label(ui, at(r, 22., 32.), "Conteneurs", 17., t.text, true);
        centered(
            ui,
            at(r, 144., 32.),
            &list.len().to_string(),
            13.,
            t.muted,
            true,
        );
        if compact {
            let b = box_at(r, w - 109., 10., 95., 42.);
            centered(
                ui,
                b.center() - vec2(9., 0.),
                "Tout voir",
                13.,
                t.primary,
                true,
            );
            icon(ui, "ArrowRight", b.center() + vec2(29., 0.), 15., t.primary);
            if hit(ui, b, "all").clicked() {
                self.go(Page::Containers);
                return;
            }
        } else {
            let mut u = child(ui, box_at(r, w - 532., 9., 525., 48.), "filters");
            u.horizontal_centered(|ui| {
                let f = ui.add(
                    TextEdit::singleline(&mut self.state.query)
                        .desired_width(176.)
                        .hint_text("Rechercher…")
                        .margin(8),
                );
                if self.state.focus_search {
                    f.request_focus();
                    self.state.focus_search = false
                }
                ComboBox::from_id_salt("project")
                    .width(151.)
                    .selected_text(if self.state.group.is_empty() {
                        "Tous les projets"
                    } else {
                        &self.state.group
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.state.group,
                            String::new(),
                            "Tous les projets",
                        );
                        for p in arr(&self.state.inv["projects"]) {
                            let name = s(&p["name"]);
                            ui.selectable_value(&mut self.state.group, name.to_string(), name);
                        }
                    });
                let labels = FILTERS;
                ComboBox::from_id_salt("state").width(133.).show_index(
                    ui,
                    &mut self.state.state,
                    labels.len(),
                    |i| labels[i],
                );
            });
        }
        let head = box_at(r, 1., 64., w - 2., 40.);
        ui.painter().rect_filled(head, 0, t.hover);
        let cols = [21., w * 0.36, w * 0.505, w * 0.592, w * 0.715];
        for (x, k) in cols
            .iter()
            .zip(["Conteneur", "État", "CPU", "Mémoire", "Ports"])
        {
            label(ui, at(r, *x, 84.), k, 12., t.muted, true)
        }
        right(ui, at(r, w - 23., 84.), "Actions", 12., t.muted, true);
        if list.is_empty() {
            centered(
                ui,
                at(r, w / 2., 138.),
                if self.state.pending.contains_key("inventory") {
                    "Lecture de Docker…"
                } else {
                    "Aucun conteneur à afficher."
                },
                14.,
                t.muted,
                false,
            )
        }
        let mut open = None;
        let mut action = None;
        for (i, c) in list.iter().take(n).enumerate() {
            let b = box_at(r, 1., 104. + 64. * i as f32, w - 2., 64.);
            if !ui.is_rect_visible(b) {
                continue;
            }
            let response = hit(ui, box_at(b, 0., 0., w - 146., 63.), ("row", i));
            if response.hovered() {
                ui.painter().rect_filled(b, 7, t.hover);
            }
            if response.clicked() {
                open = Some((*c, 0))
            }
            line(ui, b.left_top(), b.right_top(), t.line);
            let id = s(&c["id"]);
            let m = &self.state.live["containers"][short(id)];
            service_icon(
                ui,
                &format!("{} {}", s(&c["name"]), s(&c["image"])),
                at(b, 39., 32.),
            );
            ellipsis(
                ui,
                at(b, 69., 22.),
                cols[1] - 80.,
                s(&c["name"]),
                13.5,
                t.text,
                true,
            );
            ellipsis(
                ui,
                at(b, 69., 43.),
                cols[1] - 80.,
                s(&c["image"]),
                11.5,
                t.muted,
                false,
            );
            let (name, color) = status(c, t);
            pill(ui, at(b, cols[1], 19.), name, color);
            label(ui, at(b, cols[2], 32.), cpu(&m["cpu"]), 12.5, t.body, false);
            label(
                ui,
                at(b, cols[3], 32.),
                bytes(&m["ram"]),
                12.5,
                t.body,
                false,
            );
            let ports = arr(&c["ports"]);
            let port = ports
                .first()
                .map(|p| format!("{}:{}", p["host"], p["container"]))
                .unwrap_or_else(|| "—".into());
            let port_width = (w - cols[4] - 151.).max(60.);
            let port_size = ui
                .painter()
                .layout_no_wrap(port.clone(), font(12., true), t.primary)
                .size()
                .x;
            if port_size + 25. < port_width {
                let end = at(b, cols[4] + port_size + 13., 32.);
                if ports.len() > 1 {
                    centered(
                        ui,
                        end,
                        &format!("+{}", ports.len() - 1),
                        11.,
                        t.primary,
                        true,
                    );
                } else if ports.len() == 1 {
                    icon(ui, "ExternalLink", end, 13., t.primary);
                }
            }
            ellipsis(
                ui,
                at(b, cols[4], 32.),
                port_width,
                &port,
                12.,
                t.primary,
                true,
            );
            ui.push_id(id, |ui| {
                let p = b.right_center() - vec2(128., 0.);
                if tool(ui, t, p, "ScrollText", "Journaux") {
                    open = Some((*c, 1))
                }
                if tool(ui, t, p + vec2(32., 0.), "SquareTerminal", "Terminal") {
                    open = Some((*c, 2))
                }
                if tool(
                    ui,
                    t,
                    p + vec2(64., 0.),
                    if running(c) { "Square" } else { "Play" },
                    if running(c) { "Arrêter" } else { "Démarrer" },
                ) {
                    action = Some((*c).clone())
                }
                if tool(ui, t, p + vec2(96., 0.), "MoreHorizontal", "Plus d’actions") {
                    open = Some((*c, 0))
                }
            });
        }
        if let Some((c, i)) = open {
            let c = c.clone();
            self.open_service(&c, i)
        }
        if let Some(c) = action {
            self.act(&c, if running(&c) { "stop" } else { "start" })
        }
    }
    fn performance(&mut self, ui: &mut Ui, t: Theme) {
        let inv = &self.state.inv;
        let c = arr(&inv["containers"])
            .iter()
            .find(|c| s(&c["id"]) == self.state.source);
        let mut src = self.state.source.clone();
        let mut settings = false;
        ui.horizontal(|ui| {
            ComboBox::from_id_salt("per-source")
                .width(236.)
                .selected_text(c.map(|v| s(&v["name"])).unwrap_or("Serveur complet"))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut src, String::new(), "Serveur complet");
                    for v in arr(&inv["containers"]) {
                        ui.selectable_value(&mut src, s(&v["id"]).to_owned(), s(&v["name"]));
                    }
                });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                settings = btn(ui, "Suivi continu")
            });
        });
        if src != self.state.source {
            self.state.source = src;
            self.new_history();
            // The new selection, its tiles and graph must be painted together.
            ui.ctx().request_repaint();
            return;
        }
        let v = &self.state.live;
        let m = if c.is_some() {
            &v["containers"][short(&self.state.source)]
        } else {
            v
        };
        let fields = [
            ("Processeur", cpu(&m["cpu"])),
            ("Mémoire", bytes(&m["ram"])),
            ("Réception", rate(&m["rx"])),
            ("Émission", rate(&m["tx"])),
            ("Lecture", rate(&m["read"])),
            ("Écriture", rate(&m["write"])),
            if c.is_some() {
                ("Limite mémoire", bytes(&m["ramTotal"]))
            } else {
                (
                    "Température",
                    m["temp"]
                        .as_f64()
                        .map(|v| format!("{} °C", number(v)))
                        .unwrap_or_else(|| "—".into()),
                )
            },
            if let Some(c) = c {
                ("État", status(c, t).0.to_owned())
            } else {
                ("Espace utilisé", bytes(&m["disk"]))
            },
        ];
        let row = ui.allocate_space(vec2(ui.available_width(), 208.)).1;
        let w = (row.width() - 45.) / 4.;
        for (i, (k, value)) in fields.iter().enumerate() {
            let card = box_at(
                row,
                (i % 4) as f32 * (w + 15.),
                (i / 4) as f32 * 111.,
                w,
                96.,
            );
            t.card(ui, card);
            label(ui, at(card, 18., 25.), k, 13., t.muted, false);
            label(ui, at(card, 18., 62.), value, 21., t.text, true);
        }

        let r = ui.allocate_space(vec2(ui.available_width(), 365.)).1;
        self.graph(ui, t, r);
        if let Some(e) = self.state.errors.get("history") {
            ui.colored_label(t.muted, e);
        }
        ui.label(self.state.coverage_label());
        ui.label(
            "Traits verticaux vers les pics. Pour un conteneur, 100 % de CPU correspond à un cœur.",
        );
        if settings {
            self.go(Page::Settings)
        }
    }
    fn projects(&mut self, ui: &mut Ui, t: Theme) {
        let inv = &self.state.inv;
        if s(&inv["compose"]).is_empty() {
            ui.label("Docker Compose v2 est introuvable sur le serveur.");
        }
        if arr(&inv["projects"]).is_empty() {
            ui.label("Aucun projet détecté.");
        }
        let mut selected = None;
        let mut service = None;
        for p in arr(&inv["projects"]) {
            let members = arr(&inv["containers"])
                .iter()
                .filter(|c| c["project"] == p["name"])
                .collect::<Vec<_>>();
            let w = ui.available_width();
            let r = ui
                .allocate_space(vec2(w, 116. + members.len() as f32 * 49.))
                .1;
            t.card(ui, r);
            icon(ui, "FolderGit2", at(r, 32., 35.), 24., t.primary);
            ellipsis(
                ui,
                at(r, 57., 23.),
                w - 170.,
                s(&p["name"]),
                17.,
                t.text,
                true,
            );
            label(ui, at(r, 57., 46.), s(&p["status"]), 12., t.muted, false);
            right(ui, at(r, w - 23., 33.), "Gérer  ›", 14., t.primary, true);
            let title = box_at(r, 0., 0., w, 68.);
            if hit(ui, title, ("edit", s(&p["name"]))).clicked() {
                selected = Some(p.clone())
            }
            for (i, c) in members.into_iter().enumerate() {
                let row = box_at(r, 0., 68. + i as f32 * 49., w, 49.);
                line(ui, row.left_top(), row.right_top(), t.line);
                service_icon(ui, s(&c["name"]), at(row, 32., 24.));
                ellipsis(
                    ui,
                    at(row, 60., 24.),
                    w - 225.,
                    s(&c["name"]),
                    13.,
                    t.body,
                    true,
                );
                let (name, color) = status(c, t);
                pill(ui, at(row, w - 148., 12.), name, color);
                if hit(ui, row, ("service", s(&c["id"]))).clicked() {
                    service = Some(c.clone())
                }
            }
            let footer = box_at(r, 0., r.height() - 48., w, 48.);
            line(ui, footer.left_top(), footer.right_top(), t.line);
            ellipsis(
                ui,
                at(footer, 19., 24.),
                w - 40.,
                p["files"][0].as_str().unwrap_or("Source inconnue"),
                12.,
                t.muted,
                false,
            );
        }
        if let Some(p) = selected {
            self.open_editor(Some(&p))
        }
        if let Some(c) = service {
            self.open_service(&c, 0)
        }
    }
    fn storage(&mut self, ui: &mut Ui, t: Theme) {
        telemetry::volume_cards(ui, t, &self.state.live);
        if let Some(e) = self.state.errors.get("storage") {
            ui.colored_label(Theme::new(ui.visuals().dark_mode).danger(), e);
            return;
        }
        let st = &mut self.state;
        let v = &st.storage;
        if v.is_null() {
            ui.spinner();
            return;
        }
        for d in arr(&v["disks"]) {
            t.panel().show(ui, |ui| {
                ui.set_width(ui.available_width());
                heading(ui, s(&d["path"]));
                let x = d["used"].as_f64().unwrap_or_default()
                    / d["total"].as_f64().unwrap_or(1.).max(1.);
                ui.add(ProgressBar::new(x as f32).fill(BLUE).desired_height(9.));
                ui.label(format!(
                    "{} / {}      ·      {}",
                    bytes(&d["used"]),
                    bytes(&d["total"]),
                    percent(Some(100. * x))
                ));
            });
        }
        ui.horizontal(|ui| {
            for (flag, k, name) in [(false, "volumes", "Volumes"), (true, "images", "Images")] {
                ui.selectable_value(
                    &mut st.images,
                    flag,
                    format!("{name} ({})", arr(&v[k]).len()),
                );
            }
        });
        let rows = arr(&v[if st.images { "images" } else { "volumes" }]);
        let w = ui.available_width();
        let r = ui.allocate_space(vec2(w, 48. + 46. * rows.len() as f32)).1;
        t.card(ui, r);
        for (j, key) in [
            "Nom",
            if st.images { "Identifiant" } else { "Pilote" },
            "Taille",
            "Conteneurs",
        ]
        .iter()
        .enumerate()
        {
            label(
                ui,
                at(r, [18., w * 0.5, w * 0.7, w * 0.84][j], 24.),
                key,
                13.,
                t.muted,
                true,
            )
        }
        for (i, x) in rows.iter().enumerate() {
            let y = 48. + 46. * i as f32;
            line(ui, at(r, 0., y), at(r, w, y), t.line);
            let name = s(&x["name"]);
            let id = s(&x["id"]).trim_start_matches("sha256:");
            ellipsis(
                ui,
                at(r, 18., y + 23.),
                w * 0.47 - 18.,
                name,
                13.,
                t.text,
                true,
            );
            ui.interact(
                box_at(r, 0., y, w * 0.5, 46.),
                ui.id().with(i),
                Sense::hover(),
            )
            .on_hover_text(name);
            label(
                ui,
                at(r, w * 0.5, y + 23.),
                if st.images {
                    short(id)
                } else {
                    s(&x["driver"])
                },
                13.,
                t.body,
                false,
            );
            label(
                ui,
                at(r, w * 0.7, y + 23.),
                bytes(&x["size"]),
                13.,
                t.body,
                false,
            );
            label(
                ui,
                at(r, w * 0.84, y + 23.),
                x["refs"].to_string(),
                13.,
                t.body,
                false,
            );
        }
    }
    fn settings(&mut self, ui: &mut Ui, t: Theme) -> bool {
        #[cfg(target_os = "android")]
        if self.demo() {
            self.notification_settings(ui, t);
        }
        let mut logout = false;
        t.panel().show(ui, |ui| {
            let info = &self.state.inv;
            ui.set_width(ui.available_width());
            heading(
                ui,
                if self.demo() {
                    "Connexion simulée"
                } else {
                    if self.on_api() {
                        "API HTTPS"
                    } else {
                        "Connexion SSH"
                    }
                },
            );
            for (k, v) in [
                ("Serveur", s(&info["hostname"]).to_string()),
                (
                    "Compte",
                    format!(
                        "{}@{}",
                        if self.demo() { "root" } else { &self.form.user },
                        self.host()
                    ),
                ),
                (
                    if self.on_api() {
                        "Port HTTPS"
                    } else {
                        "Port SSH"
                    },
                    if self.demo() {
                        "22".into()
                    } else {
                        self.form.port.clone()
                    },
                ),
                (
                    "Droits",
                    if self.demo() {
                        "Simulation"
                    } else {
                        self.form.access.label()
                    }
                    .into(),
                ),
                ("Docker Engine", s(&info["engine"]).to_string()),
                ("Docker Compose", s(&info["compose"]).to_string()),
            ] {
                let r = ui.allocate_space(vec2(ui.available_width(), 20.)).1;
                label(ui, r.left_center(), k, 13., t.muted, false);
                right(ui, r.right_center(), v, 13., t.text, true);
            }
            self.account_settings(ui);
            logout = btn(ui, "Déconnexion");
        });
        self.api_settings(ui, t);
        self.ssh_root_settings(ui, t);
        self.operations_ui(ui, t);
        #[cfg(target_os = "android")]
        if !self.demo() {
            self.notification_settings(ui, t);
        }
        t.panel().show(ui,|ui|{
        ui.set_width(ui.available_width());heading(ui,"Suivi continu");
        ui.label("Un relevé par minute pendant 7 jours, puis moyennes, pics et couverture par heure jusqu’à 30 jours. La collecte continue quand le PC est éteint.");
        let c=&self.state.collector;
        if let Some(error)=self.state.errors.get("collector"){ui.colored_label(Theme::new(ui.visuals().dark_mode).danger(),error);}
        if !c.is_null(){
            ui.colored_label(if c["active"]==true && c["fresh"]==true{t.green}else if c["active"]==true{if t.dark{rgb(0xff9aa9)}else{RED}}else{t.muted},s(&c["detail"]));
            if c["last"].is_number(){ui.label(format!("Dernier relevé le {}",clock(&c["last"],"%d/%m/%Y à %H:%M")));}
            let installed=c["installed"]==true;let caption=if installed{"Mettre à jour"}else{"Installer le collecteur"};
            ui.add_enabled_ui(!self.busy(),|ui|ui.horizontal(|ui|{
                if primary(ui,caption){self.ask("Activer la collecte continue ?","Le collecteur Rust et son minuteur systemd seront installés sur le serveur avec les droits root. La base SQLite existante sera conservée. Aucun port ne sera ouvert.",caption,"collector",json!({"action":"install"}),false)}
                if installed&&btn(ui,"Désinstaller"){self.ask("Désinstaller le collecteur ?","La minuterie et les fichiers du service seront retirés. L’historique sera conservé.","Désinstaller","collector",json!({"action":"uninstall"}),true)}
            }));
        }
        if self.state.pending.contains_key("collector"){ui.spinner();}
    });
        t.panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            heading(ui, "Apparence");
            if btn(
                ui,
                if self.dark {
                    "Passer en mode clair"
                } else {
                    "Passer en mode sombre"
                },
            ) {
                self.toggle()
            }
        });
        logout
    }
}
fn value_height(small: bool) -> f32 {
    if small { 82. } else { 100. }
}
