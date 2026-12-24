//! Privilege selection is explicit and lasts only until disconnection.
use super::*;
use zeroize::Zeroize;

#[derive(Default, Copy, Clone, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Direct,
    Sudo,
    NoPassword,
    Su,
}

impl Mode {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Direct => "Accès direct",
            Self::Sudo => "Root via sudo",
            Self::NoPassword => "Root via sudo -n",
            Self::Su => "Root via su",
        }
    }

    fn method(self) -> &'static str {
        match self {
            Self::Direct => "none",
            Self::Sudo | Self::NoPassword => "sudo",
            Self::Su => "su",
        }
    }
}

impl Login {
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
                        (Mode::Direct,"Garder les droits du compte SSH"),
                        (Mode::Sudo,"Passer root avec sudo"),
                        (Mode::NoPassword,"sudo sans mot de passe"),
                        (Mode::Su,"Passer root avec su - root"),
                    ] {
                        ui.radio_value(&mut f.access, mode, name);
                    }
                    ui.separator();
                    match f.access {
                        Mode::Direct => { ui.label("Ce compte doit avoir accès à Docker."); }
                        Mode::Sudo => {
                            if !f.by_key {
                                ui.checkbox(&mut f.separate_password, "Mot de passe sudo distinct");
                            }
                            ui.label(if f.reuse_ssh(){"Le mot de passe SSH sera aussi utilisé pour sudo."}else{"Le mot de passe sudo sera demandé à la connexion."});
                        }
                        Mode::NoPassword => { ui.label("Pour les comptes déjà autorisés à utiliser sudo -n sur le serveur."); }
                        Mode::Su => {ui.label("Le mot de passe root sera demandé séparément à la connexion.");}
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
                ui.small("Transmis après vérification de l’identité SSH du serveur. Conservé en mémoire pendant la session.");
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

#[cfg(test)]
mod tests {
    use super::*;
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
