//! Compact connection form. Secret material is kept in memory only.
use super::*;

const HELP_NETWORK: &str = "Indiquez l’adresse IP de votre serveur Linux et un compte autorisé à gérer Docker. Privilégiez une clé SSH. Le port Docker n’a pas besoin d’être exposé.";
const HELP_TRUST: &str = "Vérifiez l’empreinte sur le serveur avant d’accepter la première connexion. Seuls le profil et l’empreinte sont mémorisés.";

fn entry(ui: &mut Ui, title: &str, value: &mut String, hint: &str, hidden: bool) -> Response {
    ui.label(RichText::new(title).font(font(13., true)));
    let field = ui.add(
        TextEdit::singleline(value)
            .hint_text(hint)
            .password(hidden)
            .margin(Margin::symmetric(10, 12))
            .desired_width(f32::INFINITY)
            .id_salt(title),
    );
    if field.has_focus() {
        field.scroll_to_me(None);
    }
    field
}

impl Pilot {
    pub(super) fn phone_login(&mut self, ctx: &Context, t: Theme) {
        let mut connect = false;
        let mut demo = false;
        let form = &mut self.form;
        CentralPanel::default()
            .frame(Frame::new().fill(t.bg))
            .show(ctx, |ui| {
                let bounds = ctx.content_rect().shrink2(vec2(16., 0.));
                let small = bounds.height() < 695.;
                let w = bounds.width().min(456.);
                let mut view = child(
                    ui,
                    Rect::from_center_size(bounds.center(), vec2(w, bounds.height())),
                    "phone-login",
                );
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(&mut view, |ui| {
                        ui.set_width(w);
                        let top = ui.allocate_space(vec2(w, 60.)).1;
                        brand(ui, t, top.left_center() - vec2(0., 18.));
                        let help = Rect::from_center_size(
                            top.right_center() - vec2(21., 0.),
                            vec2(44., 44.),
                        );
                        icon(ui, "CircleHelp", help.center(), 22., t.muted);
                        if hit(ui, help, "help").clicked() {
                            form.help = !form.help;
                        }
                        if form.help {
                            ui.label(HELP_NETWORK);
                            ui.label(HELP_TRUST);
                        }
                        if !small {
                            let banner = ui.allocate_space(vec2(w, 123.)).1;
                            ui.painter().rect_filled(
                                banner,
                                17,
                                if t.dark { rgb(0x1e355c) } else { rgb(0xdeebff) },
                            );
                            let bg = if t.dark { WHITE } else { rgb(0x18386d) };
                            label(ui, at(banner, 17., 42.), "Votre serveur,", 18., bg, true);
                            label(ui, at(banner, 17., 66.), "en un coup d’œil.", 18., bg, true);
                            icon(ui, "LockKeyhole", at(banner, 24., 94.), 14., bg);
                            label(ui, at(banner, 36., 94.), "SSH chiffré", 12., bg, false);
                            let width = (w - 163.).min(166.);
                            art(
                                ui,
                                Rect::from_center_size(
                                    banner.right_center() - vec2(width / 2., 0.),
                                    vec2(width, width * 0.73),
                                ),
                            );
                        }
                        t.panel().inner_margin(16).show(ui, |ui| {
                            ui.set_width(w - 34.);
                            ui.spacing_mut().item_spacing = vec2(8., 8.);
                            ui.spacing_mut().interact_size.y = 42.;
                            heading(ui, "Connectez votre serveur");
                            ui.add_enabled_ui(!form.loading, |ui| {
                                ui.horizontal_top(|ui| {
                                    let width = ui.available_width() - 83.;
                                    ui.vertical(|ui| {
                                        ui.set_width(width);
                                        entry(
                                            ui,
                                            "Adresse IP",
                                            &mut form.host,
                                            "192.168.1.42",
                                            false,
                                        );
                                    });
                                    ui.vertical(|ui| {
                                        ui.set_width(75.);
                                        entry(ui, "Port", &mut form.port, "22", false);
                                    });
                                });
                                let top_right = ui.available_rect_before_wrap().right_top();
                                entry(ui, "Identifiant", &mut form.user, "root", false);
                                let width = (ui.available_width() - 77.).clamp(112., 155.);
                                form.access_button(
                                    ui,
                                    t,
                                    rect(top_right - vec2(width, 5.), width, 26.),
                                );
                                ui.add_space(3.);
                                let tabs = ui.allocate_space(vec2(ui.available_width(), 46.)).1;
                                ui.painter()
                                    .rect(tabs, 11, t.bg, (1., t.line), StrokeKind::Inside);
                                for (i, title) in ["Mot de passe", "Clé SSH"].iter().enumerate() {
                                    let half = tabs.width() / 2.;
                                    let b = box_at(tabs, i as f32 * half + 3., 3., half - 6., 40.);
                                    let active = form.by_key == (i == 1);
                                    if active {
                                        ui.painter().rect(
                                            b,
                                            8,
                                            t.panel_bg,
                                            (1., t.line),
                                            StrokeKind::Inside,
                                        );
                                    }
                                    centered(
                                        ui,
                                        b.center(),
                                        title,
                                        13.,
                                        if active { t.primary } else { t.muted },
                                        true,
                                    );
                                    if hit(ui, b, ("method", i)).clicked() && !active {
                                        form.by_key = i == 1;
                                        form.password.clear();
                                        form.key.clear();
                                        form.show = false;
                                    }
                                }
                                if form.by_key {
                                    #[cfg(target_os = "android")]
                                    {
                                        if ui
                                            .add_sized(
                                                [ui.available_width(), 44.],
                                                Button::new(if form.key.is_empty() {
                                                    "Coller la clé privée SSH"
                                                } else {
                                                    "Clé chargée · Remplacer"
                                                }),
                                            )
                                            .clicked()
                                        {
                                            if let Some(key) = android::paste() {
                                                form.key = key
                                            } else {
                                                form.error =
                                                    "Aucune clé dans le presse-papiers.".into()
                                            }
                                        }
                                        ui.small("Videz le presse-papiers après le collage.");
                                    }
                                    #[cfg(not(target_os = "android"))]
                                    if btn(
                                        ui,
                                        if form.key.is_empty() {
                                            "Choisir la clé privée SSH"
                                        } else {
                                            "Changer de clé"
                                        },
                                    ) && let Some(file) = rfd::FileDialog::new().pick_file()
                                    {
                                        form.key = file.display().to_string()
                                    }
                                }
                                let pw = entry(
                                    ui,
                                    if form.by_key {
                                        "Phrase secrète (facultative)"
                                    } else {
                                        "Mot de passe SSH"
                                    },
                                    &mut form.password,
                                    "",
                                    !form.show,
                                );
                                if pw.lost_focus() && ctx.input(|i| i.key_pressed(Key::Enter)) {
                                    connect = true;
                                }
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut form.show, "Afficher");
                                    #[cfg(target_os = "android")]
                                    if btn(ui, "Coller")
                                        && let Some(password) = android::paste()
                                    {
                                        form.password = password;
                                    }
                                });
                            });
                            if !form.error.is_empty() {
                                ui.colored_label(
                                    if t.dark { rgb(0xffa0b0) } else { RED },
                                    &form.error,
                                );
                            }
                            let label = if form.loading {
                                "Connexion…"
                            } else {
                                "Se connecter"
                            };
                            ui.add_enabled_ui(!form.loading, |ui| {
                                connect |= ui
                                    .add_sized(
                                        [ui.available_width(), 47.],
                                        Button::new(RichText::new(label).color(WHITE).size(15.))
                                            .fill(BLUE)
                                            .corner_radius(11),
                                    )
                                    .clicked();
                            });
                        });
                        ui.add_enabled_ui(!form.loading, |ui| {
                            demo = ui
                                .add_sized(
                                    [w, 45.],
                                    Button::new(
                                        RichText::new("Explorer la démo   ›")
                                            .color(t.primary)
                                            .size(14.),
                                    )
                                    .frame(false),
                                )
                                .clicked();
                        });
                        ui.add_space(16.);
                    });
            });
        if demo {
            form.clear_credentials();
            self.state.demo = Some(Default::default());
            ctx.request_repaint();
        } else if connect {
            self.login()
        }
    }
}
