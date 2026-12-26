//! Server-side OpenSSH policy is separate from the local login method.
//! Reading settings never changes the server, nor does elevating via sudo/su.
use super::*;

fn target(status: &V) -> Option<(bool, &str, &str)> {
    if s(&status["revision"]).is_empty() || status["standardLogin"] != true {
        return None;
    }
    if status["managed"] == true {
        return (status["canRestore"] == true).then_some((
            false,
            "Rétablir la règle précédente",
            "RESTORE",
        ));
    }
    if status["canEnable"] != true || s(&status["source"]).parse::<std::net::IpAddr>().is_err() {
        return None;
    }
    match s(&status["targetMode"]) {
        "prohibit-password" if status["pubkey"] == true => {
            Some((true, "Autoriser root par clé SSH", "ENABLE ROOT"))
        }
        _ => None,
    }
}

impl Pilot {
    pub(super) fn account_settings(&mut self, ui: &mut Ui) {
        if self.demo() {
            return;
        }
        if self.on_api() {
            ui.small(
                "Accès par API HTTPS en lecture seule. Déconnectez-vous pour administrer en SSH.",
            );
            if mobile::action(ui, "Passer à SSH", None) {
                self.ask(
                    "Passer à SSH ?",
                    "La session API sera révoquée. Reconnectez-vous avec un compte SSH.",
                    "Continuer",
                    "changeLogin",
                    V::Null,
                    false,
                );
            }
            return;
        }
        ui.label(RichText::new(self.login_target()).strong());
        ui.small(if self.form.access==access::Mode::Observe {
            "Lecture seule côté serveur. Les commandes administratives et le terminal exigent une nouvelle connexion."
        }else{
            "Administration · Expiration après 15 minutes sans activité. Une opération déjà lancée peut se terminer."
        });
        if mobile::action(ui, "Changer de compte SSH", None) {
            self.ask("Changer de compte SSH ?", "La session et le suivi en cours vont s’arrêter. Sur l’écran de connexion, choisissez « Accès direct » ou « Standard puis root ».", "Changer de compte","changeLogin",V::Null,false);
        }
        #[cfg(target_os = "android")]
        {
            if self.vault.saved() {
                ui.label("Une connexion SSH est enregistrée sur ce téléphone.");
                if mobile::action(ui, "Oublier la connexion biométrique", None) {
                    self.ask_forget();
                }
            } else {
                ui.small("Pour activer l’empreinte, reconnectez-vous en cochant « Mémoriser avec mon empreinte ».");
            }
        }
    }

    pub(super) fn ssh_root_settings(&mut self, ui: &mut Ui, t: Theme) {
        if self.state.remote.as_ref().is_some_and(|r| r.is_observer()) {
            return;
        }
        mobile::card(ui, t, |ui| {
            heading(ui, "Accès SSH de root");
            ui.label("Pour administrer Docker, le mode « Standard puis root » suffit. L’accès direct se règle séparément sur le serveur.");
            if self.demo() {
                ui.add_enabled(false, Button::new("Autoriser la connexion root"));
                ui.small("Réglage disponible après connexion à un serveur OpenSSH.");
                return;
            }
            if self.state.pending.contains_key("sshRootSet")
                || self.state.pending.contains_key("sshRootStatus")
            {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Vérification d’OpenSSH…");
                });
                return;
            }
            let status = &self.state.ssh_root;
            let mut action = None;
            if let Some(message) = self
                .state
                .errors
                .get("sshRootSet")
                .or_else(|| self.state.errors.get("sshRootStatus"))
            {
                ui.colored_label(if t.dark { rgb(0xff9aa9) } else { RED }, message);
            }
            if !status.is_null() {
                let mode = match s(&status["mode"]) {
                    "yes" => "Connexion directe permise par OpenSSH",
                    "no" => "Connexion directe interdite",
                    "without-password" | "prohibit-password" => {
                        "Connexion par mot de passe interdite"
                    }
                    "forced-commands-only" => "Commandes imposées uniquement",
                    _ => "État indisponible",
                };
                ui.label(RichText::new(mode).strong());
                if !s(&status["source"]).is_empty() {
                    ui.label(format!("IP vue par le serveur · {}", s(&status["source"])));
                }
                if status["managed"] == true {
                    ui.label(format!("Règle DockPilot pour {}", s(&status["scope"])));
                    if status["temporary"] == true {
                        ui.label(if status["mode"]=="yes" {"Exception temporaire en cours. Le serveur retire cette autorisation après 15 minutes."} else {"Exception expirée. Retirez la règle résiduelle pour réutiliser cette option."});
                    }
                }
                if !s(&status["message"]).is_empty() {
                    ui.label(s(&status["message"]));
                }
                if let Some((enable, verb, confirm)) = target(status) {
                    if enable {
                        ui.small("La règle restera active pour cette IP même après déconnexion. Une IP partagée ou réattribuée peut concerner d’autres appareils.");
                    }
                    ui.add_enabled_ui(!self.busy(), |ui| {
                        if mobile::action(ui, verb, Some(BLUE)) {
                            action = Some((enable, confirm));
                        }
                    });
                }
                if status["canTemporaryPassword"] == true
                    && status["standardLogin"] == true
                    && status["managed"] == false
                    && status["password"] == true
                    && !s(&status["revision"]).is_empty()
                {
                    ui.collapsing("Exception par mot de passe",|ui|{
                        ui.label("Une ouverture temporaire comporte un risque de sécurité. Le serveur doit disposer de systemd et d’un espace /run en mémoire. L’exception est refusée si son retrait ne peut être planifié.");
                        ui.add_enabled_ui(!self.busy(),|ui|{
                            if mobile::action(ui,"Autoriser pendant 15 min",None){action=Some((true,"ENABLE ROOT FOR 15 MIN"));}
                        });
                    });
                }
            }
            if let Some((enable, confirm)) = action {
                let temporary = confirm == "ENABLE ROOT FOR 15 MIN";
                let description = if enable {
                    let method = if temporary {
                        "Le mot de passe root sera autorisé 15 minutes. Un minuteur serveur retirera cette règle, même si le téléphone est hors connexion. Les sessions déjà ouvertes ne sont pas fermées."
                    } else {
                        "Seule la connexion par clé sera permise. Une clé autorisée de root est nécessaire."
                    };
                    format!(
                        "OpenSSH sera rechargé sur {}. Cette règle autorisera root depuis {}. {method} Toute personne utilisant cette IP pourra tenter de se connecter. Gardez un accès de secours et testez une seconde session avant de fermer celle-ci.",
                        self.host(),
                        s(&status["source"])
                    )
                } else {
                    format!(
                        "La règle DockPilot pour {} sera retirée et OpenSSH sera rechargé sur {}. L’accès direct de root pourra être refusé. Gardez votre session standard ouverte.",
                        s(&status["scope"]),
                        self.host()
                    )
                };
                let payload = json!({"enabled":enable,"revision":status["revision"],"confirm":confirm,"temporaryPassword":temporary});
                self.ask(
                    if enable {
                        "Autoriser root en SSH ?"
                    } else {
                        "Retirer la règle SSH ?"
                    },
                    &description,
                    if enable { "Autoriser" } else { "Rétablir" },
                    "sshRootSet",
                    payload,
                    true,
                );
                if let Some(q) = &mut self.state.confirm {
                    q.check = if temporary { "root 15 min" } else { "root" }.into();
                }
            } else if mobile::action(
                ui,
                if status.is_null() {
                    "Vérifier l’accès root"
                } else {
                    "Actualiser l’état SSH"
                },
                None,
            ) {
                self.state.errors.remove("sshRootSet");
                self.call("sshRootStatus", json!({}));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_checked_and_reversible_policy_can_be_applied() {
        let mut status = json!({"standardLogin":true,"revision":"abc","source":"192.168.10.2","canEnable":true,"targetMode":"yes","password":true,"managed":false});
        assert!(target(&status).is_none());
        status["password"] = json!(false);
        assert!(target(&status).is_none());
        status["targetMode"] = json!("prohibit-password");
        status["pubkey"] = json!(true);
        assert!(target(&status).unwrap().0);
        status["managed"] = json!(true);
        assert!(target(&status).is_none());
        status["canRestore"] = json!(true);
        assert!(!target(&status).unwrap().0);
        status["standardLogin"] = json!(false);
        assert!(target(&status).is_none());
    }
}
