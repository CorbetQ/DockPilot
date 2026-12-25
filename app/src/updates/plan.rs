//! A selection is a frozen review of individual replacements. Only the local
//! confirmation creates a rollout. Each SSH command still targets exactly one
//! container and carries its own current and expected image IDs.
use super::*;

#[derive(Clone, PartialEq, serde::Serialize)]
pub(super) struct Step {
    pub(super) id: String,
    name: String,
    project: String,
    image: String,
    state: String,
    current: String,
    target: String,
}

impl Step {
    pub(super) fn checked(c: &V, entry: &V) -> Option<Self> {
        let valid = |d: &V| {
            s(d).strip_prefix("sha256:")
                .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        };
        if entry["status"] != "available"
            || migration::needs_migration(c)
            || entry["id"] != c["id"]
            || s(&c["id"]).is_empty()
            || s(&entry["image"]).is_empty()
            || !valid(&entry["current"])
            || !valid(&entry["target"])
            || entry["current"] == entry["target"]
            || !matches!(s(&c["state"]), "running" | "exited" | "created")
        {
            return None;
        }
        Some(Self {
            id: s(&c["id"]).into(),
            name: s(&c["name"]).into(),
            project: s(&c["project"]).into(),
            image: s(&entry["image"]).into(),
            state: s(&c["state"]).into(),
            current: s(&entry["current"]).into(),
            target: s(&entry["target"]).into(),
        })
    }

    fn payload(&self) -> V {
        json!({"id":self.id,"confirm":self.id,"current":self.current,"target":self.target,
            "expectedName":self.name,"expectedState":self.state})
    }

    fn summary(&self) -> String {
        let startup = if self.state == "running" {
            "redémarrage"
        } else {
            "reste arrêté"
        };
        let project = if self.project.is_empty() {
            "autonome".into()
        } else {
            format!("projet {}", self.project)
        };
        format!(
            "{} · {project} · {startup}\n{}\n{} vers {}",
            self.name,
            self.image,
            self.current.get(7..19).unwrap_or_default(),
            self.target.get(7..19).unwrap_or_default()
        )
    }

    fn matches(&self, st: &Session) -> bool {
        arr(&st.inv["containers"])
            .iter()
            .find(|c| c["id"] == self.id)
            .and_then(|c| Step::checked(c, st.updates.record(&self.id)))
            .as_ref()
            == Some(self)
    }
}

fn describe(steps: &[Step]) -> String {
    let mut text = steps
        .iter()
        .map(Step::summary)
        .collect::<Vec<_>>()
        .join("\n\n");
    if steps.len() > 1 {
        text.push_str("\n\nDéploiement dans cet ordre. Au premier échec, la suite est annulée. Les mises à jour terminées restent appliquées.");
    }
    text.push_str("\n\nDockPilot vérifiera chaque tag avant de télécharger l’image puis de recréer le conteneur. Une interruption est possible. Les services arrêtés ne seront pas testés.");
    if steps.iter().any(|step| !step.project.is_empty()) {
        text.push_str("\nCompose garde le YAML et supprime l’ancien conteneur après succès.");
    }
    if steps.iter().any(|step| step.project.is_empty()) {
        text.push_str("\nPour un service autonome, l’ancien conteneur reste arrêté en sauvegarde.");
    }
    text.push_str("\n\nAvant chaque remplacement, DockPilot sauvegarde les volumes locaux et montages accessibles en écriture du conteneur. Le service reste arrêté pendant la copie sur le serveur. Prévoyez une copie séparée des bases externes et des fichiers hors volume.");
    text
}

pub(super) struct Rollout {
    // Includes the in-flight deployment until its reply is received.
    remaining: VecDeque<Step>,
    total: usize,
}

impl Updates {
    pub(super) fn deselect(&mut self, id: &str) {
        self.selection.retain(|step| step.id != id);
    }

    pub(super) fn picked(&self, id: &str) -> bool {
        self.selection.iter().any(|step| step.id == id)
    }

    pub(super) fn prune_selection(&mut self, known: &HashMap<&str, &V>) {
        self.selection.retain(|step| {
            known
                .get(step.id.as_str())
                .and_then(|c| Step::checked(c, self.results.get(&step.id)?))
                .as_ref()
                == Some(step)
        });
    }

    pub(super) fn running_step(&self) -> Option<(usize, usize, &str, bool)> {
        let run = self.rollout.as_ref()?;
        Some((
            self.report.len() + 1,
            run.total,
            &run.remaining.front()?.name,
            run.remaining.len() > 1,
        ))
    }

    pub(super) fn cancel_following(&mut self) {
        if let Some(run) = &mut self.rollout {
            run.remaining
                .truncate(usize::from(self.deploying.is_some()));
            if run.remaining.is_empty() {
                self.rollout = None;
                self.notice = Some(("Suite du déploiement annulée.".into(), false));
            }
        }
    }

    pub(crate) fn begin_deploy(&mut self, id: &str) {
        self.deploying = Some(id.to_owned());
        self.deselect(id);
        self.notice = None;
        if self.rollout.is_none() {
            self.report.clear();
        }
    }

    pub(crate) fn end_deploy(&mut self, message: &str, failed: bool) {
        if let Some(id) = self.deploying.take() {
            self.results.remove(&id);
        }
        let Some(run) = &mut self.rollout else {
            self.notice = Some((message.to_owned(), failed));
            return;
        };
        let Some(step) = run.remaining.pop_front() else {
            self.rollout = None;
            self.notice = Some(("Réponse sans déploiement en attente.".into(), true));
            return;
        };
        let details = format!("{} · {message}", step.name);
        self.report.push((details.clone(), failed));
        let done = self.report.len();
        let total = run.total;
        if failed {
            self.notice = Some((
                format!(
                    "Série interrompue · {} sur {total} terminés. {}",
                    done - 1,
                    details
                ),
                true,
            ));
        } else if run.remaining.is_empty() {
            self.notice = Some((
                if done == total {
                    format!("Déploiement terminé · {done} sur {total} réussis.")
                } else {
                    format!("Suite annulée · {done} sur {total} terminés.")
                },
                false,
            ));
        } else {
            return;
        }
        self.rollout = None;
    }
}

impl Pilot {
    pub(super) fn ask_update(&mut self, c: &V) {
        let u = &self.state.updates;
        if self.busy() || u.occupied() {
            return;
        }
        if let Some(step) = Step::checked(c, u.record(s(&c["id"]))) {
            self.ask(
                &format!("Mettre à jour {} ?", step.name),
                &describe(std::slice::from_ref(&step)),
                "Déployer",
                "updateContainer",
                step.payload(),
                false,
            );
        }
    }

    pub(super) fn ask_selection(&mut self) {
        let u = &self.state.updates;
        if self.busy() || u.occupied() || u.selection.is_empty() {
            return;
        }
        self.ask(
            &format!("Déployer la sélection ({}) ?", u.selection.len()),
            &describe(&u.selection),
            "Déployer la sélection",
            "updateSelection",
            json!(u.selection),
            false,
        );
    }

    // Invoked only by the confirmation dialog, never by a registry refresh.
    pub(crate) fn deploy_selection(&mut self, payload: V) {
        let u = &self.state.updates;
        if self.busy()
            || u.occupied()
            || u.selection.is_empty()
            || payload != json!(u.selection)
            || u.selection.iter().any(|step| !step.matches(&self.state))
        {
            self.notify(
                "La sélection a changé. Vérifiez de nouveau les images.",
                true,
            );
            return;
        }
        let u = &mut self.state.updates;
        u.report.clear();
        u.show_progress = true;
        u.rollout = Some(Rollout {
            total: u.selection.len(),
            remaining: std::mem::take(&mut u.selection).into(),
        });
        self.advance_scan();
    }

    pub(super) fn advance_rollout(&mut self) {
        let Some(next) = self
            .state
            .updates
            .rollout
            .as_ref()
            .and_then(|run| run.remaining.front())
        else {
            return;
        };
        if !next.matches(&self.state) {
            let message = format!(
                "{} a changé. La suite a été annulée. Vérifiez de nouveau les images.",
                next.name
            );
            self.state.updates.rollout = None;
            self.state.updates.notice = Some((message.clone(), true));
            self.notify(message, true);
            return;
        }
        self.call("updateContainer", next.payload());
    }
}
