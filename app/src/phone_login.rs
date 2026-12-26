//! Compact connection form. The optional Android vault is only populated after a successful login.
use super::*;
#[cfg(target_os = "android")]
use zeroize::Zeroize;

const HELP_NETWORK: &str = "Indiquez l’adresse IP de votre serveur Linux et un compte autorisé à gérer Docker. Privilégiez une clé SSH. Le port Docker n’a pas besoin d’être exposé.";
const HELP_TRUST: &str = "Vérifiez l’empreinte sur le serveur avant d’accepter la première connexion. Sélectionnez « Standard puis root » si le serveur refuse une connexion directe de root.";

// Reveal the active field as the IME changes the visible area. Repeating
// this every frame would undo a user's drag to another field lower down.
fn reveal_input(field: &Response) {
    if !field.has_focus() {
        return;
    }
    let area = field.ctx.content_rect();
    let changed = field.ctx.data_mut(|data| {
        let id = field.id.with("last-visible-area");
        let previous = data.get_temp::<Rect>(id);
        data.insert_temp(id, area);
        previous != Some(area)
    });
    if changed || field.gained_focus() {
        field.scroll_to_me(None);
    }
}

pub(super) fn entry(
    ui: &mut Ui,
    title: &str,
    value: &mut String,
    hint: &str,
    hidden: bool,
) -> Response {
    ui.label(RichText::new(title).font(font(13., true)));
    let field = ui.add(
        TextEdit::singleline(value)
            .hint_text(hint)
            .password(hidden)
            .margin(Margin::symmetric(10, 12))
            .desired_width(f32::INFINITY)
            .id_salt(title),
    );
    reveal_input(&field);
    field
}

impl Pilot {
    pub(super) fn phone_login(&mut self, ctx: &Context, t: Theme) {
        let mut api = false;
        let mut connect = false;
        let mut demo = false;
        #[cfg(target_os = "android")]
        let mut unlock = false;
        #[cfg(target_os = "android")]
        let mut forget = false;
        #[cfg(target_os = "android")]
        let saved = self.vault.saved();
        #[cfg(not(target_os = "android"))]
        let saved = false;
        let form = &mut self.form;
        #[cfg(target_os = "android")]
        if let Some(picked) = android::take_ssh_key() {
            match picked {
                Ok(key) if form.by_key && !form.loading => {
                    form.key.zeroize();
                    form.key = key;
                    form.error.clear();
                }
                Ok(mut key) => key.zeroize(),
                Err(error) => form.error = error,
            }
        }
        CentralPanel::default()
            .frame(Frame::new().fill(t.bg))
            .show(ctx, |ui| {
                let bounds = ctx.content_rect().shrink2(vec2(16., 0.));
                // Only the scroll area follows IME insets. Keep decoration
                // breakpoints stable so tapping a field doesn't move it twice.
                let layout_height = ctx.viewport_rect().height();
                let small = layout_height < 735.;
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
                            top.right_center() - vec2(24., 0.),
                            vec2(48., 48.),
                        );
                        icon(ui, "CircleHelp", help.center(), 22., t.muted);
                        if hit(ui, help, "help").clicked() {
                            form.help = !form.help;
                        }
                        let test = Rect::from_center_size(top.right_center() - vec2(82., 0.), vec2(65., 48.));
                        centered(ui, test.center(), "Démo", 14., t.primary, true);
                        if !form.loading && hit(ui, test, "demo").clicked() {demo = true;}
                        if form.help {
                            ui.label(HELP_NETWORK);
                            ui.label(HELP_TRUST);
                        }
                        #[cfg(target_os = "android")]
                        if self.vault.saved() && !form.loading {
                            unlock = mobile::action(ui,"Se connecter par empreinte",Some(BLUE));
                            forget = ui.link("Oublier cette connexion").clicked();
                            if !self.vault.error.is_empty() {ui.colored_label(t.primary, &self.vault.error);}
                        }
                        if !small && form.access == access::Mode::Direct && !saved {
                            let compact = layout_height < 785.;
                            let banner = ui.allocate_space(vec2(w, if compact {76.} else {123.})).1;
                            ui.painter().rect_filled(
                                banner,
                                17,
                                if t.dark { rgb(0x1e355c) } else { rgb(0xdeebff) },
                            );
                            let bg = if t.dark { WHITE } else { rgb(0x18386d) };
                            let y = if compact {26.} else {42.};
                            label(ui, at(banner, 17., y), "Votre serveur,", 18., bg, true);
                            label(ui, at(banner, 17., y + 24.), "en un coup d’œil.", 18., bg, true);
                            if !compact {
                                icon(ui, "LockKeyhole", at(banner, 24., 94.), 14., bg);
                                label(ui, at(banner, 36., 94.), "SSH chiffré", 12., bg, false);
                            }
                            let width = (w - 170.).clamp(0.,banner.height()/0.73);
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
                            ui.spacing_mut().interact_size.y = 48.;
                            ui.horizontal_wrapped(|ui|{
                                // Leave all three controls on one line on 320-point phones.
                                // A wrapped header would push the account selector down.
                                let compact = ui.available_width() < 285.;
                                heading(ui, if compact {"Accès SSH"} else {"Connexion SSH"});
                                if ui.add_enabled(!form.loading,Button::new("Profils")).clicked(){form.open_profiles();}
                                api=ui.add_enabled(!form.loading,Button::new("API").min_size(vec2(48.,48.))).clicked();
                            });
                            ui.add_enabled_ui(!form.loading, |ui| {
                                let access = ui.allocate_space(vec2(ui.available_width(), 48.)).1;
                                form.access_tabs(ui,t,access);
                                if form.access==access::Mode::Observe{ui.small(access::OBSERVE_HELP);}
                                if form.rotation.is_some(){ui.label("Réassociation en attente · Profils pour annuler");}
                                if !form.name.is_empty(){ui.small(format!("Profil · {}",form.name));}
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
                                let direct = form.access == access::Mode::Direct;
                                entry(ui, if direct {"Identifiant SSH"} else {"Compte standard"}, &mut form.user, if direct {"root"} else {"alex"}, false);
                                ui.add_space(3.);
                                let tabs = ui.allocate_space(vec2(ui.available_width(), 54.)).1;
                                ui.painter()
                                    .rect(tabs, 11, t.bg, (1., t.line), StrokeKind::Inside);
                                for (i, title) in ["Mot de passe", "Clé SSH"].iter().enumerate() {
                                    let half = tabs.width() / 2.;
                                    let b = box_at(tabs, i as f32 * half + 3., 3., half - 6., 48.);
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
                                        form.set_key_auth(i == 1);
                                    }
                                }
                                if form.by_key {
                                    #[cfg(target_os = "android")]
                                    {
                                        if mobile::action(ui,if form.key.is_empty(){"Importer la clé SSH"} else {"Remplacer la clé importée"},Some(BLUE))
                                            && !android::pick_ssh_key()
                                        {
                                            form.error="Sélecteur de fichiers indisponible.".into();
                                        }
                                        if ui
                                            .add_sized(
                                                [ui.available_width(), 48.],
                                                Button::new(if form.key.is_empty() {
                                                    "Coller la clé privée SSH"
                                                } else {
                                                    "Remplacer par collage"
                                                }),
                                            )
                                            .clicked()
                                        {
                                            if let Some(key) = android::paste() {
                                                form.key.zeroize();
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
                                        form.password.zeroize();
                                        form.password = password;
                                    }
                                });
                                if form.access.elevated() {
                                    ui.separator();
                                    let line = ui.allocate_space(vec2(ui.available_width(), 48.)).1;
                                    label(ui, line.left_center(), "Passage root", 13., t.text, true);
                                    let right = line.right_center();
                                    ui.painter().rect_filled(rect(right - vec2(147., 19.),147.,38.),9,t.soft);
                                    form.access_button(ui,t,rect(right-vec2(151.,24.),146.,48.));
                                    if form.access == access::Mode::Su {
                                        ui.small("La connexion SSH se fait d’abord avec le compte standard, puis avec su - root.");
                                    } else if form.access == access::Mode::Sudo && !form.by_key {
                                        ui.checkbox(&mut form.separate_password, "Mot de passe sudo distinct");
                                    }
                                    if form.needs_prompt() {
                                        ui.label(RichText::new(if form.access == access::Mode::Su {"Mot de passe root"} else {"Mot de passe sudo"}).font(font(13., true)));
                                        ui.horizontal(|ui|{
                                            let extra = if cfg!(target_os = "android") {76.} else {0.};
                                            let secret = ui.add(TextEdit::singleline(&mut form.admin_password)
                                                .id_salt("elevated-secret").password(true).margin(Margin::symmetric(10,12))
                                                .desired_width((ui.available_width()-extra-20.).max(60.)));
                                            reveal_input(&secret);
                                            connect |= secret.lost_focus() && ctx.input(|i|i.key_pressed(Key::Enter));
                                            #[cfg(target_os = "android")]
                                            if btn(ui,"Coller") && let Some(password) = android::paste() {
                                                form.admin_password.zeroize();
                                                form.admin_password = password;
                                            }
                                        });
                                    }
                                }
                                #[cfg(target_os = "android")]
                                self.vault.enrollment_ui(ui);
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
                                        [ui.available_width(), 48.],
                                        Button::new(RichText::new(label).color(WHITE).size(15.))
                                            .fill(BLUE)
                                            .corner_radius(11),
                                    )
                                    .clicked();
                            });
                        });
                        ui.add_space(16.);
                    });
            });
        if api {
            self.open_api();
            return;
        }
        #[cfg(target_os = "android")]
        if forget {
            self.ask_forget();
            return;
        }
        #[cfg(target_os = "android")]
        if unlock {
            self.begin_unlock();
            return;
        }
        if demo {
            form.clear_credentials();
            self.state.demo = Some(Default::default());
            ctx.request_repaint();
        } else if connect {
            self.login()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Event;

    #[test]
    fn touch_both_accounts_without_hitting_system_bars() {
        for (width, height, tab_y) in [(390., 844., 273.), (320., 640., 140.)] {
            let ctx = Context::default();
            let mut app = Pilot::new(&ctx);
            app.form = Login {
                user: "root".into(),
                port: "22".into(),
                ..Default::default()
            };
            let mut time = 0.;
            let mut frame = |app: &mut Pilot, events| {
                time += 0.05;
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, height))),
                    safe_area_insets: Some(SafeAreaInsets(epaint::MarginF32 {
                        top: 31.,
                        bottom: 24.,
                        ..Default::default()
                    })),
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
                for _ in 0..3 {
                    frame(app, vec![]);
                }
            };
            tap(&mut app, width * 0.68, tab_y + 31.);
            assert_eq!(app.form.access, access::Mode::Su);
            assert!(app.form.user.is_empty());
            assert!(app.form.needs_prompt());
            tap(&mut app, width * 0.26, 171.);
            assert_eq!(app.form.access, access::Mode::Direct);
            tap(&mut app, width - 96., 61.);
            assert!(app.demo());
            tap(&mut app, width - 29., 14.);
            assert!(app.state.page == Page::Home);
            tap(&mut app, width * 0.3, height - 9.);
            assert!(app.state.page == Page::Home);
            tap(&mut app, width * 0.3, height - 48.);
            assert!(app.state.page == Page::Containers);
        }
    }
}

#[cfg(test)]
mod profile_flow {
    use super::*;
    use egui::{Event, epaint::Shape};

    fn labels(shapes: &[Shape], out: &mut Vec<(String, Pos2)>) {
        for shape in shapes {
            match shape {
                Shape::Text(t) => {
                    out.push((t.galley.job.text.clone(), t.pos + t.galley.size() * 0.5))
                }
                Shape::Vec(group) => labels(group, out),
                _ => (),
            }
        }
    }

    #[test]
    fn new_observer_opens_profiles_and_returns_to_login_after_demo() {
        let ctx = Context::default();
        let mut app = Pilot::new(&ctx);
        app.form = Login::from_profile(&V::Null);
        let mut time = 0.;
        let mut draw = |app: &mut Pilot, events| {
            time += 0.05;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(390., 844.))),
                safe_area_insets: Some(SafeAreaInsets(epaint::MarginF32 {
                    top: 31.,
                    bottom: 24.,
                    ..Default::default()
                })),
                time: Some(time),
                events,
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| app.draw(ctx));
            let shapes = output
                .shapes
                .into_iter()
                .map(|shape| shape.shape)
                .collect::<Vec<_>>();
            let mut found = Vec::new();
            labels(&shapes, &mut found);
            found
        };
        let mut tap = |app: &mut Pilot, label: &str| {
            for _ in 0..5 {
                draw(app, vec![]);
            }
            let visible = draw(app, vec![]);
            let pos = visible
                .iter()
                .find(|(t, _)| t == label)
                .map(|p| p.1)
                .unwrap_or_else(|| panic!("missing {label}"));
            assert!(
                pos.y > 31. && pos.y < 820. && pos.x > 0. && pos.x < 390.,
                "{label}: {pos:?}"
            );
            draw(app, vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                draw(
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
                draw(app, vec![]);
            }
        };
        assert_eq!(app.form.access, access::Mode::Observe);
        assert!(app.form.by_key);
        tap(&mut app, "Profils");
        assert!(app.form.profiles.is_some());
        tap(&mut app, "Revenir au formulaire");
        assert!(app.form.profiles.is_none());
        tap(&mut app, "Standard puis root");
        assert_eq!(app.form.access, access::Mode::Su);
        assert!(app.form.user.is_empty());
        tap(&mut app, "Lecture");
        assert_eq!(app.form.access, access::Mode::Observe);
        tap(&mut app, "Démo");
        assert!(app.demo());
        app.go(Page::Settings);
        tap(&mut app, "Quitter la démo");
        assert!(!app.demo());
        assert!(app.state.remote.is_none());
        assert!(app.form.key.is_empty() && app.form.password.is_empty());
        tap(&mut app, "Démo");
        assert!(app.demo());
    }
}
