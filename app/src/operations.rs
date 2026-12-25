//! Shared desktop and phone controls for optional on-host monitoring.
use super::*;
#[derive(Default)]
pub(super) struct Panel {
    pub data: V,
    pub status: V,
    service: String,
    mode: usize,
    minutes: u32,
    code: u16,
    url: String,
    hook: String,
    witness: String,
}
impl Drop for Panel {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.url.zeroize();
        self.hook.zeroize();
        self.witness.zeroize();
    }
}
pub(super) fn merge(inv: &mut V, report: &V) {
    if let Some(items) = inv["containers"].as_array_mut() {
        for c in items {
            if let Some(saved) = c.as_object_mut().and_then(|o| o.remove("_dockerHealth")) {
                c["health"] = saved;
            }
            let key = s(&c["name"]);
            if let Some(probe) = report["checks"].get(key) {
                c["_dockerHealth"] = c["health"].clone();
                if c["health"] != "unhealthy" {
                    c["health"] = json!(if probe["active"] == true {
                        "unhealthy"
                    } else if probe["ok"] != true {
                        "unknown"
                    } else if c["health"] == "starting" {
                        "starting"
                    } else {
                        "healthy"
                    });
                }
            }
        }
    }
}
pub(super) fn clock(v: &V) -> String {
    v.as_i64()
        .and_then(|n| chrono::DateTime::from_timestamp(n, 0))
        .map(|d| d.format("%d/%m %H:%M UTC").to_string())
        .unwrap_or_else(|| "jamais".into())
}
impl Pilot {
    pub(super) fn operations_ui(&mut self, ui: &mut Ui, t: Theme) {
        if self.demo() {
            ui.label("Sondes, veille autonome et sauvegardes disponibles sur le serveur connecté.");
            return;
        }
        let observer = self.state.remote.as_ref().is_some_and(|r| r.is_observer());
        let mut action = None;
        let mut logs = None;
        let panel = &mut self.state.ops;
        let status = &panel.status;
        let list = arr(&self.state.inv["containers"]);
        ui.add_space(8.);
        ui.collapsing("Disponibilité et maintenance",|ui|{
            ui.label(format!("Sondes depuis le serveur · dernier passage {}",clock(&status["time"])));
            if status["relayFailed"]==true{ui.colored_label(t.danger(),"Échec d’envoi au relais ou au témoin. Vérifiez la destination.");}
            if status["fresh"]==false{ui.colored_label(t.danger(),"Aucun relevé autonome de moins de 3 min. Vérifiez la minuterie.");}
            else if status["docker"]["active"]==true{ui.colored_label(t.danger(),"Docker ne répond plus.");}
            if let Some(expected)=status["expected"].as_object(){
                for (name,mode) in expected{
                    let row=&status["states"][name];
                    let label=if mode=="ignored"{"Ignoré"}else if status["fresh"]!=true || row.is_null(){"Sans relevé récent"}else if row["active"]==true{"Indisponible"}else if row["bad"]==false{"Actif"}else{"En vérification"};
                    ui.horizontal_wrapped(|ui|{
                        ui.label(format!("Docker · {name} · {label}"));
                        if !observer && row["active"]==true && let Some(since)=row["since"].as_u64() && btn(ui,"Journaux de la panne"){logs=Some((name.clone(),since));}
                    });
                }
            }
            if let Some(items)=status["checks"].as_object(){
                for (name,row) in items{
                    let text=if status["fresh"]!=true || row.is_null(){"Sans relevé récent"}else if row["active"]==true{"En panne"}else if row["ok"]==true{"Réponse conforme"}else{"En vérification"};
                    ui.horizontal_wrapped(|ui|{
                        ui.label(format!("Sonde · {name} · {text}"));
                        if let Some(ms)=row["ms"].as_u64(){ui.small(format!("{ms} ms"));}
                        if let Some(code)=row["status"].as_u64(){ui.small(format!("HTTP {code}"));}
                        if !observer&&let Some(since)=row["since"].as_u64()&&row["active"]==true&&btn(ui,"Voir les journaux"){logs=Some((name.clone(),since));}
                    });
                }
            }
            if let Some(m)=status["maintenance"].as_object(){for (name,until) in m{ui.label(format!("{name} en maintenance jusqu’au {}",clock(until)));}}
            if observer{ui.label("Session de lecture. La configuration exige une session d’administration.");return}
            ui.separator();
            let old=panel.service.clone();
            ComboBox::from_id_salt("guard-service").width(ui.available_width()).selected_text(if old.is_empty(){"Choisir un service"}else{&old}).show_ui(ui,|ui|{
                for c in list{let name=s(&c["name"]); ui.selectable_value(&mut panel.service,name.to_owned(),name);}
                for name in status["checks"].as_object().into_iter().flat_map(|m|m.keys()).chain(status["expected"].as_object().into_iter().flat_map(|m|m.keys())) {
                    if !list.iter().any(|c|c["name"]==*name) {ui.selectable_value(&mut panel.service,name.to_owned(),format!("{name} · absent"));}
                }
            });
            let name=&panel.service;
            if name.is_empty(){return}
            if *name!=old{
                panel.minutes=30;zeroize::Zeroize::zeroize(&mut panel.url);panel.code=200;
                panel.mode=match s(&status["expected"][name]){"required"=>1,"ignored"=>2,_=>0};
            }
            ui.horizontal_wrapped(|ui|{
                ui.add(DragValue::new(&mut panel.minutes).range(1..=360).suffix(" min"));
                for (label,n) in [("Suspendre les alertes",panel.minutes),("Reprendre",0)]{
                    if btn(ui,label){action=Some(json!({"action":"maintenance","service":name,"minutes":n}));}
                }
            });
            ui.horizontal_wrapped(|ui|{
                for (i,key) in ["Automatique","Toujours attendu","Ignorer"].into_iter().enumerate(){ui.selectable_value(&mut panel.mode,i,key);}
            });
            ui.label("Adresse de contrôle depuis le serveur");
            ui.add(TextEdit::singleline(&mut panel.url).min_size(vec2(0.,ui.spacing().interact_size.y)).desired_width(f32::INFINITY).hint_text("https://hôte/santé ou tcp://IP:port"));
            ui.add(DragValue::new(&mut panel.code).range(100..=599).prefix("Code HTTP attendu "));
            ui.small("Sans identifiant. Délai de 3 secondes. Deux échecs ouvrent un incident. Une adresse vide conserve la sonde existante.");
            let mode=["auto","required","ignored"][panel.mode];
            if btn(ui,"Enregistrer la règle"){
                action=Some(json!({"action":"save","service":name,"url":panel.url.trim(),"mode":mode,"code":panel.code}));
            }
            if status["checks"].get(name).is_some() && btn(ui,"Retirer la sonde"){
                action=Some(json!({"action":"save","service":name,"url":"","mode":mode,"remove":true}));
            }
        });
        if observer {
            return;
        }
        ui.collapsing("Veille autonome et relais HTTPS",|ui|{
            if btn(ui,"Lire la configuration du serveur"){action=Some(json!({"action":"status"}));}
            ui.label("La surveillance continue lorsque DockPilot est fermé. Chaque minute, systemd vérifie les services toujours attendus et les sondes configurées. Le relais reçoit les noms concernés par POST. Un témoin externe doit signaler les battements manquants si ce serveur tombe.");
            let data=&panel.data;
            if !data.is_null(){
                ui.label(if data["installed"]==true{"Minuterie installée · contrôlez le dernier passage."}else{"Veille autonome non installée."});
                for (key,label,input) in [("relay","Relais d’incident",&mut panel.hook),("heartbeat","Témoin indépendant",&mut panel.witness)]{
                    ui.push_id(key,|ui|{
                        ui.label(format!("{label} · {}",if data[key]==true{"configuré"}else{"absent"}));
                        ui.add(TextEdit::singleline(input).password(true).hint_text("https://…").min_size(vec2(0.,ui.spacing().interact_size.y)).desired_width(f32::INFINITY));
                        if !input.is_empty()&&btn(ui,"Configurer la destination") {action=Some(json!({"action":key,"url":input.trim()}));zeroize::Zeroize::zeroize(input);}
                        if data[key]==true&&btn(ui,"Effacer la destination"){action=Some(json!({"action":key,"url":""}));}
                    });
                }
                ui.horizontal_wrapped(|ui|{
                    for (key,label) in [("install","Installer ou actualiser"),("test","Lancer un relevé"),("uninstall","Arrêter et désinstaller")]{
                        if btn(ui,label){action=Some(json!({"action":key}));}
                    }
                });
            }
        });
        ui.collapsing("Journal des interventions",|ui|{
            ui.small("500 événements au plus, pendant 30 jours. L’UID de connexion est fourni par Linux si disponible. Le nom déclaré par le client reste indicatif.");
            if btn(ui,"Actualiser le journal"){action=Some(json!({"action":"status"}));}
            ScrollArea::vertical().id_salt("journal").max_height(280.).min_scrolled_height(190.).show(ui,|ui|{
                for row in arr(&panel.data["journal"]){
                    let a=&row["actor"];
                    ui.label(format!("{} · {} {} · {} · {}",clock(&row["time"]),s(&row["op"]),s(&row["action"]),s(&row["target"]),s(&row["result"])));
                    ui.small(format!("{} · compte déclaré {} · sudo {} · UID de connexion {} · UID effectif {} · {}",s(&a["role"]),s(&a["declared"]),s(&a["sudo"]),a["loginUid"],a["uid"],s(&row["id"])));
                    ui.separator();
                }
            });
        });
        if let Some(msg) = self.state.errors.get("operations") {
            ui.colored_label(t.danger(), msg);
        }
        if self.state.pending.contains_key("operations") {
            ui.spinner();
        }
        if let Some((name, time)) = logs {
            self.incident_logs(&name, time);
        }
        if let Some(p) = action {
            let msg = match s(&p["action"]) {
                "install" => {
                    "Installe le programme de surveillance et la minuterie systemd sous root. Les destinations configurées seront contactées chaque minute."
                }
                "uninstall" => {
                    "Arrête la veille autonome. Les réglages locaux restent sur le serveur et le témoin peut signaler une panne."
                }
                "relay" | "heartbeat" => {
                    "Seule la destination sélectionnée sera modifiée. Les adresses sont privées sur le serveur. Une adresse vide supprime l’envoi."
                }
                "test" => {
                    "Contacte les sondes, le relais et le témoin configurés depuis ce serveur."
                }
                _ => "",
            };
            if msg.is_empty() {
                self.call("operations", p)
            } else {
                self.ask(
                    "Modifier ou tester la veille ?",
                    msg,
                    "Confirmer",
                    "operations",
                    p,
                    false,
                )
            }
        }
        self.recovery_ui(ui, t);
    }
    pub(super) fn incident_logs(&mut self, name: &str, time: u64) {
        if let Some(c) = arr(&self.state.inv["containers"])
            .iter()
            .find(|c| c["name"] == name)
            .cloned()
        {
            self.close_service();
            self.open_service(&c, 0);
            if let Some(d) = self.state.drawer.as_mut() {
                d.tab = 1;
                d.follow = false;
                d.log_time = time;
                let id = d.id.clone();
                self.call("logs", json!({"id":id,"around":time,"tail":10000}));
            }
        } else {
            self.notify(
                "Conteneur absent. Son historique peut avoir été supprimé.",
                true,
            )
        }
    }
}

#[test]
fn probe_failure_overrides_running_and_stale_is_unknown() {
    let mut inv = json!({"containers":[{"name":"web","health":"healthy","state":"running"}]});
    for (probe, health) in [
        (json!({"ok":false,"active":true}), "unhealthy"),
        (V::Null, "unknown"),
        (json!({"ok":true}), "healthy"),
    ] {
        merge(&mut inv, &json!({"checks":{"web":probe}}));
        assert_eq!(inv["containers"][0]["health"], health);
    }
    merge(&mut inv, &json!({}));
    assert_eq!(inv["containers"][0]["health"], "healthy");
}
