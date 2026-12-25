//! Local preparation only. Imported and pasted notes are untrusted and cannot become commands,
//! image tags, permissions, or even display text in a generated step.
mod model;

use std::collections::BTreeMap;

pub(super) const MAX_BYTES: usize = 32 * 1024;
pub(super) const MAX_LINES: usize = 512;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Evidence {
    // Guidance only. None of these can replace an on-host check.
    Reference,
    Local,
    Ambiguous,
    Recheck,
}

#[derive(Debug)]
pub(super) struct Step {
    pub(super) evidence: Evidence,
    pub(super) title: &'static str,
    pub(super) detail: &'static str,
    /// One-based references into the original notes, never their contents.
    pub(super) lines: Vec<usize>,
    pub(super) after: bool,
}

impl Step {
    pub(super) fn recheck() -> Self {
        Self {
            title: "J’ai vérifié le guide complet pour cette version",
            detail: "Comparez les consignes à la version installée et à la cible exacte. Confirmez les prérequis sur le serveur et l’ordre des opérations. En cas de doute, revenez en arrière ou ajoutez vos notes.",
            lines: Vec::new(),
            after: false,
            evidence: Evidence::Recheck,
        }
    }
}

// The order is for reviewing prerequisites, not for executing pasted instructions.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Topic {
    Review,
    Manual,
    Path,
    Backup,
    Database,
    Storage,
    Config,
    Clients,
    Downtime,
    Test,
}

impl Topic {
    // Official v3 → v4 procedure and patch clarifications:
    // https://immich.app/blog/v4-migration
    // https://github.com/immich-app/immich/releases/tag/v4.0.1
    fn guidance(self, immich_v4: bool, target: &str) -> (&'static str, &'static str) {
        use Topic::*;
        match self {
            Review => (
                "Relire les passages incertains",
                "Leur rôle reste incertain. Reprenez ces lignes dans l’ordre du guide officiel et vérifiez les prérequis avant de continuer.",
            ),
            Manual => (
                "Contrôler les opérations manuelles",
                "Ces passages demandent une vérification humaine. DockPilot n’exécute aucune commande des notes. Vérifiez la source, les risques et l’ordre des opérations.",
            ),
            Path if immich_v4 && matches!(target, "4.0.0" | "v4.0.0") => (
                "Vérifier le passage à Immich 4.0.0",
                "Partez de la v3 et vérifiez les extensions utilisées. La 4.0.1 corrige notamment la mise à jour des plugins. Le choix de la version reste le vôtre.",
            ),
            Path if immich_v4 => (
                "Vérifier le passage à Immich 4",
                "Si votre version précède la v3, terminez d’abord cette migration. Lisez les notes de la version exacte visée.",
            ),
            Path => (
                "Vérifier les versions intermédiaires",
                "Consultez les prérequis de l’éditeur. Si un palier est obligatoire, déployez-le d’abord, contrôlez son état puis préparez le suivant.",
            ),
            Backup if immich_v4 => (
                "Vérifier la couverture de la sauvegarde",
                "Repérez les médias et bases externes à sauvegarder séparément. Gardez aussi une copie hors serveur et un export PostgreSQL pour pouvoir restaurer la photothèque.",
            ),
            Backup => (
                "Vérifier la couverture de la sauvegarde",
                "Prévoyez une copie séparée des données externes. Vérifiez que vous savez restaurer les données et la configuration ensemble.",
            ),
            Database if immich_v4 => (
                "Vérifier VectorChord 0.4 ou plus récent",
                "Vérifiez l’extension active dans PostgreSQL. Si nécessaire, mettez-la à niveau séparément. PostgreSQL 19 est facultatif. Immich peut modifier le schéma au démarrage.",
            ),
            Database => (
                "Contrôler la base de données",
                "Vérifiez les versions du moteur et des extensions, les migrations de schéma requises et les limites d’un retour à l’ancienne image.",
            ),
            Storage if immich_v4 => (
                "Préparer les modèles et le cache",
                "Le service ML télécharge par défaut les modèles v2. Hors ligne, préparez-les au préalable. Un montage rapide sur /cache côté serveur est recommandé et reste facultatif.",
            ),
            Storage => (
                "Contrôler le stockage",
                "Vérifiez l’espace libre, les chemins de montage, les droits et la persistance des fichiers après recréation du conteneur.",
            ),
            Config if immich_v4 => (
                "Relire les réglages du serveur",
                "Contrôlez les variables IMMICH_CONFIG_ et les réglages de la base si vous utilisez un fichier JSON partiel. Les en-têtes Helmet peuvent bloquer des cartes ou des intégrations.",
            ),
            Config => (
                "Comparer la configuration",
                "Vérifiez les variables renommées, les fichiers de configuration et les réglages supprimés. Effectuez les adaptations nécessaires avant de refaire l’analyse.",
            ),
            Clients if immich_v4 => (
                "Mettre à jour les clients mobiles",
                "Un serveur Immich v4 ne prend plus en charge les applications mobiles v2. Passez les téléphones en v3 ou v4 et vérifiez vos intégrations API.",
            ),
            Clients => (
                "Vérifier les dépendances",
                "Contrôlez les versions compatibles des clients et services liés ainsi que les changements d’API avant de déployer.",
            ),
            Downtime => (
                "Prévoir une interruption",
                "Planifiez un créneau et vérifiez les tâches en cours. Si l’éditeur impose un arrêt complet ou un ordre particulier, préparez cette opération séparément.",
            ),
            Test if immich_v4 => (
                "Tester les photos et la recherche",
                "Contrôlez les journaux du serveur et de PostgreSQL. En cas de réindexation, attendez sa fin. Ouvrez plusieurs photos et testez la recherche intelligente depuis un mobile.",
            ),
            Test => (
                "Contrôler le service",
                "Vérifiez les journaux, la version, les données et les fonctions essentielles avant le palier suivant. Conservez les sauvegardes.",
            ),
        }
    }
}

pub(super) fn validate(notes: &str) -> Result<(), &'static str> {
    if notes.len() > MAX_BYTES || notes.lines().count() > MAX_LINES {
        return Err(
            "Notes trop longues. Limitez le texte à 32 Kio et 512 lignes, sans omettre les prérequis.",
        );
    }
    Ok(())
}

pub(super) fn analyse(
    immich_v4: bool,
    target: &str,
    procedure: &super::Procedure,
    notes: &str,
) -> Vec<Step> {
    use Topic::*;
    let mut tasks = BTreeMap::<Topic, Vec<usize>>::new();
    for topic in [Path, Backup, Test] {
        tasks.entry(topic).or_default();
    }
    if immich_v4 {
        for topic in [Database, Storage, Config, Clients] {
            tasks.entry(topic).or_default();
        }
    }
    let mut offset = 0;
    for source in &procedure.sources {
        let mut guide = model::Guide::default();
        for line in source.text.lines().map(str::trim) {
            offset += 1;
            if !line.is_empty() {
                tasks.entry(guide.read(line)).or_default().push(offset);
            }
        }
    }
    for (index, line) in notes.lines().map(str::trim).enumerate() {
        if !line.is_empty() {
            tasks
                .entry(model::classify(line))
                .or_default()
                .push(offset + index + 1);
        }
    }
    tasks
        .into_iter()
        .map(|(topic, lines)| {
            let (title, detail) = topic.guidance(immich_v4, target);
            let evidence = if matches!(topic, Review | Manual) {
                Evidence::Ambiguous
            } else if lines.is_empty() {
                Evidence::Local
            } else {
                Evidence::Reference
            };
            Step {
                evidence,
                title,
                detail,
                lines,
                after: topic == Test,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests;
