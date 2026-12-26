//! Les téléchargements locaux restent sous le contrôle de l’utilisateur.
use crate::{Theme, btn, mobile};
use eframe::egui::{Button, Label, RichText, TextEdit, Ui};
use std::fs::{self, File};
use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 100;
const BLOCKED: &str = "Dossier de téléchargements inaccessible ou non sécurisé.";
const CHANGED: &str = "Fichier absent ou modifié. Actualisez la liste et vérifiez le nom.";

// Conserver le répertoire ouvert empêche une substitution du chemin pendant
// l’opération. Le nom final est toujours un composant unique, sans traversée.
struct Directory(File);
impl Directory {
    fn open(path: &Path) -> Result<Option<Self>, &'static str> {
        let before = match path.symlink_metadata() {
            Ok(m) if m.is_dir() => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            _ => return Err(BLOCKED),
        };
        let dir = File::open(path).map_err(|_| BLOCKED)?;
        let after = dir.metadata().map_err(|_| BLOCKED)?;
        if !after.is_dir() || (before.dev(), before.ino()) != (after.dev(), after.ino()) {
            return Err(BLOCKED);
        }
        Ok(Some(Self(dir)))
    }
    fn path(&self) -> PathBuf {
        format!("/proc/self/fd/{}", self.0.as_raw_fd()).into()
    }
    fn inspect(&self, name: &str) -> Option<CopyInfo> {
        if Path::new(name).file_name()?.to_str()? != name
            || name.chars().any(|c| {
                c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
        {
            return None;
        }
        let m = self.path().join(name).symlink_metadata().ok()?;
        (m.is_file() && m.nlink() == 1).then(|| CopyInfo {
            name: name.into(),
            bytes: m.len(),
            device: m.dev(),
            inode: m.ino(),
            changed: (m.ctime(), m.ctime_nsec()),
            modified: (m.mtime(), m.mtime_nsec()),
        })
    }
}

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct CopyInfo {
    name: String,
    bytes: u64,
    device: u64,
    inode: u64,
    changed: (i64, i64),
    modified: (i64, i64),
}

fn delete(path: &Path, item: &CopyInfo, answer: &str) -> Result<(), &'static str> {
    if item.name != answer {
        return Err("Le nom saisi est différent.");
    }
    let dir = Directory::open(path)?.ok_or(CHANGED)?;
    if dir.inspect(&item.name).as_ref() != Some(item) {
        return Err(CHANGED);
    }
    fs::remove_file(dir.path().join(&item.name))
        .map_err(|_| "Suppression impossible. Vérifiez les autorisations du téléphone.")
}

#[derive(Clone, Default)]
struct List {
    files: Vec<CopyInfo>,
    limited: bool,
    message: &'static str,
    selected: Option<usize>,
    answer: String,
}
impl List {
    fn scan(path: &Path) -> Result<Self, &'static str> {
        let mut list = List::default();
        let Some(dir) = Directory::open(path)? else {
            return Ok(list);
        };
        for (index, entry) in fs::read_dir(dir.path()).map_err(|_| BLOCKED)?.enumerate() {
            if index == MAX_ENTRIES {
                list.limited = true;
                break;
            }
            if let Some(item) = entry
                .ok()
                .and_then(|e| dir.inspect(e.file_name().to_str()?))
            {
                list.files.push(item);
            } else {
                list.limited = true;
            }
        }
        list.files.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(list)
    }

    fn refresh() -> Self {
        super::download_directory()
            .ok_or(BLOCKED)
            .and_then(|path| Self::scan(&path))
            .unwrap_or_else(|message| Self {
                message,
                ..Default::default()
            })
    }

    fn ui(&mut self, ui: &mut Ui, requested: &mut Option<serde_json::Value>) {
        ui.small("Ce dossier de DockPilot peut contenir des originaux non masqués et des exports de plusieurs serveurs. La suppression est définitive sur ce téléphone. Le serveur et les autres copies restent intacts.");
        if !self.message.is_empty() {
            ui.label(self.message);
        }
        if let Some(item) = self.selected.and_then(|i| self.files.get(i)) {
            ui.label("Saisissez le nom exact de la copie à supprimer");
            ui.add(Label::new(RichText::new(&item.name).monospace()).wrap());
            ui.add(
                TextEdit::singleline(&mut self.answer)
                    .char_limit(255)
                    .desired_width(f32::INFINITY),
            );
            if btn(ui, "Annuler") {
                self.selected = None;
                self.answer.clear();
                return;
            }
            if ui
                .add_enabled(
                    self.answer == item.name,
                    Button::new("Supprimer cette copie locale"),
                )
                .clicked()
            {
                *requested = Some(serde_json::json!({"item":item,"answer":self.answer}));
                self.answer.clear();
                self.selected = None;
            }
            return;
        }
        if btn(ui, "Actualiser la liste") {
            *self = Self::refresh();
        }
        if self.limited {
            ui.label("Liste partielle. Seuls les fichiers ordinaires des 100 premières entrées sont présentés. Les liens et noms ambigus sont exclus.");
        }
        if self.files.is_empty() && self.message.is_empty() {
            ui.label("Aucune copie locale disponible.");
        }
        for (index, item) in self.files.iter().enumerate() {
            ui.push_id(index, |ui| {
                ui.separator();
                ui.add(Label::new(RichText::new(&item.name).monospace()).wrap());
                ui.small(format!("{} octets", item.bytes));
                if btn(ui, "Supprimer…") {
                    self.selected = Some(index);
                    self.message = "";
                    self.answer.clear();
                }
            });
        }
    }
}

pub(crate) fn remove_copy(p: &serde_json::Value) -> Result<(), &'static str> {
    let item: CopyInfo = serde_json::from_value(p["item"].clone()).map_err(|_| CHANGED)?;
    delete(
        &super::download_directory().ok_or(BLOCKED)?,
        &item,
        p["answer"].as_str().ok_or(CHANGED)?,
    )
}
pub(crate) fn local_copies(ui: &mut Ui, t: Theme, pilot: &mut crate::Pilot) {
    if pilot.demo() {
        return;
    }
    let mut requested = None;
    mobile::card(ui, t, |ui| {
        let id = ui.make_persistent_id("android-local-downloads");
        let mut state = ui.data_mut(|d| d.remove_temp::<List>(id));
        let panel = ui.collapsing("Téléchargements locaux", |ui| {
            state
                .get_or_insert_with(List::refresh)
                .ui(ui, &mut requested);
        });
        if requested.is_none()
            && panel.body_returned.is_some()
            && let Some(list) = state
        {
            ui.data_mut(|d| d.insert_temp(id, list));
        }
    });
    if let Some(p) = requested {
        pilot.call("removeCopy", p);
    }
}
