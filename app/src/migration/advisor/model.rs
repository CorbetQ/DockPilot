//! Supervised nearest-example classifier. Fit the vocabulary on the bundled
//! English and French examples once. User input never updates the model.
use super::Topic::{self, *};
use std::collections::BTreeMap;
use std::sync::LazyLock;

#[rustfmt::skip]
const TRAINING: &[(Topic, &[&str])] = &[
    (Path, &[
        "version intermédiaire obligatoire", "palier de mise à jour", "passer d’abord par la version", "installer la version précédente", "paliers", "ne sautez aucune version majeure",
        "intermediate release required", "upgrade to this version first", "upgrade path", "minimum supported version", "breaking changes",
        "only upgrade one major version at a time", "update to a newer version", "upgrading to the next version", "une seule version majeure à la fois",
    ]),
    (Backup, &[
        "sauvegarde", "sauvegarder", "sauvegarder les données", "sauvegarde complète de la base de données", "sauvegardez vos fichiers", "tester la restauration", "copie de secours",
        "backup", "back up your data", "take a database backup", "make backups", "snapshot", "pg_dump", "test restore",
    ]),
    (Database, &[
        "migration du schéma", "base de données", "extension PostgreSQL", "mettre à jour VectorChord", "réindexer la base", "migrer vers PostgreSQL",
        "upgrade postgres", "database extension version", "database migration", "schema changes", "SQL migrations", "mysql", "rebuild indexes", "database engine",
        "upgrading to a newer postgres version", "postgresql image update", "VectorChord version", "mettre à jour l’image postgres",
    ]),
    (Storage, &[
        "monter le répertoire cache", "volume persistant", "chemin de stockage", "espace disque libre", "permissions des dossiers",
        "mount cache directory", "bind mount", "persistent volumes", "storage path", "free disk space", "folder permissions",
        "mounting cache inside the immich server container", "configure cache location", "persister les fichiers du conteneur",
    ]),
    (Config, &[
        "variables d’environnement", "fichier de configuration", "modifiez le fichier env", "nouveau paramètre", "changer les réglages",
        "update the env file", "environment variables", "edit the compose yaml file", "rename configuration keys", "config settings",
        "update IMMICH_VERSION in the env file", "deprecated configuration options", "removed environment settings", "options de configuration obsolètes",
    ]),
    (Clients, &[
        "versions compatibles", "applications mobiles", "mettre à jour les clients", "compatibilité des dépendances", "changements API",
        "supported clients", "mobile apps", "API compatibility", "upgrade dependencies", "incompatible plugins",
    ]),
    (Downtime, &[
        "fenêtre de maintenance", "interruption de service", "arrêt du serveur", "redémarrer les conteneurs",
        "maintenance window", "downtime", "stop all containers", "restart the service", "service interruption",
    ]),
    (Test, &[
        "vérifier les journaux", "test de connexion", "contrôle de santé", "consultez les logs", "après la mise à jour",
        "check logs", "test the login", "health check", "verify results", "after the upgrade", "smoke test",
    ]),
];

type Vector = BTreeMap<String, f32>;

fn fold(line: &str) -> String {
    line.chars()
        .map(|c| match c {
            'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'e',
            'à' | 'â' | 'À' | 'Â' => 'a',
            'ô' | 'Ô' => 'o',
            'î' | 'ï' | 'Î' | 'Ï' => 'i',
            'ù' | 'û' | 'Ù' | 'Û' => 'u',
            'ç' | 'Ç' => 'c',
            c if c.is_ascii_alphanumeric() => c.to_ascii_lowercase(),
            _ => ' ',
        })
        .collect()
}

#[rustfmt::skip]
const STOP: &[&str] = &[
    "the", "and", "your", "for", "from", "this", "with", "you", "are", "before", "first",
    "les", "des", "une", "vos", "votre", "est", "sur", "pour", "avant", "dans", "vous",
    "avec", "tous", "toutes", "abord", "serveur", "server", "service",
];

fn features(words: &str) -> Vector {
    let mut v = Vector::new();
    for word in words.replace("back up", "backup").split_ascii_whitespace() {
        if word.len() <= 2 || STOP.contains(&word) {
            continue;
        }
        // Binary features bound the effect of repetition. Shared stems
        // connect French inflections such as "sauvegardez" and "sauvegarder".
        v.insert(word.to_owned(), 1.);
        if let Some(stem) = word.get(..5) {
            v.insert(format!("#{stem}"), 0.8);
        }
    }
    v
}

fn normalize(v: &mut Vector, idf: &Vector) {
    for (term, weight) in v.iter_mut() {
        *weight *= idf.get(term).copied().unwrap_or(1.8);
    }
    let norm = v.values().map(|x| x * x).sum::<f32>().sqrt();
    if norm != 0. {
        for weight in v.values_mut() {
            *weight /= norm;
        }
    }
}

struct Model {
    idf: Vector,
    samples: Vec<(Topic, Vec<Vector>)>,
}

static MODEL: LazyLock<Model> = LazyLock::new(|| {
    let mut idf = Vector::new();
    let mut samples = Vec::new();
    let mut count = 0_f32;
    for &(topic, examples) in TRAINING {
        let mut group = Vec::new();
        for line in examples {
            let v = features(&fold(line));
            for term in v.keys() {
                *idf.entry(term.clone()).or_default() += 1.;
            }
            group.push(v);
            count += 1.;
        }
        samples.push((topic, group));
    }
    for n in idf.values_mut() {
        *n = 1. + ((count + 1.) / (*n + 1.)).ln();
    }
    for (_, group) in &mut samples {
        for sample in group {
            normalize(sample, &idf);
        }
    }
    Model { idf, samples }
});

#[rustfmt::skip]
const CAUTION: &[&str] = &[
    "rm", "sudo", "bash", "curl", "wget", "sh", "drop", "truncate", "purge", "prune",
    "delete", "remove", "erase", "disable", "ignore", "never", "no", "not", "pas", "jamais",
    "sans", "without", "command", "commande", "script",
];

fn manual(word: &str) -> bool {
    CAUTION.contains(&word)
        || word.starts_with("supprim")
        || word.starts_with("effac")
        || word.starts_with("desactiv")
}

// The final check happens after deployment. Keep unclear timing, conditions
// and checks not tied to an outcome in the preflight review instead.
fn post_check(words: &str) -> bool {
    let mut outcome = false;
    for w in words.split_ascii_whitespace() {
        match w {
            "avant" | "abord" | "si" | "prealable" | "pre" | "before" | "first" | "if"
            | "prior" | "until" | "must" | "required" => return false,
            "apres" | "journaux" | "journal" | "sante" | "connexion" | "resultats" | "after"
            | "health" | "logs" | "results" | "login" | "smoke" => outcome = true,
            _ => {}
        }
    }
    outcome
}

pub(super) fn classify(line: &str) -> Topic {
    // Surface obvious commands, destructive verbs and negations separately.
    // Even an undetected command can only produce a static review prompt.
    let words = fold(line);
    if line.contains(['|', '&', ';', '$', '='])
        || words.contains("docker compose ")
        || words.split_ascii_whitespace().any(manual)
    {
        return Manual;
    }

    let mut input = features(&words);
    normalize(&mut input, &MODEL.idf);
    let mut best = 0_f32;
    let mut second = 0_f32;
    let mut topic = Review;
    for (category, examples) in &MODEL.samples {
        let score = examples
            .iter()
            .map(|example| {
                example
                    .iter()
                    .filter_map(|(k, x)| input.get(k).map(|y| x * y))
                    .sum::<f32>()
            })
            .fold(0., f32::max);
        if score > best {
            second = best;
            best = score;
            topic = *category;
        } else {
            second = second.max(score);
        }
    }
    // A weak match or conflicting instructions always need manual review.
    if best < 0.54 || best - second < 0.08 || (topic == Test && !post_check(&words)) {
        Review
    } else {
        topic
    }
}
