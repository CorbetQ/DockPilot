//! Registry checks never grant permission to replace a container.
use super::*;
use chrono::Local;
use std::collections::BTreeMap;

mod page;
mod plan;
#[cfg(test)]
mod tests;

use plan::{Rollout, Step};
pub(super) const BATCH_SIZE: usize = 8;

#[derive(Copy, Clone, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Available,
    Failed,
    Unchecked,
    Skipped,
    Current,
}

impl Filter {
    const TABS: [(Self, &'static str); 6] = [
        (Self::All, "Toutes"),
        (Self::Available, "Disponibles"),
        (Self::Failed, "Erreurs"),
        (Self::Unchecked, "À vérifier"),
        (Self::Skipped, "Ignorées"),
        (Self::Current, "À jour"),
    ];

    fn of(entry: &V) -> Self {
        match s(&entry["status"]) {
            "available" => Self::Available,
            "current" => Self::Current,
            "pinned" | "unsupported" => Self::Skipped,
            "error" => Self::Failed,
            _ => Self::Unchecked,
        }
    }
}

#[derive(Default)]
pub(super) struct Updates {
    pub open: bool,
    project: String,
    query: String,
    filter: Filter,
    results: HashMap<String, V>,
    queue: VecDeque<Vec<String>>,
    batch: Vec<String>,
    total: usize,
    last: String,
    stopped: bool,
    show_progress: bool,
    selection: Vec<Step>,
    rollout: Option<Rollout>,
    report: Vec<(String, bool)>,
    deploying: Option<String>,
    notice: Option<(String, bool)>,
}

// The agent shares a registry lookup for identical references and platforms
// within one request. Keep replicas together, splitting only oversized groups.
pub(super) fn batches<'a>(containers: impl Iterator<Item = &'a V>) -> VecDeque<Vec<String>> {
    let mut groups = BTreeMap::<&str, Vec<String>>::new();
    for c in containers {
        let id = s(&c["id"]);
        if !id.is_empty() {
            groups.entry(s(&c["image"])).or_default().push(id.into());
        }
    }
    let mut queue = VecDeque::<Vec<String>>::new();
    for group in groups.into_values() {
        for chunk in group.chunks(BATCH_SIZE) {
            if let Some(last) = queue.back_mut()
                && last.len() + chunk.len() <= BATCH_SIZE
            {
                last.extend_from_slice(chunk);
            } else {
                queue.push_back(chunk.to_vec());
            }
        }
    }
    queue
}

impl Updates {
    fn scanning(&self) -> bool {
        !self.batch.is_empty() || !self.queue.is_empty()
    }
    pub(super) fn occupied(&self) -> bool {
        self.scanning() || self.deploying.is_some() || self.rollout.is_some()
    }
    fn count(&self) -> usize {
        self.results
            .values()
            .filter(|r| r["status"] == "available")
            .count()
    }
    fn record(&self, id: &str) -> &V {
        self.results.get(id).unwrap_or(&V::Null)
    }
    fn kind(&self, c: &V) -> Filter {
        Filter::of(self.record(s(&c["id"])))
    }
    fn in_scope(&self, c: &V) -> bool {
        self.project.is_empty() || c["project"] == self.project
    }
    fn matches(c: &V, q: &str) -> bool {
        q.is_empty()
            || ["name", "service", "image", "project"]
                .iter()
                .any(|key| s(&c[*key]).to_lowercase().contains(q))
    }
    pub(super) fn reconcile(&mut self, inv: &V) {
        let known = arr(&inv["containers"])
            .iter()
            .map(|c| (s(&c["id"]), c))
            .collect::<HashMap<_, _>>();
        self.results.retain(|id, _| known.contains_key(id.as_str()));
        self.prune_selection(&known);
        for batch in &mut self.queue {
            batch.retain(|id| known.contains_key(id.as_str()));
        }
        self.queue.retain(|batch| !batch.is_empty());
    }
    fn start<'a>(&mut self, containers: impl Iterator<Item = &'a V>) {
        self.queue = batches(containers);
        self.total = self.queue.iter().map(Vec::len).sum();
        self.stopped = false;
        self.notice = None;
    }
    fn stop_scan(&mut self) {
        self.queue.clear();
        self.stopped = true;
        self.notice = Some((
            "Vérification arrêtée. Les résultats des autres lots sont conservés.".into(),
            false,
        ));
    }
    pub(super) fn next_batch(&mut self) -> Option<V> {
        if !self.batch.is_empty() {
            return None;
        }
        self.batch = self.queue.pop_front()?;
        // Keep previous results for requests that may yet be cancelled.
        for id in &self.batch {
            self.results.remove(id);
            self.selection.retain(|step| step.id != *id);
        }
        Some(json!({"ids":self.batch}))
    }
    pub(super) fn finish_batch(&mut self, result: Result<V, &str>) {
        for id in self.batch.drain(..) {
            let item = result
                .as_ref()
                .ok()
                .and_then(|v| arr(&v["updates"]).iter().find(|r| r["id"] == id))
                .cloned()
                .unwrap_or_else(|| {
                    let message = result
                        .as_ref()
                        .err()
                        .copied()
                        .unwrap_or("Aucune réponse du registre.");
                    json!({"id":id,"status":"error","message":message})
                });
            self.results.insert(id, item);
        }
        if self.queue.is_empty() {
            self.last = Local::now().format("%H:%M").to_string();
        }
    }
    #[cfg(target_os = "android")]
    pub(super) fn merge_monitor(&mut self, entries: &[V], inv: &V) {
        if self.occupied() {
            return;
        }
        for r in entries {
            self.results.insert(s(&r["id"]).to_owned(), r.clone());
        }
        self.reconcile(inv);
        self.last = Local::now().format("%H:%M").to_string();
    }
}

impl Pilot {
    pub(super) fn scan_images(&mut self, only: Option<&str>) {
        self.scan_matching(|_, c| only.is_none_or(|id| c["id"] == id));
    }

    pub(super) fn project_updates(&mut self, project: &str) {
        let u = &mut self.state.updates;
        u.open = true;
        u.project = project.into();
        u.show_progress = true;
        u.filter = Filter::All;
        u.query.clear();
        u.selection.clear();
        if self.busy() || self.state.updates.occupied() {
            self.notify(
                "Une opération est en cours. Relancez la vérification du projet ensuite.",
                true,
            );
        } else {
            self.scan_matching(|u, c| u.in_scope(c));
        }
    }

    fn scan_matching(&mut self, include: impl Fn(&Updates, &V) -> bool) {
        if self.busy() || self.state.updates.occupied() {
            return;
        }
        let u = &mut self.state.updates;
        let list = arr(&self.state.inv["containers"])
            .iter()
            .filter(|c| include(u, c))
            .collect::<Vec<_>>();
        u.start(list.into_iter());
        self.advance_scan();
    }

    pub(super) fn advance_scan(&mut self) {
        if self.busy() {
            return;
        }
        if self.state.updates.rollout.is_some() {
            self.advance_rollout();
        } else if let Some(p) = self.state.updates.next_batch() {
            self.call("checkUpdates", p);
        }
    }
}
