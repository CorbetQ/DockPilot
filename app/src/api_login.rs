use super::*;
use phone_login::entry;
use remote::api::{Outcome, Profile, SignIn};
use std::net::{IpAddr, SocketAddr};
use zeroize::Zeroizing;

#[derive(Default)]
pub(super) struct Form {
    pub open: bool,
    host: String,
    port: String,
    pin: String,
    password: Zeroizing<String>,
    new: Zeroizing<String>,
    confirm: Zeroizing<String>,
    change: bool,
    remember: bool,
    bound: bool,
}

#[derive(Default)]
pub(super) struct Setup {
    ip: String,
    port: String,
    receipt: Option<(Profile, Option<Zeroizing<String>>, Instant)>,
    reveal: bool,
}
impl Setup {
    pub(super) fn conceal(&mut self) {
        self.reveal = false;
    }
    pub(super) fn expire(&mut self) {
        if self
            .receipt
            .as_ref()
            .is_some_and(|(_, _, start)| start.elapsed() >= Duration::from_secs(300))
        {
            self.receipt = None;
            self.conceal();
        }
    }
}

impl Form {
    fn paired(profile: Profile, secret: Option<Zeroizing<String>>) -> Self {
        Self {
            open: true,
            bound: true,
            change: secret.is_some(),
            password: secret.unwrap_or_default(),
            host: profile.address.ip().to_string(),
            port: profile.address.port().to_string(),
            pin: profile.pin,
            remember: true,
            ..Default::default()
        }
    }

    fn fields(&mut self, ui: &mut Ui, loading: bool, error: &mut String, t: Theme) -> bool {
        let f = self;
        ui.set_width((ui.available_width() - 2.).max(100.));
        ui.spacing_mut().item_spacing = vec2(8., 8.);
        heading(ui, "API HTTPS · Lecture seule");
        ui.small("Le compte admin de DockPilot est indépendant du compte Linux.");
        let mut submit = false;
        ui.add_enabled_ui(!loading,|ui|{
            if f.bound {
                ui.label(format!("Serveur vérifié · {} · port {}",f.host,f.port));
                ui.collapsing("Empreinte SHA-256",|ui|{
                    ui.add(Label::new(RichText::new(&f.pin).monospace()).wrap());
                });
            } else {
                ui.small("Activez l’API dans Paramètres via SSH. Vérifiez l’empreinte sur le serveur avant de saisir votre mot de passe.");
                entry(ui,"Adresse IP",&mut f.host,"192.168.1.42",false);
                entry(ui,"Port HTTPS",&mut f.port,"9443",false);
                entry(ui,"Empreinte SHA-256 du certificat",&mut f.pin,"Fournie lors de l’activation",false);
                #[cfg(target_os="android")]
                if btn(ui,"Coller l’empreinte")&&let Some(pin)=android::paste(){f.pin=pin;}
            }
            let label=if f.change{"Mot de passe actuel ou provisoire"}else{"Mot de passe API · admin"};
            entry(ui,label,&mut f.password,"",true);
            #[cfg(target_os="android")]
            if btn(ui,"Coller le mot de passe")&&let Some(pwd)=android::paste(){f.password=Zeroizing::new(pwd);}
            if f.change{
               entry(ui,"Nouveau mot de passe",&mut f.new,"15 caractères minimum",true);
               entry(ui,"Confirmer le mot de passe",&mut f.confirm,"",true);
               ui.small("Toutes les sessions API seront révoquées. Validez le changement sur cet appareil.");
            }
            let caption=if f.change{"Revenir à la connexion"}else{"Changer le mot de passe"};
            if ui.link(caption).clicked(){
              f.change = !f.change;
              f.new=Default::default();
              f.confirm=Default::default();
              error.clear();
            }
            ui.checkbox(&mut f.remember,"Retenir seulement l’adresse et l’empreinte");
            if !error.is_empty(){ui.colored_label(t.danger(),error.as_str());}
            let label=if loading{"Connexion…"}else if f.change{"Changer et se connecter"}else{"Se connecter à l’API"};
            submit=mobile::action(ui,label,Some(BLUE));
        });
        submit
    }
}
impl Pilot {
    pub(super) fn on_api(&self) -> bool {
        self.state.remote.as_ref().is_some_and(|r| r.is_api())
    }
    pub(super) fn open_api(&mut self) {
        if self.form.loading {
            return;
        }
        self.form.clear_credentials();
        self.form.error.clear();
        self.form.show = false;
        self.ctx.memory_mut(|m| m.data.clear());
        let saved = Profile::load();
        self.api = Form {
            open: true,
            host: saved
                .as_ref()
                .map(|p| p.address.ip().to_string())
                .unwrap_or_else(|| self.form.host.clone()),
            port: saved
                .as_ref()
                .map_or(9443, |p| p.address.port())
                .to_string(),
            pin: saved.map(|p| p.pin).unwrap_or_default(),
            remember: true,
            ..Default::default()
        };
    }
    fn submit_api(&mut self) {
        if self.form.loading || self.approval.is_some() {
            return;
        }
        let f = &mut self.api;
        let (Ok(host), Ok(port)) = (
            f.host.trim().parse::<IpAddr>(),
            f.port.trim().parse::<u16>(),
        ) else {
            self.form.error = "Vérifiez l’adresse IP et le port HTTPS.".into();
            return;
        };
        let address = SocketAddr::new(host, port);
        let pin = f.pin.trim().replace([' ', ':'], "").to_ascii_lowercase();
        if let Err(e) = dockpilot_api::Endpoint::new(address, &pin) {
            self.form.error = e.to_string();
            return;
        }
        if f.password.is_empty() {
            self.form.error = "Saisissez le mot de passe API du compte admin.".into();
            return;
        }
        if f.change {
            if f.new.chars().count() < 15
                || f.new.len() > 512
                || f.new.chars().any(char::is_control)
                || f.new.trim().is_empty()
                || f.password == f.new
            {
                self.form.error="Utilisez un nouveau mot de passe différent de 15 caractères minimum, sans caractère de contrôle (512 octets maximum).".into();
                return;
            }
            if f.new != f.confirm {
                self.form.error = "Les deux nouveaux mots de passe diffèrent.".into();
                return;
            }
        }
        let login = SignIn {
            profile: Profile { address, pin },
            password: std::mem::take(&mut f.password),
            new_password: f.change.then(|| std::mem::take(&mut f.new)),
        };
        f.confirm = Default::default();
        self.form.error.clear();
        self.ctx.memory_mut(|m| m.data.clear());
        if f.change {
            self.request_approval(approval::Intent::Password(login))
        } else {
            self.start_api(login)
        }
    }
    pub(super) fn start_api(&mut self, login: SignIn) {
        self.form.loading = true;
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.rt.spawn_blocking(move || {
            let res = login.run().map_err(|e| e.to_string());
            let _ = tx.send(Event::Api(res));
            ctx.request_repaint()
        });
    }
    pub(super) fn api_result(&mut self, result: Result<Outcome, String>) {
        self.form.loading = false;
        match result {
            Err(e) => self.form.error = e,
            Ok(Outcome::Change(password)) => {
                self.api.bound = true;
                self.api.change = true;
                self.api.password = password;
                self.form.error="Première connexion. Choisissez un mot de passe personnel avant de consulter le serveur.".into();
            }
            Ok(Outcome::Connected(remote)) => {
                let addr = remote.api_address().expect("API transport");
                let remember = self.api.remember;
                self.form = Login {
                    host: addr.ip().to_string(),
                    port: addr.port().to_string(),
                    user: "admin".into(),
                    access: access::Mode::Observe,
                    ..Default::default()
                };
                self.api = Form::default();
                #[cfg(target_os = "android")]
                self.vault.disconnected(false);
                if remember
                    && (Profile {
                        address: addr,
                        pin: remote.fingerprint().into(),
                    })
                    .save()
                    .is_err()
                {
                    self.notify(
                        "Connexion établie. Impossible d’enregistrer l’adresse et l’empreinte.",
                        true,
                    );
                }
                self.attach(remote);
            }
        }
    }
    pub(super) fn api_login_ui(&mut self, ctx: &Context, t: Theme) {
        let mut back = false;
        let mut submit = false;
        let f = &mut self.api;
        CentralPanel::default()
            .frame(Frame::new().fill(t.bg))
            .show(ctx, |ui| {
                let bounds = ctx.content_rect().shrink2(vec2(16., 0.));
                let w = bounds.width().min(480.);
                let mut view = child(
                    ui,
                    Rect::from_center_size(bounds.center(), vec2(w, bounds.height())),
                    "api-login",
                );
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(&mut view, |ui| {
                        ui.set_width(w);
                        let header = ui.allocate_space(vec2(w, 62.)).1;
                        brand(ui, t, header.left_center() - vec2(0., 18.));
                        let rect = Rect::from_center_size(
                            header.right_center() - vec2(52., 0.),
                            vec2(104., 44.),
                        );
                        back =
                            ui.put(rect, Button::new("Retour SSH")).clicked() && !self.form.loading;
                        t.panel().inner_margin(16).show(ui, |ui| {
                            submit = f.fields(ui, self.form.loading, &mut self.form.error, t);
                        });
                        ui.add_space(24.);
                    });
            });
        if back {
            self.api = Form::default();
            self.form.error.clear();
            ctx.memory_mut(|m| m.data.clear());
        } else if submit {
            self.submit_api();
        }
    }
    pub(super) fn api_installed(&mut self, mut result: V) {
        let Ok(address) = s(&result["address"]).parse() else {
            self.notify("Adresse API invalide.", true);
            return;
        };
        let pin = s(&result["pin"]).to_owned();
        let password = match result["password"].take() {
            V::String(p) => Some(Zeroizing::new(p)),
            _ => None,
        };
        self.state.api_setup.receipt = Some((Profile { address, pin }, password, Instant::now()));
        self.state.api_setup.conceal();
        self.notify(
            "API activée. Consultez l’identité dans les paramètres.",
            false,
        );
    }
    pub(super) fn api_settings(&mut self, ui: &mut Ui, t: Theme) {
        if self.state.remote.as_ref().is_none_or(|r| r.is_observer()) {
            return;
        }
        let busy = self.busy();
        let host = self.host().to_string();
        let setup = &mut self.state.api_setup;
        let mut activate = false;
        let mut remember = false;
        let mut dismiss = false;
        let mut switch = false;
        mobile::card(ui, t, |ui| {
            heading(ui, "API de supervision");
            ui.label("Consultez les mesures et les services sans ouvrir une nouvelle session SSH. Le compte admin de l’API ne peut pas modifier Docker.");
            if let Some((profile, password, _)) = &setup.receipt {
                ui.label(format!("Compte admin · {}", profile.address));
                ui.small("Empreinte SHA-256 du certificat");
                ui.add(Label::new(RichText::new(&profile.pin).monospace()).wrap());
                remember = mobile::action(ui, "Retenir l’adresse et l’empreinte", None);
                if let Some(secret) = password {
                    ui.label("Conservez le mot de passe provisoire avant de quitter. Cet écran l’efface après 5 minutes. Un changement est obligatoire dès la première connexion API.");
                    ui.checkbox(&mut setup.reveal, "Afficher le mot de passe provisoire");
                    if setup.reveal {
                        ui.add(
                            Label::new(RichText::new(secret.as_str()).monospace())
                                .wrap()
                                .selectable(false),
                        );
                    }
                } else {
                    ui.small("Le mot de passe a été conservé.");
                }
                ui.small("Fermez la session SSH pour continuer en HTTPS sur cet appareil. Le mot de passe provisoire sera transmis directement au formulaire.");
                ui.add_enabled_ui(!busy, |ui| {
                    switch = mobile::action(ui, "Quitter SSH et passer à l’API", Some(BLUE));
                });
                dismiss = mobile::action(ui, "Fermer et effacer", None);
            } else {
                ui.collapsing("Installer ou actualiser l’API HTTPS",|ui|{
         if setup.ip.is_empty(){setup.ip=host;}
         if setup.port.is_empty(){setup.port="9443".into();}
         ui.small("Linux avec systemd et droits root. Choisissez uniquement une adresse locale du serveur ou du VPN. Limitez les clients avec votre pare-feu.");
         entry(ui,"IP privée du serveur",&mut setup.ip,"192.168.1.42",false);
         entry(ui,"Port HTTPS du service",&mut setup.port,"9443",false);
         ui.add_enabled_ui(!busy,|ui|{activate=mobile::action(ui,"Configurer l’API",Some(BLUE));});
       });
            }
        });
        if switch && let Some((profile, secret, _)) = setup.receipt.take() {
            self.logout("");
            self.api = Form::paired(profile, secret);
            return;
        }
        if dismiss {
            setup.receipt = None;
            setup.conceal();
        }
        if remember && let Some((profile, ..)) = &setup.receipt {
            if profile.save().is_ok() {
                self.notify(
                    "Adresse et empreinte enregistrées. Déconnectez-vous puis choisissez API.",
                    false,
                )
            } else {
                self.notify("Enregistrement impossible.", true)
            }
        } else if activate {
            let (Ok(ip), Ok(port)) = (
                setup.ip.trim().parse::<IpAddr>(),
                setup.port.trim().parse::<u16>(),
            ) else {
                self.notify("Vérifiez l’IP et le port.", true);
                return;
            };
            let address = SocketAddr::new(ip, port);
            self.ask("Activer l’API HTTPS ?",&format!("DockPilot va créer ou mettre à jour le service systemd et son compte dédié sur {address}. Les clients du réseau pourront joindre ce port. L’opération peut interrompre les sessions API existantes."),"Activer","apiInstall",json!({"address":address,"action":"install"}),false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provisioning_does_not_store_or_expose_bootstrap_in_ssh_fields() {
        let profile = Profile {
            address: "[fd12::1]:9443".parse().unwrap(),
            pin: "ab".repeat(32),
        };
        let f = Form::paired(profile, Some(Zeroizing::new("temporary".to_owned())));
        assert!(f.bound && f.change && f.open);
        assert_eq!(f.host, "fd12::1");
        assert_eq!(f.port, "9443");
        assert_eq!(f.password.as_str(), "temporary");
        assert!(f.new.is_empty() && f.confirm.is_empty());
    }
    #[test]
    fn a_missing_or_incorrect_identity_cannot_start_login() {
        let ctx = Context::default();
        let mut app = Pilot::new(&ctx);
        app.form = Login::default();
        app.api = Form {
            open: true,
            host: "127.0.0.1".into(),
            port: "9443".into(),
            pin: "not valid".into(),
            password: Zeroizing::new("local".into()),
            ..Default::default()
        };
        app.submit_api();
        assert!(!app.form.loading && app.form.error.contains("SHA-256"));
        assert!(app.state.remote.is_none() && app.approval.is_none());
    }
}
