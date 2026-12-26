//! Android monitoring follows a live, explicitly selected SSH or API session.
//! The rendering loop may be suspended while the foreground service runs.
use super::{
    alerts::{Alert, Preferences, Rules},
    remote::Remote,
    *,
};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::{
    sync::watch,
    task::JoinHandle,
    time::{MissedTickBehavior, interval, sleep},
};

const SAMPLE: Duration = Duration::from_secs(30);
const CHECK_IMAGES: Duration = Duration::from_secs(6 * 3600);

struct Running {
    job: JoinHandle<()>,
    prefs: watch::Sender<Preferences>,
    results: watch::Receiver<Vec<V>>,
    stopped: Arc<AtomicBool>,
}

pub(super) struct Monitor {
    prefs: Preferences,
    running: Option<Running>,
    permission: Option<(Instant, bool)>,
    opened: Option<V>,
}
fn file() -> Option<PathBuf> {
    android::data_dir().map(|dir| dir.join("alerts.json"))
}
impl Default for Monitor {
    fn default() -> Self {
        Self {
            prefs: file()
                .and_then(|path| std::fs::read(path).ok())
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default(),
            running: None,
            permission: None,
            opened: None,
        }
    }
}

// Keep the incident, never an address, password or token, inside Android private storage.
static HISTORY: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn recent() -> Vec<V> {
    android::data_dir()
        .and_then(|dir| std::fs::read(dir.join("incidents.json")).ok())
        .and_then(|s| serde_json::from_slice(&s).ok())
        .unwrap_or_default()
}
fn server(remote: &Remote) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(remote.fingerprint().as_bytes()))
}
fn record(remote: &Remote, alert: &Alert, discreet: bool) {
    if !android::monitoring_active() {
        return;
    }
    let Ok(_lock) = HISTORY.lock() else { return };
    let mut list = recent();
    let now = chrono::Utc::now().timestamp();
    let id = list
        .first()
        .and_then(|item| item["id"].as_i64())
        .filter(|n| (10000..i32::MAX as i64).contains(n))
        .map(|n| n as i32 + 1)
        .unwrap_or_else(|| {
            // Clearing the history must not immediately reuse the pending intents still in the tray.
            use std::hash::{BuildHasher, RandomState};
            10000 + (RandomState::new().hash_one(now) % 1_000_000_000) as i32
        });
    let (title, body) = alert.preview(discreet);
    let shown = android::notify(id, title, body);
    list.retain(|v| v["time"].as_i64().is_some_and(|t| t > now - 7 * 86400));
    list.insert(0,json!({"id":id,"server":server(remote),"kind":alert.id,"title":alert.title,"body":alert.body,"targets":alert.targets,"time":now,"delivered":shown}));
    list.truncate(50);
    if let Some(dir) = android::data_dir()
        && let Ok(mut file) = tempfile::NamedTempFile::new_in(&dir)
        && serde_json::to_writer(&mut file, &list).is_ok()
    {
        let _ = file.persist(dir.join("incidents.json"));
    }
}
async fn read(remote: &Remote, name: Op, p: V) -> Option<V> {
    remote.call(name, p, Arc::new(|_| {})).await.ok()
}

async fn health(
    remote: &Remote,
    stopped: &AtomicBool,
    prefs: watch::Receiver<Preferences>,
    initial: V,
    inventory: watch::Sender<V>,
) {
    let mut baseline = V::Null;
    let mut ticks = interval(SAMPLE);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut rules = Rules::default();
    // Remember the services present when monitoring was enabled.
    rules.remember_running(&initial);
    drop(initial);
    loop {
        ticks.tick().await;
        if stopped.load(Ordering::SeqCst) {
            return;
        }
        let mut sample = read(remote, "alertSnapshot", json!({"_baseline":baseline}))
            .await
            .unwrap_or_default();
        let mut take = |key: &str| sample.get_mut(key).filter(|v| v.is_object()).map(V::take);
        let inv = take("inventory")
            .and_then(|inventory| alerts::service_snapshot(inventory, &take("incidents")?));
        let mut live = take("live");
        if stopped.load(Ordering::SeqCst) {
            return;
        }
        baseline = live
            .as_mut()
            .and_then(|v| v.get_mut("_baseline"))
            .map(V::take)
            .unwrap_or_default();
        for alert in rules.sample(&prefs.borrow(), inv.as_ref(), live.as_ref()) {
            record(remote, &alert, prefs.borrow().discreet);
        }
        if let Some(v) = inv {
            inventory.send_replace(v);
        }
    }
}

async fn images(
    remote: &Remote,
    stopped: &AtomicBool,
    prefs: watch::Receiver<Preferences>,
    mut inventory: watch::Receiver<V>,
    results: watch::Sender<Vec<V>>,
) {
    let mut rules = Rules::default();
    let mut last = None::<Instant>;
    // Only the most recent inventory and scan are retained while the UI sleeps.
    while inventory.changed().await.is_ok() {
        if !prefs.borrow().updates {
            last = None;
            continue;
        }
        if last.is_some_and(|t| t.elapsed() < CHECK_IMAGES) {
            continue;
        }
        let inv = inventory.borrow_and_update().clone();
        let mut rows = Vec::new();
        for batch in updates::batches(arr(&inv["containers"]).iter()) {
            if stopped.load(Ordering::SeqCst) {
                return;
            }
            if !prefs.borrow().updates {
                break;
            }
            let scan = read(remote, "checkUpdates", json!({"ids":batch})).await;
            if let Some(scan) = scan {
                rows.extend_from_slice(arr(&scan["updates"]));
            } else {
                rows.extend(batch.iter().map(
                    |id| json!({"id":id,"status":"error","message":"Vérification indisponible."}),
                ));
            }
        }
        if stopped.load(Ordering::SeqCst) {
            return;
        }
        if prefs.borrow().updates {
            if let Some(alert) = rules.check_images(&inv, &rows) {
                record(remote, &alert, prefs.borrow().discreet);
            }
            results.send_replace(rows);
            last = Some(Instant::now());
        }
    }
}

fn finish(stopped: &AtomicBool, lost: bool) {
    if !stopped.swap(true, Ordering::SeqCst) {
        if lost && android::monitoring_active() {
            android::notify(
                9,
                "Connexion au serveur perdue",
                "Surveillance arrêtée. Reconnectez-vous au serveur pour la relancer.",
            );
        }
        android::stop_monitoring();
    }
}

impl Monitor {
    fn start(&mut self, rt: &Runtime, remote: Option<Arc<Remote>>, inv: V) -> bool {
        if remote.as_ref().is_some_and(|r| !r.is_observer())
            || self.running.is_some()
            || !android::start_monitoring()
        {
            return false;
        }
        let (prefs, config) = watch::channel(self.prefs.clone());
        let (out, results) = watch::channel(Vec::new());
        let stopped = Arc::new(AtomicBool::new(false));
        let done = stopped.clone();
        let job = rt.spawn(async move {
            if let Some(remote) = remote {
                let (tx,rx) = watch::channel(V::Null);
                // Let an in-flight SSH handshake finish. Cancelling a password
                // exchange midway would invalidate the shared privileged session.
                tokio::join!(
                    health(&remote, &done, config.clone(), inv, tx),
                    images(&remote, &done, config, rx, out),
                    async {
                        while !done.load(Ordering::SeqCst) && android::monitoring_active()
                            && !remote.is_closed() && android::notifications_enabled() {
                            sleep(Duration::from_secs(5)).await;
                        }
                        finish(&done, remote.is_closed());
                    }
                );
            } else {
                sleep(Duration::from_secs(2)).await;
                if done.load(Ordering::SeqCst){return;}
                android::notify(1,"Test de surveillance","DockPilot peut vous avertir en arrière-plan. Aucune connexion au serveur en mode démo.");
                sleep(Duration::from_secs(28)).await;
                finish(&done,false);
            }
        });
        self.running = Some(Running {
            job,
            prefs,
            results,
            stopped,
        });
        true
    }
    pub fn stop(&mut self, lost: bool) {
        if let Some(run) = self.running.take() {
            finish(&run.stopped, lost);
        }
    }
    pub fn take_updates(&mut self) -> Option<Vec<V>> {
        let run = self.running.as_mut()?;
        if run.job.is_finished() || !android::monitoring_active() {
            self.stop(false);
            return None;
        }
        run.results
            .has_changed()
            .ok()?
            .then(|| run.results.borrow_and_update().clone())
    }
    pub fn deployment_report(&self) -> bool {
        self.prefs.deployments && android::notifications_enabled()
    }
    fn save(&self) -> bool {
        if let Some(run) = &self.running {
            run.prefs.send_replace(self.prefs.clone());
        }
        file().is_some_and(|path| {
            std::fs::write(path, serde_json::to_vec(&self.prefs).unwrap()).is_ok()
        })
    }
    fn allowed(&mut self) -> bool {
        if let Some((at, value)) = self.permission
            && at.elapsed() < Duration::from_secs(1)
        {
            return value;
        }
        let status = android::notifications_enabled();
        self.permission = Some((Instant::now(), status));
        status
    }
}
impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop(false);
    }
}

pub(super) fn deployed(report: bool, ok: bool) {
    if report {
        let (title, body) = if ok {
            ("Mise à jour terminée", "L’image a été déployée.")
        } else {
            (
                "Échec du déploiement",
                "Vérifiez l’état du conteneur dans DockPilot.",
            )
        };
        android::notify(31, title, body);
    }
}

impl Pilot {
    pub(super) fn show_notice(&mut self, ctx: &Context, t: Theme) {
        let Some(remote) = self.state.remote.as_deref() else {
            return;
        };
        let id = android::tap();
        if id != 0 {
            let key = server(remote);
            self.state.monitor.opened =
                alerts::find_notice(recent(), &key, id, chrono::Utc::now().timestamp());
            if self.state.monitor.opened.is_none() {
                self.notify("Événement expiré ou associé à un autre serveur.", true)
            }
        }
        let Some(item) = self.state.monitor.opened.clone() else {
            return;
        };
        let mut close = false;
        let mut view = None;
        let modal = Modal::new(Id::new("notice-detail"))
            .frame(t.panel())
            .show(ctx, |ui| {
                ui.set_width((ctx.content_rect().width() - 60.).clamp(150., 380.));
                heading(ui, s(&item["title"]));
                ui.label(s(&item["body"]));
                ui.label(operations::clock(&item["time"]));
                let admin = self.state.remote.as_ref().is_some_and(|r| !r.is_observer());
                ScrollArea::vertical()
                    .max_height(ctx.content_rect().height() * 0.4)
                    .show(ui, |ui| {
                        for target in arr(&item["targets"]) {
                            let name = s(target);
                            let found = arr(&self.state.inv["containers"])
                                .iter()
                                .any(|c| c["name"] == name);
                            if !found {
                                ui.label(format!("{name} · absent de l’inventaire"));
                            } else if admin && matches!(item["kind"].as_i64(), Some(11 | 12)) {
                                if btn(ui, &format!("Journaux · {name}")) {
                                    view = Some(name);
                                }
                            } else {
                                ui.label(name);
                            }
                        }
                    });
                close = btn(ui, "Fermer");
            });
        if let Some(name) = view {
            self.incident_logs(name, item["time"].as_u64().unwrap_or(0));
        }
        if view.is_some() || close || modal.should_close() {
            self.state.monitor.opened = None;
        }
    }
    pub(super) fn notification_settings(&mut self, ui: &mut Ui, t: Theme) {
        let demo = self.demo();
        mobile::card(ui, t, |ui| {
            heading(ui, "Notifications Android");
            let active = self.state.monitor.running.is_some();
            let allowed = self.state.monitor.allowed();
            let admin = self.state.remote.as_ref().is_some_and(|r| !r.is_observer());
            if admin {
                if !allowed
                    && mobile::action(ui, "Autoriser les notifications", Some(BLUE))
                    && !android::request_notifications()
                {
                    self.notify("Vérifiez les autorisations Android.", true);
                }
                ui.label("La veille de session requiert le profil Lecture. Pour une surveillance indépendante, configurez la veille autonome du serveur.");
            } else if active {
                if mobile::action(ui, "Arrêter la surveillance", None) {
                    self.state.monitor.stop(false);
                }
            } else if !allowed {
                if mobile::action(ui, "Autoriser les notifications", Some(BLUE))
                    && !android::request_notifications()
                {
                    self.notify(
                        "Autorisez les notifications dans les réglages Android.",
                        true,
                    );
                }
            } else if mobile::action(
                ui,
                if demo {
                    "Tester le suivi (30 s)"
                } else {
                    "Activer la surveillance"
                },
                Some(BLUE),
            ) && !self.state.monitor.start(
                &self.rt,
                self.state.remote.clone(),
                self.state.inv.clone(),
            ) {
                self.notify(
                    "Activez les deux catégories de notifications dans les réglages Android.",
                    true,
                );
            }
            if !admin {
                ui.label(if demo{"La démo envoie une alerte de test sans contacter de serveur."}
                else{"Relevés toutes les 30 s pendant cette session, même en arrière-plan. Fermer l’application ou perdre la connexion arrête le suivi."});
                if !allowed {
                    ui.label("Après autorisation, activez le suivi ici.");
                }
            }
            ui.horizontal_wrapped(|ui| {
                if allowed && btn(ui, "Envoyer un test") {
                    let ok =
                        android::notify(1, "Test DockPilot", "Les notifications sont autorisées.");
                    if !ok {
                        self.notify("Échec de l’envoi. Vérifiez les autorisations.", true);
                    }
                }
                if btn(ui, "Réglages Android") && !android::open_notification_settings() {
                    self.notify("Ouvrez les paramètres de notifications du téléphone.", true);
                }
            });
            if let Some(remote) = self.state.remote.as_deref() {
                ui.collapsing("Incidents récents sur cet appareil",|ui|{
                    ui.small("50 événements au maximum sur sept jours, dans le stockage privé de DockPilot.");
                    let key=server(remote);
                    for row in recent().into_iter().filter(|v|v["server"]==key&&v["time"].as_i64().is_some_and(|t|t>chrono::Utc::now().timestamp()-7*86400)){
                        ui.push_id(row["id"].as_i64(),|ui|{
                            if btn(ui,&format!("{} · {}",operations::clock(&row["time"]),s(&row["title"]))){self.state.monitor.opened=Some(row.clone());}
                            if row["delivered"]!=true{ui.label("Notification refusée par Android.");}
                        });
                    }
                    if btn(ui,"Effacer l’historique local des alertes") && let Ok(_lock)=HISTORY.lock()&&let Some(dir)=android::data_dir(){let _=std::fs::remove_file(dir.join("incidents.json"));}
                });
            }
            let prefs = &mut self.state.monitor.prefs;
            let old = prefs.clone();
            ui.collapsing("Alertes et seuils",|ui|{
                ui.checkbox(&mut prefs.discreet,"Aperçu discret sans nom de service");
                ui.checkbox(&mut prefs.services,"Services indisponibles");
                ui.checkbox(&mut prefs.recoveries,"Retours à la normale");
                ui.checkbox(&mut prefs.updates,"Images à mettre à jour");
                ui.checkbox(&mut prefs.deployments,"Résultat de mes déploiements en administration");
                if prefs.updates{
                    ui.small("Les registres d’images sont consultés au démarrage puis toutes les 6 h. Chaque déploiement exige votre confirmation.");
                }
                ui.checkbox(&mut prefs.resources,"Surcharge du serveur");
                if prefs.resources{
                    for (i,key) in ["Processeur","Mémoire","Disque","Température"].iter().enumerate(){
                        let (max,unit)=if i==3{(110," °C")}else{(100," %")};
                        ui.add(Slider::new(&mut prefs.limits[i],50..=max).text(*key).suffix(unit));
                    }
                    ui.add(DragValue::new(&mut prefs.min_mib).range(0..=1048576).prefix("Réserve par disque ").suffix(" Mio"));
                    for disk in arr(&self.state.live["filesystems"]){
                        let name=s(&disk["name"]);
                        let limit=prefs.disks.entry(name.to_string()).or_insert(prefs.limits[2]);
                        ui.add(Slider::new(limit,50..=100).text(name).suffix(" %"));
                    }
                    ui.small("Une alerte après trois relevés consécutifs au seuil ou au-dessus.");
                }
            });
            if old != *prefs && !self.state.monitor.save() {
                self.notify("Préférences appliquées uniquement à cette session.", true);
            }
        });
        ui.add_space(12.);
        android::local_copies(ui, t, self);
    }
}
