//! The SSH account is distinct from the optional elevation to root.
use super::*;
use zeroize::Zeroize;

#[derive(Default, Debug, Copy, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum Mode {
    #[default]
    Direct,
    Observe,
    Sudo,
    NoPassword,
    Su,
}

impl Mode {
    pub(super) fn elevated(self) -> bool {
        matches!(self, Self::Su | Self::Sudo | Self::NoPassword)
    }
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Direct => "Accès direct",
            Self::Observe => "Lecture seule",
            Self::Sudo => "Root via sudo",
            Self::NoPassword => "Root via sudo -n",
            Self::Su => "Root via su",
        }
    }

    fn method(self) -> &'static str {
        match self {
            Self::Direct | Self::Observe => "none",
            Self::Sudo | Self::NoPassword => "sudo",
            Self::Su => "su",
        }
    }
}

impl Login {
    pub(super) fn select_access(&mut self, mode: Mode) {
        if self.access == mode {
            return;
        }
        self.admin_password.zeroize();
        self.separate_password = false;
        self.error.clear();
        if self.access == Mode::Observe || mode == Mode::Observe {
            self.clear_credentials();
            self.by_key = mode == Mode::Observe;
            self.user = if mode == Mode::Observe {
                "dockpilot-view".into()
            } else if mode == Mode::Direct {
                "root".into()
            } else {
                String::new()
            };
        }
        if mode != Mode::Direct && self.user.trim() == "root" {
            // Never reuse a root password or private key for another account.
            self.clear_credentials();
            self.user.clear();
        }
        self.access = mode;
    }

    pub(super) fn access_tabs(&mut self, ui: &Ui, t: Theme, tabs: Rect) {
        ui.painter()
            .rect(tabs, 11, t.bg, (1., t.line), StrokeKind::Inside);
        let w = tabs.width();
        let short = w < 262.;
        for (index, (title, mode, left, width)) in [
            ("Direct", Mode::Direct, 0., 0.27),
            (
                if short {
                    "Compte + root"
                } else {
                    "Standard puis root"
                },
                Mode::Su,
                0.27,
                0.47,
            ),
            ("Lecture", Mode::Observe, 0.74, 0.26),
        ]
        .into_iter()
        .enumerate()
        {
            let item = box_at(tabs, w * left, 0., w * width, tabs.height());
            let active = if mode == Mode::Su {
                self.access.elevated()
            } else {
                self.access == mode
            };
            let response = hit(ui, item, ("ssh-account", index));
            response.widget_info(|| {
                WidgetInfo::selected(WidgetType::SelectableLabel, true, active, title)
            });
            if active || response.hovered() {
                ui.painter()
                    .rect_filled(item.shrink(3.), 8, if active { t.soft } else { t.hover });
            }
            centered(
                ui,
                item.center(),
                title,
                if tabs.width() < 276. { 11.5 } else { 13. },
                if active { t.primary } else { t.body },
                true,
            );
            if response.clicked() && !active {
                self.select_access(mode);
            }
        }
    }

    pub(super) fn set_key_auth(&mut self, by_key: bool) {
        if self.by_key != by_key {
            self.clear_credentials();
            self.by_key = by_key;
        }
    }

    pub(super) fn access_button(&mut self, ui: &mut Ui, t: Theme, r: Rect) {
        let color = if self.access == Mode::Direct {
            t.primary
        } else {
            t.green
        };
        right(
            ui,
            r.right_center() - vec2(18., 0.),
            self.access.label(),
            12.,
            color,
            true,
        );
        icon(
            ui,
            "ChevronDown",
            r.right_center() - vec2(7., 0.),
            14.,
            color,
        );
        if hit(ui, r, "access-mode")
            .on_hover_text("Choisir les droits après connexion SSH")
            .clicked()
        {
            self.choose_access = true;
        }
    }
    fn reuse_ssh(&self) -> bool {
        self.access == Mode::Sudo && !self.by_key && !self.separate_password
    }
    pub(super) fn needs_prompt(&self) -> bool {
        self.access == Mode::Su || (self.access == Mode::Sudo && !self.reuse_ssh())
    }
    pub(super) fn access_parameters(&mut self) -> (&'static str, String) {
        let password = if self.needs_prompt() {
            std::mem::take(&mut self.admin_password)
        } else if self.reuse_ssh() {
            self.password.clone()
        } else {
            String::new()
        };
        (self.access.method(), password)
    }
    pub(super) fn clear_credentials(&mut self) {
        self.password.zeroize();
        self.key.zeroize();
        self.admin_password.zeroize();
        self.show = false;
    }
}

impl Pilot {
    pub(super) fn access_dialogs(&mut self, ctx: &Context, t: Theme) {
        self.profile_dialog(ctx, t);
        let f = &mut self.form;
        let width = (ctx.content_rect().width() - 64.).clamp(170., 414.);
        let height = (ctx.content_rect().height() - 65.).max(105.);
        if f.choose_access {
            let response = Modal::new(Id::new("ssh-access")).frame(t.panel()).show(ctx,|ui|{
                ui.set_width(width);
                ui.set_max_height(height);
                ui.spacing_mut().interact_size.y = 36.;
                ScrollArea::vertical().max_height(height).show(ui, |ui| {
                    heading(ui,"Après la connexion SSH");
                    ui.label("Si root ne peut pas se connecter directement, indiquez votre compte habituel comme identifiant SSH, puis choisissez la méthode autorisée sur votre serveur.");
                    ui.add_space(6.);
                    for (mode, name) in [
                        (Mode::Observe,"Lecture seule avec le compte dédié"),
                        (Mode::Direct,"Garder les droits du compte SSH"),
                        (Mode::Sudo,"Passer root avec sudo"),
                        (Mode::NoPassword,"sudo sans mot de passe"),
                        (Mode::Su,"Mot de passe root (su - root)"),
                    ] {
                        if ui.radio(f.access == mode, name).clicked() {f.select_access(mode);}
                    }
                    ui.separator();
                    match f.access {
                        Mode::Observe => {ui.label(OBSERVE_HELP);}
                        Mode::Direct => { ui.label("Ce compte doit avoir accès à Docker."); }
                        Mode::Sudo => {
                            if !f.by_key {
                                ui.checkbox(&mut f.separate_password, "Mot de passe sudo distinct");
                            }
                            ui.label(if f.reuse_ssh(){"Le mot de passe SSH sera aussi utilisé pour sudo."}else{"Le mot de passe sudo sera demandé à la connexion."});
                        }
                        Mode::NoPassword => { ui.label("Pour les comptes déjà autorisés à utiliser sudo -n sur le serveur."); }
                        Mode::Su => {ui.label("Entrez le mot de passe du compte root en plus de celui du compte standard.");}
                    }
                    ui.add_space(5.);
                    if primary(ui,"Terminé"){f.choose_access=false;}
                });
            });
            if response.should_close() {
                f.choose_access = false;
            }
        }
        if !f.prompt_access {
            return;
        }
        let mut accept = false;
        let response=Modal::new(Id::new("admin-password")).frame(t.panel()).show(ctx,|ui|{
            ui.set_width(width);
                ui.set_max_height(height);
            ui.spacing_mut().interact_size.y = 40.;
            ScrollArea::vertical().max_height(height).show(ui,|ui|{
                heading(ui, if f.access == Mode::Su {"Mot de passe root"}else{"Mot de passe sudo"});
                ui.label(format!("{}@{}  ·  root", f.user.trim(), f.host.trim()));
                let input=ui.add(TextEdit::singleline(&mut f.admin_password).password(true).desired_width(f32::INFINITY).margin(10));
                if f.focus_admin {
                    input.request_focus();
                    f.focus_admin = false;
                }
                ui.small("Transmis après vérification de l’identité SSH du serveur. Expiration après 15 minutes sans activité.");
                #[cfg(target_os = "android")]
                if btn(ui,"Coller") && let Some(password) = android::paste() {
                    f.admin_password.zeroize();
                    f.admin_password = password;
                }
                ui.horizontal_wrapped(|ui|{
                    if btn(ui,"Annuler"){f.prompt_access=false;}
                    ui.add_enabled_ui(!f.admin_password.is_empty(),|ui|{
                        accept=primary(ui,"Se connecter") || (ui.is_enabled() && input.lost_focus() && ctx.input(|i|i.key_pressed(Key::Enter)));
                    });
                });
            });
        });
        if accept && !f.admin_password.is_empty() {
            f.prompt_access = false;
            self.login();
        } else if !f.prompt_access || response.should_close() {
            f.admin_password.zeroize();
            f.prompt_access = false;
        }
    }
}

pub(crate) const OBSERVE_HELP: &str = "Lecture seule · Utilisez un compte dédié sans accès au groupe Docker. Le serveur doit disposer de la commande dockpilot-observer. Consultez le guide d’installation ou choisissez Direct pour administrer.";
pub(super) struct Rotation {
    host: String,
    port: String,
    old: String,
    new: String,
    checked: bool,
}
impl Rotation {
    pub(super) fn valid(&self, form: &Login) -> bool {
        self.checked
            && self.host == form.host.trim()
            && self.port == form.port
            && self.new.trim() != self.old
            && self.new.trim().strip_prefix("SHA256:").is_some_and(|p| {
                p.len() == 43
                    && p.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
            })
    }
    pub(super) fn pins(&self) -> V {
        json!({"old":self.old,"new":self.new.trim()})
    }
}
impl Login {
    pub(super) fn open_profiles(&mut self) {
        match remote::profiles() {
            Ok(profiles) => self.profiles = Some(profiles),
            Err(e) => self.error = e.to_string(),
        }
    }
}

impl Pilot {
    pub(super) fn login_target(&self) -> String {
        let f = &self.form;
        let name = if f.name.is_empty() {
            String::new()
        } else {
            format!("{} · ", f.name)
        };
        format!(
            "{name}{}@[{}]:{} · {}",
            f.user.trim(),
            f.host.trim(),
            f.port,
            f.access.label()
        )
    }

    fn profile_dialog(&mut self, ctx: &Context, t: Theme) {
        let form = &mut self.form;
        let Some(mut rows) = form.profiles.take() else {
            return;
        };
        let mut close = false;
        let width = (ctx.content_rect().width() - 60.).clamp(170., 465.);
        let height = (ctx.content_rect().height() - 64.).max(105.);
        let modal = Modal::new(Id::new("ssh-profiles")).frame(t.panel()).show(ctx,|ui|{
            ui.set_width(width);
            ui.spacing_mut().interact_size.y = 48.;
            ScrollArea::vertical().max_height(height).show(ui,|ui|{
                heading(ui,"Profils SSH");
                ui.label("Nom du profil actuel");
                ui.add(TextEdit::singleline(&mut form.name).char_limit(40)
                    .hint_text("Maison, sauvegardes…").desired_width(f32::INFINITY));
                ui.small("Le nom, le compte et l’adresse seront retenus après authentification. Les secrets ne figurent pas dans cette liste.");
                close = if form.rotation.is_some() {
                    form.rotation_ui(ui)
                } else {
                    form.profiles_ui(ui,&mut rows)
                };
            });
        });
        if modal.should_close() {
            form.rotation = None;
        } else if !close {
            form.profiles = Some(rows);
        }
    }
}

impl Login {
    fn rotation_ui(&mut self, ui: &mut Ui) -> bool {
        let Some(r) = &mut self.rotation else {
            return false;
        };
        ui.separator();
        ui.label(RichText::new(format!("Réassocier [{}]:{}", r.host, r.port)).strong());
        ui.label("Ancienne empreinte");
        ui.add(Label::new(RichText::new(&r.old).monospace()).wrap());
        ui.label("Nouvelle empreinte obtenue sur une console de confiance du serveur");
        if ui
            .add(
                TextEdit::singleline(&mut r.new)
                    .hint_text("SHA256:…")
                    .desired_width(f32::INFINITY)
                    .char_limit(64),
            )
            .changed()
        {
            r.checked = false;
        }
        ui.add(Label::new(RichText::new(&r.new).monospace()).wrap());
        ui.checkbox(&mut r.checked, "J’ai vérifié cette clé par un autre canal.");
        ui.small("La clé est commune à tous les comptes de cette adresse et de ce port. La connexion biométrique liée à l’ancienne clé devra être remplacée. Aucun identifiant ne partira si la clé diffère.");
        if btn(ui, "Annuler la réassociation") {
            self.rotation = None;
        }
        self.rotation.as_ref().is_some_and(|r| r.valid(self))
            && primary(ui, "Continuer avec cette clé")
    }

    fn replace_form(&mut self, ui: &Ui, profile: Login) {
        self.clear_credentials();
        *self = profile;
        ui.ctx().memory_mut(|m| m.data.clear());
    }

    fn profiles_ui(&mut self, ui: &mut Ui, rows: &mut Vec<V>) -> bool {
        if primary(ui, "Revenir au formulaire") {
            return true;
        }
        if btn(ui, "Nouveau serveur") {
            self.replace_form(ui, Login::from_profile(&V::Null));
            return true;
        }
        ui.separator();
        if rows.is_empty() {
            ui.label("Aucun serveur enregistré.");
        }
        let mut remove = None;
        let mut close = false;
        for (i, p) in rows.iter().enumerate() {
            ui.push_id(i, |ui| {
                let profile = Login::from_profile(p);
                let pin_only = p["trustOnly"] == true;
                if pin_only {
                    ui.label(format!(
                        "Empreinte seule · [{}]:{}",
                        profile.host, profile.port
                    ));
                } else {
                    let name = if profile.name.is_empty() {
                        "Serveur"
                    } else {
                        profile.name.as_str()
                    };
                    ui.label(
                        RichText::new(format!("{name} · {}", profile.access.label())).strong(),
                    );
                    ui.label(format!(
                        "{}@[{}]:{}",
                        profile.user, profile.host, profile.port
                    ));
                }
                ui.horizontal_wrapped(|ui| {
                    let select = !pin_only && btn(ui, "Choisir");
                    let rotate = p["trusted"].is_string() && btn(ui, "Réassocier");
                    if select || rotate {
                        self.replace_form(ui, profile);
                        if rotate {
                            self.rotation = Some(Rotation {
                                host: self.host.clone(),
                                port: self.port.clone(),
                                old: s(&p["trusted"]).into(),
                                new: String::new(),
                                checked: false,
                            });
                        } else {
                            close = true;
                        }
                    }
                    if !pin_only && ui.link("Retirer de la liste").clicked() {
                        remove = Some(i);
                    }
                });
            });
            ui.separator();
        }
        if let Some(i) = remove {
            match remote::remove_profile(&rows[i]) {
                Ok(()) => {
                    rows.remove(i);
                }
                Err(e) => {
                    self.error = e.to_string();
                    close = true;
                }
            }
        }
        ui.small("Retirer un profil conserve la confiance SSH et le coffre biométrique. Pour changer de clé de serveur, utilisez Réassocier.");
        close
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changing_accounts_and_methods_discards_unrelated_secrets() {
        let mut f = Login {
            user: "root".into(),
            key: "key".into(),
            password: "pass".into(),
            ..Default::default()
        };
        f.select_access(Mode::Su);
        assert!(f.user.is_empty() && f.password.is_empty() && f.key.is_empty());
        assert!(f.needs_prompt());
        f.user = "alex".into();
        f.password = "account".into();
        f.admin_password = "root".into();
        f.select_access(Mode::Sudo);
        assert_eq!(f.user, "alex");
        assert!(f.admin_password.is_empty());
        assert_eq!(f.access_parameters(), ("sudo", "account".into()));
        f.set_key_auth(true);
        assert!(f.password.is_empty() && f.needs_prompt());
    }

    #[test]
    fn credentials_are_scoped_to_the_chosen_method() {
        let mut login = Login {
            password: "account".into(),
            ..Default::default()
        };
        assert_eq!(login.access_parameters(), ("none", String::new()));
        login.access = Mode::Sudo;
        assert_eq!(login.access_parameters(), ("sudo", "account".into()));
        login.by_key = true;
        login.password = "key passphrase".into();
        assert!(login.needs_prompt());
        login.admin_password = "other".into();
        assert_eq!(login.access_parameters(), ("sudo", "other".into()));
        assert!(login.admin_password.is_empty());
        login.access = Mode::NoPassword;
        assert_eq!(login.access_parameters(), ("sudo", String::new()));
        login.access = Mode::Su;
        login.admin_password = "root password".into();
        assert_eq!(login.access_parameters(), ("su", "root password".into()));
        login.clear_credentials();
        assert!(login.password.is_empty());
    }
}
