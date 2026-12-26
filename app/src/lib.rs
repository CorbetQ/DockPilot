use eframe::egui::{self, *};
use serde_json::{Value as V, json};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use tokio::runtime::Runtime;
mod access;
#[cfg(any(test, target_os = "android"))]
mod alerts;
#[cfg(target_os = "android")]
mod android;
#[cfg(all(test, not(target_os = "android")))]
#[path = "android/biometric/approval.rs"]
mod android_approval;
#[cfg(all(test, not(target_os = "android")))]
#[path = "android/insets.rs"]
mod android_insets;
#[cfg(all(test, not(target_os = "android")))]
#[path = "android/keyboard.rs"]
mod android_keyboard;
mod api_login;
mod approval;
mod dashboard;
mod demo;
mod details;
mod editor;
#[cfg(any(windows, test))]
mod integrity;
mod migration;
mod mobile;
mod operations;
mod phone_login;
mod recovery;
mod remote;
#[cfg(test)]
mod snapshots;
mod ssh_root;
mod terminal;
mod updates;
#[cfg(any(test, target_os = "android"))]
mod vault;
mod visuals;
#[cfg(target_os = "android")]
mod watch;
use details::Drawer;
use editor::Editor;
use visuals::Theme;
use visuals::*;

type Op = &'static str;
fn s(v: &V) -> &str {
    v.as_str().unwrap_or_default()
}
fn arr(v: &V) -> &[V] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn short(id: &str) -> &str {
    id.get(..12).unwrap_or(id)
}
fn theme_file() -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    return android::data_dir().map(|dir| dir.join("theme"));
    #[cfg(not(target_os = "android"))]
    std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
        .map(|p| PathBuf::from(p).join("DockPilot/theme"))
}

#[derive(Default)]
struct Login {
    name: String,
    profiles: Option<Vec<V>>,
    rotation: Option<access::Rotation>,
    host: String,
    port: String,
    user: String,
    password: String,
    key: String,
    by_key: bool,
    access: access::Mode,
    choose_access: bool,
    prompt_access: bool,
    focus_admin: bool,
    separate_password: bool,
    admin_password: String,
    show: bool,
    loading: bool,
    error: String,
    help: bool,
}
impl Login {
    fn load() -> Self {
        Self::from_profile(&remote::profile())
    }
    fn from_profile(p: &V) -> Self {
        Self {
            name: s(&p["name"]).into(),
            host: s(&p["host"]).into(),
            port: p["port"].as_u64().unwrap_or(22).to_string(),
            user: p["user"].as_str().unwrap_or("dockpilot-view").into(),
            by_key: p.is_null() || p["by_key"] == true,
            access: if p.is_null() {
                access::Mode::Observe
            } else {
                serde_json::from_value(p["access"].clone()).unwrap_or_default()
            },
            separate_password: p["separate_password"] == true,
            ..Default::default()
        }
    }
}
enum Event {
    Api(Result<remote::api::Outcome, String>),
    Verify(String, mpsc::Sender<bool>),
    Connected(Result<Arc<remote::Remote>, String>),
    Output(u64, Option<Vec<u8>>),
    Reply(Op, u64, Result<V, String>),
}
#[derive(Clone, Copy, PartialEq, Default)]
enum Page {
    #[default]
    Home,
    Containers,
    Projects,
    Performance,
    Storage,
    Settings,
}
const PAGES: [(Page, &str); 6] = [
    (Page::Home, "Vue d’ensemble"),
    (Page::Containers, "Conteneurs"),
    (Page::Projects, "Projets Compose"),
    (Page::Performance, "Performances"),
    (Page::Storage, "Stockage"),
    (Page::Settings, "Paramètres"),
];
struct Confirm {
    title: String,
    description: String,
    verb: String,
    op: Op,
    payload: V,
    check: String,
    answer: String,
    danger: bool,
    changes: String,
    reveal: bool,
}
struct TerminalRequest {
    op: Op,
    payload: V,
    seq: u64,
    generation: u64,
}

#[derive(Default)]
struct Session {
    terminal_tx: Option<tokio::sync::mpsc::UnboundedSender<TerminalRequest>>,
    remote: Option<Arc<remote::Remote>>,
    demo: Option<demo::Demo>,
    page: Page,
    inv: V,
    live: V,
    sampling: dashboard::telemetry::Sampling,
    base: V,
    series: VecDeque<V>,
    past: V,
    storage: V,
    collector: V,
    recovery: V,
    ops: operations::Panel,
    ssh_root: V,
    api_setup: api_login::Setup,
    polls: HashMap<Op, Instant>,
    pending: HashMap<Op, u64>,
    next: u64,
    errors: HashMap<Op, String>,
    hours: u32,
    chart: usize,
    source: String,
    query: String,
    state: usize,
    group: String,
    images: bool,
    focus_search: bool,
    drawer: Option<Drawer>,
    editor: Option<Editor>,
    confirm: Option<Confirm>,
    toast: Option<(String, bool, Instant)>,
    terminal_generation: u64,
    updates: updates::Updates,
    migration: Option<migration::Migration>,
    #[cfg(target_os = "android")]
    monitor: watch::Monitor,
}
struct Pilot {
    rt: Runtime,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    ctx: Context,
    form: Login,
    api: api_login::Form,
    approval: Option<approval::Pending>,
    #[cfg(windows)]
    hwnd: isize,
    #[cfg(target_os = "android")]
    vault: vault::Vault,
    verify: Option<(String, mpsc::Sender<bool>)>,
    dark: bool,
    state: Session,
}
fn mutating(op: Op) -> bool {
    matches!(
        op,
        "recreate"
            | "action"
            | "composeApply"
            | "composeMigrate"
            | "collector"
            | "recovery"
            | "operations"
            | "updateContainer"
            | "sshRootSet"
            | "apiInstall"
    )
}
fn new_bus() -> (mpsc::Sender<Event>, mpsc::Receiver<Event>) {
    mpsc::channel()
}
impl Pilot {
    fn new(ctx: &Context) -> Self {
        let dark = theme_file()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .as_deref()
            == Some("dark");
        visuals::init(ctx, dark);
        let (tx, rx) = new_bus();
        Self {
            tx,
            rx,
            rt: tokio::runtime::Builder::new_multi_thread()
                .worker_threads(3)
                .enable_all()
                .build()
                .unwrap(),
            ctx: ctx.clone(),
            dark,
            verify: None,
            form: Login::load(),
            api: api_login::Form::default(),
            approval: None,
            #[cfg(windows)]
            hwnd: 0,
            #[cfg(target_os = "android")]
            vault: vault::Vault::new(),
            state: Session {
                hours: 1,
                ..Default::default()
            },
        }
    }
    fn toggle(&mut self) {
        self.dark = !self.dark;
        style(&self.ctx, self.dark);
        if let Some(path) = theme_file() {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(path, if self.dark { "dark" } else { "light" });
        }
    }
    fn demo(&self) -> bool {
        self.state.demo.is_some()
    }
    fn host(&self) -> &str {
        if self.demo() {
            "192.168.1.42"
        } else {
            self.form.host.trim()
        }
    }
    fn login(&mut self) {
        self.login_pinned(None);
    }
    fn login_pinned(&mut self, pin: Option<String>) {
        if self.form.loading {
            return;
        }
        let f = &mut self.form;
        if f.access == access::Mode::Observe && matches!(f.user.trim(), "" | "root") {
            f.error = "Indiquez le compte de lecture dédié, sans droits root ou Docker.".into();
            return;
        }
        if pin.is_none() && f.rotation.as_ref().is_some_and(|r| !r.valid(f)) {
            f.error =
                "Réassociation incomplète. Vérifiez le serveur et son empreinte dans Profils."
                    .into();
            return;
        }
        if f.access.elevated() && matches!(f.user.trim(), "" | "root") {
            f.error = "Pour passer root après la connexion, indiquez d’abord l’identifiant SSH de votre compte standard.".into();
            return;
        }
        if f.needs_prompt() && f.admin_password.is_empty() {
            f.prompt_access = true;
            f.focus_admin = true;
            return;
        }
        #[cfg(target_os = "android")]
        self.vault.connecting(f, pin.is_some());
        let (mode, admin_password) = f.access_parameters();
        let key = std::mem::take(&mut f.key);
        let mut p = json!({
            "name": f.name.trim(), "host": f.host.trim(), "port": f.port.parse::<u16>().unwrap_or_default(),
            "user": f.user.trim(), "method": if f.by_key {"key"} else {"password"},
            "elevation": mode, "access":f.access, "separate_password":f.separate_password
        });
        if let Some(pin) = pin {
            p["pin"] = V::String(pin);
        } else if let Some(rotation) = f.rotation.take() {
            p["rotation"] = rotation.pins();
        }
        p["keyPath"] = V::String(key);
        p["password"] = V::String(std::mem::take(&mut f.password));
        p["elevationPassword"] = V::String(admin_password);
        f.clear_credentials();
        // Clear TextEdit undo stacks as soon as the connection takes ownership.
        self.ctx.memory_mut(|m| m.data.clear());
        f.loading = true;
        f.error.clear();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let vt = tx.clone();
            let repaint = ctx.clone();
            let res = remote::connect(p, move |fp| {
                let (send, recv) = mpsc::channel();
                let _ = vt.send(Event::Verify(fp, send));
                repaint.request_repaint();
                recv.recv_timeout(Duration::from_secs(110)).unwrap_or(false)
            })
            .await
            .map(Arc::new)
            .map_err(|e| e.to_string());
            let _ = tx.send(Event::Connected(res));
            ctx.request_repaint();
        });
    }
    fn logout(&mut self, reason: &str) {
        self.approval = None;
        let api = self.on_api();
        self.api = api_login::Form::default();
        #[cfg(target_os = "android")]
        {
            self.state.monitor.stop(!reason.is_empty());
            self.vault.disconnected(!reason.is_empty());
        }
        if let Some(r) = self.state.remote.take() {
            self.rt.spawn(async move {
                r.close().await;
            });
        }
        (self.tx, self.rx) = new_bus();
        self.state = Session {
            hours: 1,
            ..Default::default()
        };
        self.form.clear_credentials();
        self.form = Login::load();
        if api {
            self.open_api();
        }
        self.form.error = reason.to_owned();
        self.ctx.memory_mut(|m| m.data.clear());
    }
    fn notify(&mut self, message: impl Into<String>, error: bool) {
        self.state.toast = Some((message.into(), error, Instant::now()));
    }
    fn busy(&self) -> bool {
        self.state.pending.keys().any(|op| mutating(op))
    }
    fn ask(
        &mut self,
        title: &str,
        description: &str,
        verb: &str,
        op: Op,
        payload: V,
        danger: bool,
    ) {
        if (mutating(op) || matches!(op, "download" | "updateSelection"))
            && self.state.remote.as_ref().is_some_and(|r| r.is_observer())
        {
            self.notify(
                "Lecture seule. Dans les réglages, changez de compte SSH pour administrer.",
                true,
            );
            return;
        }
        self.state.confirm = Some(Confirm {
            title: title.into(),
            description: description.into(),
            verb: verb.into(),
            op,
            payload,
            danger,
            check: String::new(),
            answer: String::new(),
            changes: String::new(),
            reveal: false,
        })
    }
    // PTY writes, resizes and close/open pairs must reach SSH in UI order.
    // The other SSH channels (monitoring, files, Compose) stay independent.
    fn attach(&mut self, remote: Arc<remote::Remote>) {
        let (terminal_tx, mut receiver) = tokio::sync::mpsc::unbounded_channel::<TerminalRequest>();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        if !remote.is_observer() {
            self.rt
                .spawn(remote::Remote::watch_admin(Arc::downgrade(&remote)));
        }
        self.state.remote = Some(remote.clone());
        self.state.terminal_tx = Some(terminal_tx);
        self.rt.spawn(async move {
            while let Some(TerminalRequest {
                op,
                payload,
                seq,
                generation,
            }) = receiver.recv().await
            {
                if receiver.is_closed() {
                    break;
                }
                let out = tx.clone();
                let repaint = ctx.clone();
                let emit = Arc::new(move |bytes| {
                    let _ = out.send(Event::Output(generation, bytes));
                    repaint.request_repaint();
                });
                let result = remote
                    .call(op, payload, emit)
                    .await
                    .map_err(|e| e.to_string());
                if tx.send(Event::Reply(op, seq, result)).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
    }
    fn call(&mut self, op: Op, p: V) {
        if !self.demo() && approval::required(op, &p) {
            if !matches!(op, "forgetLogin" | "removeCopy")
                && self.state.remote.as_ref().is_none_or(|r| r.is_observer())
            {
                self.notify("Lecture seule. Connectez-vous en administration SSH.", true);
                return;
            }
            if self.busy() {
                self.notify("Une opération est déjà en cours.", true);
                return;
            }
            self.request_approval(approval::Intent::Operation(op, p));
            return;
        }
        self.dispatch_approved(op, p)
    }
    fn dispatch_approved(&mut self, op: Op, p: V) {
        if mutating(op) && self.busy() {
            self.notify("Une opération est déjà en cours.", true);
            return;
        }
        if op == "updateSelection" {
            self.deploy_selection(p);
            return;
        }
        if op == "changeLogin" {
            self.logout("");
            self.api = api_login::Form::default();
            return;
        }
        #[cfg(target_os = "android")]
        if op == "removeCopy" {
            match android::remove_copy(&p) {
                Ok(()) => self.notify("Copie locale supprimée.", false),
                Err(message) => self.notify(message, true),
            }
            return;
        }
        #[cfg(target_os = "android")]
        if op == "forgetLogin" {
            self.forget_login();
            return;
        }
        if op == "discard" {
            self.state.editor = None;
            return;
        }
        let st = &mut self.state;
        if op == "sshRootSet" {
            st.pending.remove("sshRootStatus");
            st.errors.remove("sshRootStatus");
        }
        if op == "updateContainer" {
            st.updates.begin_deploy(s(&p["id"]));
        }
        let seq = st.next;
        st.next += 1;
        st.pending.insert(op, seq);
        st.polls.insert(op, Instant::now());
        if !matches!(
            op,
            "live" | "hostLive" | "inventory" | "history" | "collector"
        ) {
            st.errors.remove(op);
        }
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        if let Some(demo) = st.demo.as_mut() {
            let _ = tx.send(Event::Reply(
                op,
                seq,
                demo.call(op, &p).map_err(|e| e.to_string()),
            ));
            ctx.request_repaint();
        } else if op.starts_with("terminal") {
            let req = TerminalRequest {
                op,
                payload: p,
                seq,
                generation: st.terminal_generation,
            };
            if !st
                .terminal_tx
                .as_ref()
                .is_some_and(|queue| queue.send(req).is_ok())
            {
                let _ = tx.send(Event::Reply(op, seq, Err("Terminal déconnecté.".into())));
            }
        } else if let Some(remote) = st.remote.clone() {
            #[cfg(target_os = "android")]
            let report = if op == "updateContainer"
                || (op == "composeApply" && p["action"] == "update")
                || (op == "composeMigrate" && p["action"] == "apply")
            {
                st.monitor.deployment_report()
            } else {
                false
            };
            self.rt.spawn(async move {
                let result = remote
                    .call(
                        if op == "hostLive" { "live" } else { op },
                        p,
                        Arc::new(|_| {}),
                    )
                    .await
                    .map_err(|e| e.to_string());
                #[cfg(target_os = "android")]
                watch::deployed(report, result.is_ok());
                let _ = tx.send(Event::Reply(op, seq, result));
                ctx.request_repaint();
            });
        }
    }
    fn received(&mut self, op: Op, seq: u64, result: Result<V, String>) {
        let st = &mut self.state;
        if st.pending.get(op) != Some(&seq) {
            return;
        }
        st.pending.remove(op);
        if op == "composeMigrate" {
            if let Some(migration) = &mut st.migration {
                let applying = migration.applying();
                migration.received(result);
                if applying {
                    for key in ["inventory", "storage"] {
                        st.pending.remove(key);
                        st.polls.remove(key);
                    }
                }
            }
            return;
        }
        if op == "checkUpdates" {
            match result {
                Ok(v) => st.updates.finish_batch(Ok(v)),
                Err(ref msg) => st.updates.finish_batch(Err(msg)),
            };
            st.updates.reconcile(&st.inv);
            return;
        }
        if op == "updateContainer" {
            st.polls.remove("inventory");
            st.pending.remove("inventory");
            st.polls.remove("storage");
            st.pending.remove("storage");
            match &result {
                Ok(v) => st
                    .updates
                    .end_deploy(v.as_str().unwrap_or("Mise à jour terminée."), false),
                Err(message) => st.updates.end_deploy(message, true),
            }
        }
        let mut v = match result {
            Ok(v) => {
                st.errors.remove(op);
                v
            }
            Err(msg) => {
                st.errors.insert(op, msg.clone());
                if op == "incidents" {
                    // A previous response may have been healthy. Invalidate all cached probes.
                    st.ops.status["fresh"] = json!(false);
                    if let Some(checks) = st.ops.status["checks"].as_object_mut() {
                        for value in checks.values_mut() {
                            *value = V::Null;
                        }
                    }
                    operations::merge(&mut st.inv, &st.ops.status);
                }
                if op == "sshRootSet" || op == "sshRootStatus" {
                    st.ssh_root = V::Null;
                }
                if !matches!(
                    op,
                    "inventory"
                        | "incidents"
                        | "live"
                        | "hostLive"
                        | "history"
                        | "logs"
                        | "files"
                        | "preview"
                        | "storage"
                        | "config"
                        | "composeRead"
                        | "sshRootStatus"
                        | "sshRootSet"
                ) {
                    self.notify(msg, true)
                }
                if mutating(op) {
                    self.state.polls.remove("inventory");
                }
                return;
            }
        };
        match op {
            "apiInstall" => self.api_installed(v),
            "operations" => {
                st.ops.status = v.clone();
                st.ops.data = v;
                st.polls.remove("incidents");
                st.pending.remove("incidents");
            }
            "incidents" => {
                st.ops.status = v;
                operations::merge(&mut st.inv, &st.ops.status);
            }
            "recovery" => st.recovery = v,
            "inventory" => {
                operations::merge(&mut v, &st.ops.status);
                st.updates.reconcile(&v);
                st.inv = v;
                st.reconcile_source();
            }
            "updateContainer" => {
                self.close_service();
                self.notify(v.as_str().unwrap_or("Mise à jour terminée."), false);
            }
            "hostLive" | "live" => st.apply_measurement(op, v),
            "history" => st.past = v,
            "storage" => st.storage = v,
            "collector" => st.collector = v,
            "sshRootStatus" | "sshRootSet" => {
                st.ssh_root = v;
                if op == "sshRootSet" {
                    self.notify("Configuration SSH appliquée et vérifiée.", false);
                }
            }
            "action" | "recreate" | "composeApply" => {
                let validate =
                    st.editor.as_ref().is_some_and(|e| e.validating) && op == "composeApply";
                if !validate {
                    st.editor = None;
                    if op == "recreate" || st.drawer.as_ref().is_some_and(|d| d.removing) {
                        self.close_service()
                    }
                    self.state.polls.remove("inventory");
                }
                self.notify(v.as_str().unwrap_or("Opération terminée."), false);
            }
            "composeRead" => {
                if let Some(e) = &mut st.editor {
                    e.loaded(v)
                }
            }
            "download" => self.notify(v.as_str().unwrap_or("Téléchargement terminé."), false),
            _ => {
                if let Some(d) = &mut st.drawer {
                    d.result(op, v)
                }
            }
        }
    }
    fn process(&mut self) {
        for _ in 0..400 {
            let Ok(ev) = self.rx.try_recv() else { break };
            match ev {
                Event::Api(r) => self.api_result(r),
                Event::Connected(r) => {
                    self.form.loading = false;
                    self.verify = None;
                    match r {
                        Ok(remote) => {
                            #[cfg(target_os = "android")]
                            self.vault.connected(remote.fingerprint());
                            self.attach(remote)
                        }
                        Err(e) => {
                            #[cfg(target_os = "android")]
                            self.vault.disconnected(false);
                            self.form.error = e;
                        }
                    }
                }
                Event::Verify(fp, tx) => self.verify = Some((fp, tx)),
                Event::Reply(op, seq, v) => self.received(op, seq, v),
                Event::Output(gen_id, bytes) => {
                    if self.state.terminal_generation == gen_id
                        && let Some(d) = &mut self.state.drawer
                    {
                        if let Some(data) = bytes {
                            d.term.feed(&data)
                        } else {
                            d.ended = true
                        }
                    }
                }
            }
        }
        if self.state.remote.as_ref().is_some_and(|r| r.is_closed()) {
            let expired = self.state.remote.as_ref().is_some_and(|r| r.expired());
            self.logout(if self.on_api() {
                "Session API expirée ou révoquée. Reconnectez-vous."
            } else if expired {
                remote::EXPIRED
            } else {
                "Connexion SSH interrompue. Reconnectez-vous pour vérifier l’état réel du serveur."
            })
        }
    }
    fn poll(&mut self, op: Op, seconds: u64, payload: V) {
        if !self.state.pending.contains_key(op)
            && self
                .state
                .polls
                .get(op)
                .is_none_or(|t| t.elapsed().as_secs() >= seconds)
        {
            self.call(op, payload)
        }
    }
    fn tick(&mut self) {
        #[cfg(target_os = "android")]
        if let Some(rows) = self.state.monitor.take_updates() {
            self.state.updates.merge_monitor(&rows, &self.state.inv);
        }
        if !self.demo() {
            self.poll("incidents", 15, json!({}));
        }
        self.advance_scan();
        self.poll_measurements();
        self.poll("inventory", 15, json!({}));
        match self.state.page {
            Page::Home | Page::Performance => self.poll(
                "history",
                180,
                json!({"id":short(&self.state.source),"hours":self.state.hours}),
            ),
            Page::Storage => self.poll("storage", 300, json!({})),
            Page::Settings => self.poll("collector", 60, json!({"action":"status"})),
            _ => (),
        }
        if let Some(d) = &self.state.drawer
            && d.tab == 1
            && d.follow
        {
            self.poll("logs", 2, json!({"id":d.id,"tail":500}));
        }
    }
    fn new_history(&mut self) {
        self.state.errors.remove("history");
        self.state.past = V::Null;
        self.state.polls.remove("history");
        self.state.pending.remove("history");
    }
    fn go(&mut self, page: Page) {
        if self.state.page != page {
            self.state.updates.open = false;
            self.state.source.clear();
            self.new_history();
            self.state.hours = if page == Page::Performance { 24 } else { 1 };
            self.state.chart = 0
        }
        self.state.page = page;
        self.state.polls.remove("storage");
        self.state.polls.remove("collector");
    }
    fn overlays(&mut self, ctx: &Context) {
        let t = Theme::new(self.dark);
        self.access_dialogs(ctx, t);
        if self.state.drawer.is_some() {
            self.service_ui(ctx, t)
        }
        if self.state.editor.is_some() {
            self.editor_ui(ctx, t)
        }
        if self.state.migration.is_some() {
            self.migration_ui(ctx, t);
        }
        let max_width = (ctx.content_rect().width() - 60.).max(180.);
        let max_height = (ctx.content_rect().height() - 60.).max(120.);
        if let Some((fp, tx)) = self.verify.take() {
            let mut answer = None;
            Modal::new(Id::new("trust")).frame(t.panel()).show(ctx,|ui|{
                ui.set_width(max_width.min(455.));
                ScrollArea::vertical().max_height(max_height).show(ui,|ui|{
                    heading(ui,"Vérification SSH");
                    ui.label(format!("Serveur [{}]:{}",self.form.host,self.form.port));
                    ui.label("Comparez cette empreinte avec celle de votre serveur avant d’envoyer vos identifiants.");
                    ui.add(Label::new(RichText::new(&fp).monospace()).wrap());
                    ui.horizontal_wrapped(|ui|{
                        if btn(ui, "Annuler") { answer = Some(false) }
                        if primary(ui, "Faire confiance") { answer = Some(true) }
                    });
                });
            });
            if let Some(v) = answer {
                let _ = tx.send(v);
            } else {
                self.verify = Some((fp, tx))
            }
        }
        if let Some(mut q) = self.state.confirm.take() {
            let mut done = None;
            let modal = Modal::new(Id::new("confirmation"))
                .frame(t.panel())
                .show(ctx, |ui| {
                    ui.set_width(max_width.min(470.));
                    // Leave room for the action row on phones and larger dialogs.
                    ui.set_max_height(max_height);
                    if ctx.content_rect().width() < 900. || ctx.content_rect().height() < 650. {
                        ui.spacing_mut().interact_size.y = 48.;
                    }
                    ScrollArea::vertical()
                        .max_height(max_height)
                        .show(ui, |ui| {
                            heading(ui, &q.title);
                            if self.state.remote.is_some() {
                                ui.label(
                                    RichText::new(self.login_target()).strong().color(t.primary),
                                );
                            }
                            ui.label(&q.description);
                            if !q.changes.is_empty() {
                                ui.collapsing("Comparer les modifications filtrées", |ui| {
                                    ScrollArea::vertical().max_height(180.).show(ui, |ui| {
                                        ui.monospace(remote::redact(&q.changes));
                                    });
                                });
                                ui.checkbox(&mut q.reveal, "Afficher l’original avec les secrets");
                                if q.reveal {
                                    ScrollArea::vertical().max_height(240.).show(ui, |ui| {
                                        ui.monospace(&q.changes);
                                    });
                                }
                            }
                            if !q.check.is_empty() {
                                ui.label(format!("Saisissez « {} » pour confirmer.", q.check));
                                ui.add(
                                    TextEdit::singleline(&mut q.answer)
                                        .min_size(vec2(0., ui.spacing().interact_size.y))
                                        .desired_width(f32::INFINITY),
                                );
                            }
                            ui.horizontal_wrapped(|ui| {
                                if btn(ui, "Annuler") {
                                    done = Some(false)
                                }
                                ui.add_enabled_ui(q.check == q.answer, |ui| {
                                    if colored(ui, &q.verb, if q.danger { RED } else { BLUE }) {
                                        done = Some(true)
                                    }
                                });
                            });
                        });
                });
            if done == Some(true) {
                self.call(q.op, q.payload)
            } else if done.is_none() && !modal.should_close() {
                self.state.confirm = Some(q)
            }
        }
        if let Some((msg, bad, time)) = &self.state.toast
            && time.elapsed().as_secs() < if *bad { 8 } else { 4 }
        {
            Area::new(Id::new("notice"))
                .order(Order::Tooltip)
                .anchor(Align2::RIGHT_BOTTOM, [-18., -18.])
                .interactable(false)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(if *bad { RED } else { rgb(0x193254) })
                        .inner_margin(14)
                        .corner_radius(10)
                        .show(ui, |ui| {
                            ui.set_max_width(max_width.min(425.));
                            ui.colored_label(Color32::WHITE, msg);
                        });
                });
        }
    }
}
impl eframe::App for Pilot {
    #[cfg(target_os = "android")]
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        // Reserve a dark strip for the system's light status and gesture icons.
        rgb(0x171f31).to_normalized_gamma_f32()
    }
    fn raw_input_hook(&mut self, _ctx: &Context, input: &mut egui::RawInput) {
        #[cfg(target_os = "android")]
        {
            android::fit_screen(_ctx, input);
            if self.approval.is_none() {
                self.vault.observe_focus(input);
            }
        }
        if !input.focused
            || input
                .events
                .iter()
                .any(|e| matches!(e, egui::Event::WindowFocused(false)))
        {
            // An authenticated terminal is a standing grant to run commands.
            // End it when the application leaves the foreground. The native
            // prompt itself takes focus before terminalOpen is dispatched.
            if self.approval.is_none()
                && !self.demo()
                && self.state.drawer.as_ref().is_some_and(|d| d.tab == 2)
            {
                self.close_service();
            }
            self.state.api_setup.conceal();
            self.form.show = false;
            if let Some(drawer) = &mut self.state.drawer {
                drawer.reveal = false;
            }
            if let Some(editor) = &mut self.state.editor {
                editor.conceal();
            }
            if let Some(q) = &mut self.state.confirm {
                q.reveal = false;
            }
        }
    }
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        #[cfg(windows)]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            self.hwnd = match _frame.window_handle().map(|w| w.as_raw()) {
                Ok(RawWindowHandle::Win32(w)) => w.hwnd.get(),
                _ => 0,
            };
        }
        self.draw(ctx)
    }
    fn on_exit(&mut self, #[cfg(not(windows))] _: Option<&eframe::glow::Context>) {
        if let Some((_, tx)) = self.verify.take() {
            let _ = tx.send(false);
        }
        #[cfg(target_os = "android")]
        {
            self.state.monitor.stop(false);
            self.vault.disconnected(false);
        }
        self.form.clear_credentials();
        if let Some(remote) = self.state.remote.take() {
            self.rt.block_on(async {
                let _ = tokio::time::timeout(Duration::from_secs(2), remote.close()).await;
            });
        }
    }
}
impl Pilot {
    fn draw(&mut self, ctx: &Context) {
        self.process();
        self.state.api_setup.expire();
        if self.approval_gate(ctx, Theme::new(self.dark)) {
            return;
        }
        if let Some(remote) = self.state.remote.as_ref()
            && ctx.input(|i| {
                i.focused
                    && i.events.iter().any(|e| {
                        matches!(
                            e,
                            egui::Event::PointerButton { pressed: true, .. }
                                | egui::Event::Key { pressed: true, .. }
                                | egui::Event::MouseWheel { .. }
                                | egui::Event::Text(_)
                        )
                    })
            })
        {
            remote.activity();
        }
        let t = Theme::new(self.dark);
        #[cfg(target_os = "android")]
        if self.biometric_gate(ctx, t) {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        let phone = ctx.content_rect().width() < 900. || ctx.content_rect().height() < 650.;
        if self.demo() || self.state.remote.is_some() {
            self.tick();
            if phone {
                self.mobile_workspace(ctx, t)
            } else {
                self.workspace(ctx, t)
            }
        } else if self.api.open {
            self.api_login_ui(ctx, t);
        } else if cfg!(target_os = "android") || phone {
            self.phone_login(ctx, t)
        } else {
            self.login_ui(ctx, t)
        }
        self.overlays(ctx);
        #[cfg(target_os = "android")]
        self.show_notice(ctx, t);
        #[cfg(target_os = "android")]
        self.protect_sensitive_window();
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}
#[cfg(not(target_os = "android"))]
pub fn run_desktop() -> eframe::Result {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../assets/icon.png")).unwrap();
    let viewport = ViewportBuilder::default()
        .with_inner_size([1420., 940.])
        .with_min_inner_size([995., 702.])
        .with_icon(icon);
    eframe::run_native(
        "DockPilot",
        eframe::NativeOptions {
            viewport,
            ..Default::default()
        },
        Box::new(|cc| Ok(Box::new(Pilot::new(&cc.egui_ctx)))),
    )
}
