//! Small supervised nearest-centroid text classifier. Each line contains
//! labelled examples, not patterns. The immutable model is trained once,
//! solely from these examples, never from a user's document.
use super::{Description, words};
use std::collections::BTreeMap;
use std::sync::LazyLock;

#[rustfmt::skip]
const CLASSES: &[(&str, Description)] = &[
    ("HTTP_PORT serverPort PLEX_PORT SMTP_PORT DB_PORT LISTEN_PORT API_PORT webPort",
     ("Réseau", "Port réseau", "Numéro de port utilisé par le service ou par un serveur auquel il se connecte.")),
    ("dbHost MAIL_HOST serverHostname REDIS_HOST SMTP_HOST hostName MYSQL_HOST API_HOST",
     ("Réseau", "Adresse du serveur", "Adresse IP ou nom de la machine à contacter.")),
    ("PUBLIC_URL WEB_URL baseUrl API_URL applicationUrl SERVER_URI FRONTEND_URL endpointUrl CALLBACK_URI REDIRECT_URI",
     ("Réseau", "Adresse du service", "Adresse complète utilisée pour joindre l’application ou son API.")),
    ("BIND_ADDRESS HTTP_BIND listenAddress BIND_IP LISTEN_IP serverBind",
     ("Réseau", "Adresse d’écoute", "Adresse réseau sur laquelle le service accepte les connexions.")),
    ("ADMIN_USERNAME dbUser PG_USER userName HTTP_USER USER_LOGIN FTP_USER SMTP_USERNAME",
     ("Accès", "Nom d’utilisateur", "Compte utilisé pour se connecter au service.")),
    ("ADMIN_PASSWORD DB_PASS REDIS_PASSWORD USER_PASSWORD smtpPasswd LOGIN_PWD PASSWORD DB_PASS ADMIN_PASS SMTP_PASS",
     ("Accès", "Mot de passe", "Secret de connexion. Évitez de le conserver en clair dans le fichier.")),
    ("JWT_SECRET SECRET_KEY signingKey privateKey ENCRYPTION_KEY clientSecret API_KEY apiKey SSO_SECRET APP_SECRET API_SECRET",
     ("Accès", "Clé secrète", "Clé susceptible de protéger l’accès aux données. Conservez une copie sécurisée avant toute rotation.")),
    ("API_TOKEN AUTH_TOKEN accessToken BOT_TOKEN ADMIN_TOKEN personalAccessToken",
     ("Accès", "Jeton d’accès", "Code qui peut donner accès à un compte ou à une API. Ne le partagez pas.")),
    ("SECRET_FILE PASSWORD_FILE configFile SETTINGS_FILE LOG_FILE TEMPLATE_FILE TOKEN_FILE",
     ("Stockage", "Fichier de l’application", "Chemin possible d’un fichier dans le conteneur.")),
    ("UPLOAD_DIR DATA_PATH storagePath configDir BACKUP_DIRECTORY cacheDir MEDIA_DIRECTORY logPath",
     ("Stockage", "Chemin de stockage", "Emplacement d’un fichier ou dossier vu par l’application dans le conteneur.")),
    ("UPLOAD_LIMIT MAX_BODY_SIZE FILE_SIZE_LIMIT maxUploadSize MAX_FILE_SIZE",
     ("Ressources", "Taille maximale", "Limite de taille. Vérifiez l’unité prévue par l’application.")),
    ("REQUEST_TIMEOUT CONNECT_TIMEOUT HTTP_TIMEOUT readTimeout timeoutSeconds DB_TIMEOUT_MS",
     ("Disponibilité", "Délai d’attente", "Temps accordé à une opération. Vérifiez l’unité prévue par l’application.")),
    ("maxRetries RETRY_COUNT connectionRetries RETRIES apiRetries",
     ("Disponibilité", "Nombre de tentatives", "Limite le nombre de nouveaux essais après une erreur.")),
    ("LOG_LEVEL loggingLevel LOG_VERBOSITY loggerLevel LOGLEVEL",
     ("Journaux", "Détail des journaux", "Quantité de détails enregistrés. Le mode détaillé peut inclure des données sensibles.")),
    ("ENABLE_CACHE enableSignup FEATURE_ENABLED METRICS_ENABLED ENABLE_HTTPS CACHE_ENABLED IS_ENABLED",
     ("Application", "Activation d’une option", "Interrupteur possible. Vérifiez les valeurs admises dans la documentation de l’image.")),
    ("DEFAULT_LANGUAGE LOCALE LANG APP_LANGUAGE defaultLocale USER_LANG",
     ("Application", "Langue et région", "Langue ou format régional utilisé par l’application.")),
    ("TIMEZONE SERVER_TZ DEFAULT_TIMEZONE APP_TIME_ZONE TZ",
     ("Application", "Fuseau horaire", "Région utilisée pour les horaires de l’application.")),
    ("INSTANCE_NAME SERVICE_NAME displayName SERVER_NAME applicationName APP_NAME",
     ("Application", "Nom personnalisé", "Nom utilisé pour identifier une instance ou un élément de l’application.")),
    ("WORKER_COUNT MAX_WORKERS workerThreads NUM_THREADS THREAD_COUNT webWorkers",
     ("Ressources", "Tâches en parallèle", "Nombre de traitements que l’application peut exécuter en parallèle.")),
];

type Vector = BTreeMap<String, f32>;

fn features(tokens: &[String], vector: &mut Vector) {
    for (index, word) in tokens.iter().rev().enumerate() {
        // Prefixes are often vendor or service names.
        let weight = if index == 0 { 1.0 } else { 0.55 };
        *vector.entry(word.clone()).or_default() += weight;
        // words() only emits ASCII. Trigrams bring related spellings closer.
        for start in 0..word.len().saturating_sub(2) {
            let trigram = format!("#{}", &word[start..start + 3]);
            *vector.entry(trigram).or_default() += weight * 0.26;
        }
    }
}

struct Model {
    idf: Vector,
    centroids: Vec<Vector>,
}

fn normalize(vector: &mut Vector, idf: &Vector) {
    for (term, weight) in &mut *vector {
        // Unknown tokens carry weight in the query norm but add no evidence
        // to any class. This avoids confident guesses from one weak match.
        *weight *= idf.get(term).copied().unwrap_or(3.0);
    }
    let norm = vector.values().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for weight in vector.values_mut() {
            *weight /= norm;
        }
    }
}

static MODEL: LazyLock<Model> = LazyLock::new(|| {
    let mut idf = Vector::new();
    let mut centroids = Vec::new();
    for (corpus, _) in CLASSES {
        let mut vector = Vector::new();
        for example in corpus.split_whitespace() {
            features(&words(example), &mut vector);
        }
        for term in vector.keys() {
            *idf.entry(term.clone()).or_default() += 1.0;
        }
        centroids.push(vector);
    }
    for count in idf.values_mut() {
        *count = 1.0 + ((CLASSES.len() as f32 + 1.0) / (*count + 1.0)).ln();
    }
    for vector in &mut centroids {
        normalize(vector, &idf);
    }
    Model { idf, centroids }
});

pub(super) fn predict(key: &str) -> Option<Description> {
    let tokens = words(key);
    // A recognized prefix alone (PORT_IS_OPEN, PASSWORD_EXPIRED) can refer
    // to a completely different setting. Require a known final word.
    if !MODEL.idf.contains_key(tokens.last()?) {
        return None;
    }
    let mut input = Vector::new();
    features(&tokens, &mut input);
    normalize(&mut input, &MODEL.idf);
    let mut best = 0.0;
    let mut second: f32 = 0.0;
    let mut label = None;
    for (class, centroid) in CLASSES.iter().zip(&MODEL.centroids) {
        let similarity = input
            .iter()
            .filter_map(|(term, x)| centroid.get(term).map(|y| x * y))
            .sum::<f32>();
        if similarity > best {
            second = best;
            best = similarity;
            label = Some(class.1);
        } else {
            second = second.max(similarity);
        }
    }
    // Cosine similarity is not a probability. Abstain on weak or close matches.
    label.filter(|_| best >= 0.36 && best - second >= 0.12)
}
