//! Interactive proof is deliberately scoped to one immutable operation.
//! The SSH daemon is not a biometric verifier. A separate SSH client is
//! subject to the server's own authentication and authorization policy.
use super::*;
use sha2::{Digest, Sha256};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use self::windows as os;
#[cfg(target_os = "android")]
use crate::android::biometric as os;
#[cfg(not(any(windows, target_os = "android")))]
mod os {
    pub struct Action;
    pub fn start_action(_: &str, _: &[u8]) -> Result<Action, String> {
        Err("Cette opération requiert la biométrie Android ou Windows Hello.".into())
    }
    pub fn poll_action(_: &Action, _: &[u8]) -> Option<Result<(), String>> {
        Some(Err("Authentification indisponible.".into()))
    }
}

// Explicit read-only exceptions. A newly introduced command requires consent
// until it is reviewed. Terminal traffic belongs to a verified open PTY.
pub(super) fn required(op: Op, p: &V) -> bool {
    match op {
        "live" | "hostLive" | "storage" | "inventory" | "history" | "incidents"
        | "alertSnapshot" | "checkUpdates" | "logs" | "files" | "preview" | "config"
        | "composeRead" | "sshRootStatus" | "terminalResize" | "terminalWrite"
        | "terminalClose" | "discard" | "changeLogin" | "updateSelection" => false,
        "collector" | "operations" => p["action"] != "status",
        "composeMigrate" => p["action"] != "preview",
        "composeApply" => p["action"] != "validate",
        "recovery" => !matches!(s(&p["action"]), "list" | "verify"),
        _ => true,
    }
}
pub(super) enum Intent {
    Operation(Op, V),
    Password(remote::api::SignIn),
}
impl Intent {
    fn title(&self) -> &'static str {
        match self {
            Self::Password(_) => "Modifier le mot de passe API",
            Self::Operation(op, p) => match *op {
                "action" => match s(&p["action"]) {
                    "remove" => "Supprimer ce conteneur",
                    "restart" => "Redémarrer ce conteneur",
                    "stop" => "Arrêter ce conteneur",
                    _ => "Modifier l’état du conteneur",
                },
                "recreate" => "Recréer ce conteneur",
                "apiInstall" => "Activer le service API",
                "sshRootSet" => "Modifier l’accès SSH root",
                "updateContainer" => "Déployer cette mise à jour",
                "composeApply" => "Modifier le projet Compose",
                "composeMigrate" => "Migrer le projet Compose",
                "terminalOpen" => "Ouvrir un terminal interactif",
                "collector" => "Modifier le collecteur",
                "operations" => "Modifier la supervision",
                "recovery" => "Intervenir sur une sauvegarde",
                "download" => "Exporter un fichier",
                "forgetLogin" => "Effacer le profil biométrique",
                "removeCopy" => "Supprimer la copie locale",
                _ => "Confirmer cette intervention",
            },
        }
    }
    fn binding(&self, remote: Option<&Arc<remote::Remote>>) -> [u8; 32] {
        let mut digest = Sha256::new();
        digest.update(b"DockPilot/action/v1");
        if let Some(session) = remote {
            digest.update(session.fingerprint().as_bytes());
        }
        match self {
            Self::Operation(op, p) => {
                serde_json::to_writer(&mut digest, &(op, p))
                    .expect("hashing into SHA256 cannot fail");
            }
            Self::Password(data) => {
                digest.update(b"/v1/password");
                digest.update(data.profile.address.to_string());
                digest.update(data.profile.pin.as_bytes());
                digest.update(Sha256::digest(data.password.as_bytes()));
                if let Some(v) = &data.new_password {
                    digest.update(Sha256::digest(v.as_bytes()));
                }
            }
        }
        digest.finalize().into()
    }
}
pub(super) struct Pending {
    intent: Intent,
    session: Option<Arc<remote::Remote>>,
    ticket: os::Action,
}
impl Pending {
    fn current(&self, session: Option<&Arc<remote::Remote>>) -> bool {
        match (&self.session, session) {
            (Some(original), Some(session)) => {
                Arc::ptr_eq(original, session) && !session.expired() && !session.is_closed()
            }
            (None, None) => true,
            _ => false,
        }
    }
}
impl Pilot {
    fn rejected(&mut self, intent: Intent, message: String) {
        match intent {
            Intent::Password(_) => self.form.error = message,
            Intent::Operation(op, _) => {
                if self.state.remote.is_none() {
                    self.form.error = message;
                    return;
                }
                if op == "updateContainer" {
                    self.state.updates.end_deploy(&message, true);
                }
                if op == "composeMigrate"
                    && let Some(migration) = self.state.migration.as_mut()
                {
                    migration.received(Err(message.clone()));
                }
                self.state.errors.insert(op, message.clone());
                self.notify(message, true);
            }
        }
    }
    pub(super) fn request_approval(&mut self, intent: Intent) {
        if self.approval.is_some() {
            return;
        }
        let session = self.state.remote.clone();
        let binding = intent.binding(session.as_ref());
        let title = intent.title();
        #[cfg(windows)]
        let ticket = os::start_action(self.hwnd, title, &binding);
        #[cfg(not(windows))]
        let ticket = os::start_action(title, &binding);
        match ticket {
            Ok(ticket) => {
                self.approval = Some(Pending {
                    intent,
                    session,
                    ticket,
                })
            }
            Err(e) => self.rejected(intent, e),
        }
        self.ctx.request_repaint();
    }

    pub(super) fn approval_gate(&mut self, ctx: &Context, t: Theme) -> bool {
        let Some(pending) = self.approval.as_ref() else {
            return false;
        };
        let mut cancelled = false;
        CentralPanel::default()
            .frame(Frame::new().fill(t.bg))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.32);
                    heading(ui, pending.intent.title());
                    ui.label("Validez sur cet appareil pour continuer.");
                    ui.spinner();
                    if ctx.input(|i| i.focused) {
                        cancelled = btn(ui, "Annuler");
                    }
                });
            });
        ctx.request_repaint_after(Duration::from_millis(100));
        // Keep the content masked while the OS owns focus. The native ticket
        // also checks wall time on resume, including after device sleep.
        if !ctx.input(|i| i.focused) {
            return true;
        }
        let result = if cancelled || !pending.current(self.state.remote.as_ref()) {
            Err("Intervention annulée.".into())
        } else {
            let binding = pending.intent.binding(self.state.remote.as_ref());
            let Some(result) = os::poll_action(&pending.ticket, &binding) else {
                return true;
            };
            result
        };
        // Drop the native ticket before submitting anything or opening a new prompt.
        let intent = self.approval.take().unwrap().intent;
        match result {
            Err(message) => {
                #[cfg(target_os = "android")]
                self.lock_after_failed_action(&message);
                self.rejected(intent, message)
            }
            Ok(()) => match intent {
                Intent::Operation(op, p) => self.dispatch_approved(op, p),
                Intent::Password(login) => self.start_api(login),
            },
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changing_operations_never_bypass_the_prompt() {
        for op in [
            "recreate",
            "action",
            "terminalOpen",
            "sshRootSet",
            "updateContainer",
            "apiInstall",
            "download",
            "forgetLogin",
            "removeCopy",
            "composeApply",
            "composeMigrate",
            "operations",
            "collector",
            "recovery",
            "futureOperation",
        ] {
            for action in [
                "remove", "add", "update", "apply", "install", "start", "delete", "retire",
                "restore", "save", "",
            ] {
                assert!(required(op, &json!({"action":action})), "{op} {action}");
            }
        }
        for op in [
            "live",
            "inventory",
            "checkUpdates",
            "history",
            "incidents",
            "storage",
            "hostLive",
            "terminalClose",
            "terminalWrite",
        ] {
            assert!(!required(op, &V::Null));
        }
        for (op, a) in [
            ("collector", "status"),
            ("operations", "status"),
            ("composeMigrate", "preview"),
            ("composeApply", "validate"),
            ("recovery", "list"),
        ] {
            assert!(!required(op, &json!({"action":a})));
        }
    }
    #[test]
    fn prompt_is_bound_to_the_actual_target_and_payload() {
        let a = Intent::Operation("action", json!({"id":"first","action":"remove"}));
        for other in [
            Intent::Operation("action", json!({"id":"second","action":"remove"})),
            Intent::Operation("action", json!({"id":"first","action":"start"})),
            Intent::Operation("recreate", json!({"id":"first","action":"remove"})),
        ] {
            assert_ne!(a.binding(None), other.binding(None))
        }
    }
}
