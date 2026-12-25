//! Archive inventory and isolated restoration drills for both clients.
use super::*;

fn matching_external(row: &V, rows: &[V]) -> bool {
    row["source"] == "local"
        && row["revision"].is_string()
        && rows.iter().any(|other| {
            other["source"] == "external"
                && other["project"] == row["project"]
                && other["id"] == row["id"]
                && other["revision"] == row["revision"]
        })
}

fn archive_ui(ui: &mut Ui, t: Theme, row: &V, external: bool, exported: bool) -> Option<V> {
    let local = row["source"] == "local";
    let project = s(&row["project"]);
    let id = s(&row["id"]);
    let kind = if project.is_empty() {
        "Conteneur"
    } else {
        project
    };
    let date = operations::clock(&row["modified"]);
    let title = format!(
        "{kind} · {date} · {}",
        if local { "Serveur" } else { "Externe" }
    );
    let mut result = None;
    ui.push_id((project,id,local),|ui|{
        ui.collapsing(title,|ui|{
            ui.label(id);
            if row["broken"]==true{
                ui.colored_label(t.danger(),"Sauvegarde incomplète ou illisible. Examinez les fichiers sur le serveur.");
                return;
            }
            ui.label(format!("{} sources · {} · {} montages exclus",row["count"],dashboard::bytes(&row["bytes"]),row["skipped"]));
            for source in arr(&row["sources"]){
                ui.small(s(source));
            }
            if arr(&row["sources"]).len()==32 {
                ui.small("Affichage limité aux 32 premiers montages. Consultez data.json pour la liste complète.");
            }
            if row["legacy"]==true{
                ui.colored_label(t.danger(),"Ancienne sauvegarde. Les empreintes d’origine ne couvrent que les données et le manifeste.");
            }
            let request=|action:&str|json!({"action":action,"id":id,"project":project,"source":row["source"],"revision":row["revision"],"confirm":id});
            if mobile::action(ui,"Vérifier les empreintes",None){
                result=Some(request("verify"));
            }
            if row["count"].as_u64().unwrap_or(0)>0 {
                ui.label("Fichier à contrôler dans la copie (facultatif)");
                let fields=ui.id().with("drill");
                let (mut probe,mut sqlite)=ui.data(|d|d.get_temp::<(String,bool)>(fields)).unwrap_or_default();
                ui.add(TextEdit::singleline(&mut probe).hint_text("data-001/photos.db").desired_width(f32::INFINITY).char_limit(1024));
                if probe.trim().is_empty(){sqlite=false}
                ui.add_enabled(!probe.trim().is_empty(),Checkbox::new(&mut sqlite,"Vérifier l’intégrité SQLite"));
                if mobile::action(ui,"Restaurer dans un dossier isolé",Some(BLUE)){
                    let mut p=request("restore");
                    p["probe"]=json!(probe.trim());
                    p["sqlite"]=json!(sqlite);
                    result=Some(p);
                }
                ui.data_mut(|d|d.insert_temp(fields,(probe,sqlite)));
            }
            if local && external {
                if exported {
                    ui.small("Copie externe répertoriée. Les deux exemplaires seront revérifiés avant le retrait local.");
                    if mobile::action(ui,"Retirer la copie locale",None){
                        result=Some(request("retire"));
                    }
                } else if mobile::action(ui,"Exporter vers le disque externe",None){
                    result=Some(request("export"));
                }
            }
        });
    });
    result
}

impl Pilot {
    pub(super) fn recovery_ui(&mut self, ui: &mut Ui, t: Theme) {
        if self.demo() || self.state.remote.as_ref().is_some_and(|r| r.is_observer()) {
            return;
        }
        let data = &self.state.recovery;
        let mut action = None;
        ui.collapsing("Sauvegardes et restauration",|ui|{
            ui.label("Contrôlez une copie sans modifier le projet en service. Les bases externes, les fichiers hors montage et les données temporaires sont exclus.");
            if let Some(error)=self.state.errors.get("recovery"){
                ui.colored_label(t.danger(),error);
            }
            if self.state.pending.contains_key("recovery"){
                ui.spinner();
                ui.label("Opération en cours. Gardez cette session ouverte.");
                return;
            }
            if !s(&data["message"]).is_empty(){
                ui.label(RichText::new(s(&data["message"])).strong());
            }
            ui.add_enabled_ui(!self.busy(),|ui|{
                if mobile::action(ui,if data.is_null(){"Afficher les sauvegardes"}else{"Actualiser les sauvegardes"},None){
                    action=Some(json!({"action":"list"}));
                }
                if data.is_null() || data["refresh"]==true{return}
                let rows=arr(&data["archives"]);
                if rows.is_empty(){ui.label("Aucune sauvegarde de données répertoriée.");}
                ui.small("Conservation sans limite de temps. Retrait manuel possible après vérification d’une copie externe.");
                if data["external"]!=true{
                    ui.small("Pour exporter, montez un disque chiffré distinct sur /opt/dockpilot/external avec les droits privés 0700 du compte d’administration.");
                }
                for row in rows{
                    if let Some(p)=archive_ui(ui,t,row,data["external"]==true,matching_external(row,rows)){
                        action=Some(p);
                    }
                }
            });
        });
        let Some(p) = action else { return };
        let (title, details, verb, remove) = match s(&p["action"]) {
            "restore" => (
                "Tester la restauration ?",
                "Une copie privée sera extraite dans /opt/dockpilot/recovery. Les permissions et propriétaires de production ne seront pas rétablis. Vérifiez le contenu puis supprimez la copie de test sur le serveur.",
                "Restaurer à part",
                false,
            ),
            "export" => (
                "Exporter la sauvegarde ?",
                "Les données et les éventuels secrets de configuration seront copiés dans /opt/dockpilot/external. DockPilot ne chiffre pas la copie. Confirmez que le volume est chiffré et protégé.",
                "Exporter",
                false,
            ),
            "retire" => (
                "Retirer la copie locale ?",
                "Cette suppression est définitive. Seule la copie externe sera conservée. Avant de confirmer, vérifiez que le support externe est indépendant et récupérable.",
                "Retirer",
                true,
            ),
            _ => {
                self.call("recovery", p);
                return;
            }
        };
        let name = s(&p["id"]).to_owned();
        self.ask(
            title,
            &format!("{} · {name}\n{details}", self.host()),
            verb,
            "recovery",
            p,
            remove,
        );
        if remove && let Some(q) = &mut self.state.confirm {
            q.check = name;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_matching_external_archive_offers_retirement() {
        let local = json!({"source":"local","id":"update-ABC123","project":"api","revision":"123"});
        let mut copy = local.clone();
        assert!(!matching_external(&local, &[copy.clone()]));
        copy["source"] = json!("external");
        assert!(matching_external(&local, &[copy.clone()]));
        copy["revision"] = json!("456");
        assert!(!matching_external(&local, &[copy]));
    }
}
