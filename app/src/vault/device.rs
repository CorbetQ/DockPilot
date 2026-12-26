use super::{Credentials, read_record, write_record};
use crate::{android::biometric, *};
use std::io::Read;
use zeroize::Zeroizing;

const UNREADABLE: &str =
    "Profil protégé illisible. Reconnectez-vous manuellement pour le remplacer.";
const SAVE_FAILED: &str =
    "Impossible de protéger la connexion. Réessayez ou connectez-vous sans empreinte.";

enum Prompt {
    Saving(String),
    Opening,
}

/// A successful fingerprint can resume an existing SSH transport. On cold
/// start it establishes a new one with the exact authenticated host and pin.
pub(crate) struct Vault {
    available: bool,
    path: Option<PathBuf>,
    saved: bool,
    enrolled: bool,
    pending: Option<Credentials>,
    prompt: Option<Prompt>,
    protected: bool,
    secure: bool,
    locked: bool,
    auto_open: bool,
    pub(crate) error: String,
}

impl Vault {
    pub(crate) fn new() -> Self {
        let path = android::data_dir().map(|dir| dir.join("ssh-v1.bin"));
        let saved = path.as_ref().is_some_and(|p| p.is_file());
        let available = path.is_some() && biometric::supported();
        if saved {
            android::secure_window(true);
        }
        Self {
            available,
            path,
            saved,
            enrolled: false,
            pending: None,
            prompt: None,
            protected: false,
            secure: saved,
            locked: false,
            auto_open: saved && available,
            error: String::new(),
        }
    }

    pub(crate) fn saved(&self) -> bool {
        self.saved
    }

    pub(crate) fn enrollment_ui(&mut self, ui: &mut Ui) {
        let label = if self.saved {
            "Remplacer la connexion enregistrée"
        } else {
            "Mémoriser avec mon empreinte"
        };
        ui.add_enabled(self.available, Checkbox::new(&mut self.enrolled, label));
        if !self.available {
            ui.small(
                "Requiert Android 11 ou plus et une biométrie forte enregistrée sur ce téléphone.",
            );
        } else if self.enrolled {
            ui.small("Le téléphone chiffrera les identifiants SSH et root après connexion. Une biométrie forte sera demandée à chaque réouverture.");
        }
    }

    pub(crate) fn connecting(&mut self, form: &Login, pinned: bool) {
        self.error.clear();
        self.auto_open = false;
        self.protected = pinned;
        if pinned {
            self.enrolled = false;
        }
        self.pending = (self.enrolled && !pinned).then(|| Credentials::capture(form));
    }

    pub(crate) fn connected(&mut self, pin: &str) {
        let Some(mut pending) = self.pending.take() else {
            return;
        };
        pending.pin = pin.into();
        let mut start = || -> Result<(), String> {
            let mut random = [0u8; 16];
            std::fs::File::open("/dev/urandom")
                .and_then(|mut file| file.read_exact(&mut random))
                .map_err(|_| SAVE_FAILED.to_owned())?;
            let alias = format!("{:032x}", u128::from_be_bytes(random));
            let bytes = serde_json::to_vec(&pending).map_err(|_| SAVE_FAILED.to_owned())?;
            biometric::encrypt(&alias, bytes)?;
            self.prompt = Some(Prompt::Saving(alias));
            Ok(())
        };
        if let Err(message) = start() {
            self.error = message;
        }
    }

    pub(crate) fn disconnected(&mut self, lost: bool) {
        let resume = lost && self.protected && self.saved;
        biometric::cancel();
        if let Some(Prompt::Saving(alias)) = self.prompt.take() {
            let _ = biometric::remove_key(&alias);
        }
        self.pending = None;
        self.protected = false;
        self.locked = false;
        self.auto_open = resume;
        self.enrolled = false;
        self.error.clear();
        self.available = self.path.is_some() && biometric::supported();
    }

    pub(crate) fn observe_focus(&mut self, input: &RawInput) {
        if self.prompt.is_none()
            && !self.protected
            && input
                .events
                .iter()
                .any(|e| matches!(e, egui::Event::WindowFocused(true)))
        {
            self.available = self.path.is_some() && biometric::supported();
        }
        // Loss and restoration of focus may arrive in the same frame after
        // Android has suspended rendering. Do not ignore a queued focus loss.
        if self.protected
            && self.prompt.is_none()
            && !self.locked
            && (!input.focused
                || input
                    .events
                    .iter()
                    .any(|e| matches!(e, egui::Event::WindowFocused(false))))
        {
            self.locked = true;
            self.auto_open = true;
        }
    }

    fn open(&mut self) -> Result<(), String> {
        self.auto_open = false;
        self.error.clear();
        let (id, blob) =
            read_record(self.path.as_ref().ok_or(UNREADABLE)?).map_err(|_| UNREADABLE)?;
        biometric::decrypt(&id, &blob)?;
        self.prompt = Some(Prompt::Opening);
        Ok(())
    }

    fn store(&mut self, id: &str, blob: &[u8]) -> Result<(), String> {
        let path = self.path.as_ref().ok_or(SAVE_FAILED)?;
        let previous = read_record(path).ok();
        write_record(path, id, blob).map_err(|_| SAVE_FAILED)?;
        if let Some((old, _)) = previous
            && old != id
        {
            let _ = biometric::remove_key(&old);
        }
        self.saved = true;
        self.enrolled = false;
        self.protected = true;
        Ok(())
    }

    fn forget(&mut self) -> Result<(), String> {
        let path = self.path.as_ref().ok_or(UNREADABLE)?;
        if let Ok((alias, _)) = read_record(path) {
            biometric::remove_key(&alias)?;
        }
        std::fs::remove_file(path).map_err(|_| "Suppression du fichier chiffré impossible.")?;
        self.saved = false;
        self.disconnected(false);
        Ok(())
    }
}

impl Pilot {
    /// Android takes focus for its system prompt. We suppress the usual
    /// focus lock while it owns the screen, but the activity could also have
    /// been put in the background. A failed prompt cannot unlock a saved
    /// session. Wait for an explicit unlock instead of starting another prompt.
    pub(crate) fn lock_after_failed_action(&mut self, message: &str) {
        self.form.clear_credentials();
        self.state.api_setup.conceal();
        if let Some(drawer) = &mut self.state.drawer {
            drawer.reveal = false;
        }
        if let Some(editor) = &mut self.state.editor {
            editor.conceal();
        }
        if let Some(confirm) = &mut self.state.confirm {
            confirm.reveal = false;
        }
        // Drop text field undo history and focus, while keeping edited
        // Compose documents in their own application state.
        self.ctx.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
            memory.data.clear();
        });
        if self.vault.protected {
            self.vault.locked = true;
            self.vault.auto_open = false;
            self.vault.error = message.to_owned();
        }
    }

    pub(crate) fn protect_sensitive_window(&mut self) {
        let f = &self.form;
        let need = !self.demo()
            && (self.api.open
                || self.state.remote.is_some()
                || self.vault.saved
                || self.vault.enrolled
                || f.loading
                || f.show
                || !f.password.is_empty()
                || !f.key.is_empty()
                || !f.admin_password.is_empty()
                || f.prompt_access);
        if need != self.vault.secure {
            android::secure_window(need);
            self.vault.secure = need;
        }
    }
    pub(crate) fn begin_unlock(&mut self) {
        if self.vault.prompt.is_none()
            && let Err(message) = self.vault.open()
        {
            self.vault.error = message;
        }
    }

    pub(crate) fn ask_forget(&mut self) {
        self.ask("Oublier la connexion ?", "Le profil chiffré et sa clé seront supprimés de ce téléphone. La session en cours sera fermée. Vous devrez ressaisir vos identifiants.", "Oublier", "forgetLogin", V::Null, true);
    }

    pub(crate) fn forget_login(&mut self) {
        match self.vault.forget() {
            Ok(()) => self.logout(""),
            Err(msg) => self.notify(msg, true),
        }
    }

    fn finish_prompt(&mut self, prompt: Prompt, result: Result<Vec<u8>, String>) {
        match prompt {
            Prompt::Saving(alias) => {
                match result.and_then(|blob| self.vault.store(&alias, &blob)) {
                    Ok(()) => self.notify("Connexion protégée par biométrie.", false),
                    Err(msg) => {
                        let _ = biometric::remove_key(&alias);
                        self.logout(&msg);
                    }
                }
            }
            Prompt::Opening => {
                let record = result.and_then(|data| {
                    let bytes = Zeroizing::new(data);
                    serde_json::from_slice::<Credentials>(&bytes).map_err(|_| UNREADABLE.to_owned())
                });
                match record {
                    Ok(saved) if self.vault.locked => {
                        if self
                            .state
                            .remote
                            .as_ref()
                            .is_some_and(|r| r.fingerprint() == saved.pin)
                            && saved.host == self.form.host.trim()
                            && saved.port == self.form.port
                            && saved.user == self.form.user.trim()
                            && saved.access == self.form.access
                        {
                            self.vault.locked = false;
                        } else {
                            self.logout(UNREADABLE);
                        }
                    }
                    Ok(saved) => {
                        self.form.clear_credentials();
                        let (form, pin) = saved.into_login();
                        self.form = form;
                        self.login_pinned(Some(pin));
                    }
                    Err(message) => self.vault.error = message,
                }
            }
        }
    }

    pub(crate) fn biometric_gate(&mut self, ctx: &Context, t: Theme) -> bool {
        let focused = ctx.input(|i| i.focused);
        if self.state.remote.is_some() && self.vault.enrolled && !self.vault.error.is_empty() {
            let error = std::mem::take(&mut self.vault.error);
            self.logout(&error);
            return true;
        }
        if focused && self.vault.auto_open && !self.form.loading && !self.demo() {
            self.begin_unlock();
        }
        // Keep the session masked until Android has returned focus. The prompt
        // itself takes focus and must not trigger another unlock on success.
        if focused
            && self.vault.prompt.is_some()
            && let Some(result) = biometric::poll()
            && let Some(prompt) = self.vault.prompt.take()
        {
            self.finish_prompt(prompt, result);
            return true;
        }
        if !self.vault.locked && self.vault.prompt.is_none() {
            return false;
        }
        CentralPanel::default()
            .frame(Frame::new().fill(t.bg))
            .show(ctx, |ui| {
                let bounds = ctx.content_rect().shrink(16.);
                let size = vec2(bounds.width().min(360.), bounds.height().min(320.));
                let mut view = child(ui, Rect::from_center_size(bounds.center(), size), "locked");
                ScrollArea::vertical().show(&mut view, |ui| {
                    ui.set_width(size.x);
                    ui.vertical_centered(|ui| {
                        let r = ui.allocate_space(vec2(size.x, 60.)).1;
                        icon(ui, "LockKeyhole", r.center(), 34., t.primary);
                        heading(ui, "DockPilot");
                        ui.add_space(12.);
                        if self.vault.prompt.is_some() {
                            ui.label("Validez votre identité sur le téléphone.");
                            if mobile::action(ui, "Annuler", None) {
                                biometric::cancel();
                                if let Some(prompt) = self.vault.prompt.take() {
                                    self.finish_prompt(
                                        prompt,
                                        Err("Authentification annulée.".into()),
                                    );
                                }
                            }
                        } else {
                            if !self.vault.error.is_empty() {
                                ui.label(&self.vault.error);
                            }
                            if mobile::action(ui, "Déverrouiller par empreinte", Some(BLUE)) {
                                self.begin_unlock();
                            }
                            if mobile::action(ui, "Se déconnecter", None) {
                                self.logout("");
                            }
                        }
                    });
                });
            });
        true
    }
}
