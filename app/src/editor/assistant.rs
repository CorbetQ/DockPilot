//! Explain Compose **names** locally. The API intentionally has no value,
//! source document, network or filesystem argument.
mod catalogue;
mod model;

pub(super) struct Hint {
    pub(super) title: String,
    pub(super) help: String,
    pub(super) category: &'static str,
    /// An extra warning, never permission to display the value in clear text.
    pub(super) sensitive: bool,
    /// True only when the statistical model supplied the description.
    pub(super) inferred: bool,
}

type Description = (&'static str, &'static str, &'static str);

/// Retain acronym boundaries in names such as HTTPPort and appDBPassword.
/// Non-ASCII names can still be listed, but the model only knows ASCII terms.
fn words(name: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut word = String::new();
    let mut previous = ' ';
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        let boundary = !c.is_ascii_alphanumeric()
            || c.is_ascii_uppercase()
                && (previous.is_ascii_lowercase()
                    || previous.is_ascii_uppercase()
                        && chars.peek().is_some_and(char::is_ascii_lowercase));
        if boundary && !word.is_empty() {
            result.push(std::mem::take(&mut word));
        }
        if c.is_ascii_alphanumeric() {
            word.push(c.to_ascii_lowercase());
        }
        previous = c;
    }
    if !word.is_empty() {
        result.push(word);
    }
    result
}

fn sensitive_name(key: &str) -> bool {
    let tokens = words(key);
    let compact = tokens.concat();
    [
        "password",
        "passwd",
        "passphrase",
        "passcode",
        "secret",
        "token",
        "credential",
        "privatekey",
        "apikey",
        "signingkey",
        "accesskey",
        "encryptionkey",
        "authorization",
        "basicauth",
        "digestauth",
        "connectionstring",
        "cookie",
        "webhook",
        "bearer",
    ]
    .iter()
    .any(|pattern| compact.contains(pattern))
        || tokens.iter().any(|word| {
            matches!(
                word.as_str(),
                "pass"
                    | "pwd"
                    | "key"
                    | "auth"
                    | "jwt"
                    | "dsn"
                    | "uri"
                    | "url"
                    | "pem"
                    | "pin"
                    | "proxy"
            )
        })
        || compact.ends_with("url")
        || compact.ends_with("uri")
}

/// Pass service-relative keys, or prefix project-wide paths with `$project`.
pub(super) fn describe(path: &[&str]) -> Hint {
    // Drop array positions, e.g. ports.0.target. Reject malformed inputs such
    // as NAME=value before they could reach the classifier or be echoed.
    let malformed = path.len() > 16
        || path
            .iter()
            .any(|key| key.is_empty() || key.len() > 192 || key.contains(['=', '\r', '\n', '\0']));
    let path: Vec<_> = if malformed {
        Vec::new()
    } else {
        path.iter()
            .copied()
            .filter(|key| !key.bytes().all(|b| b.is_ascii_digit()))
            .collect()
    };
    let path = path.as_slice();
    let sensitive = malformed
        || matches!(
            path,
            ["command" | "entrypoint" | "secrets", ..]
                | ["healthcheck", "test", ..]
                | ["build", "secrets" | "dockerfile_inline", ..]
        )
        || path.iter().any(|key| sensitive_name(key));

    let mut inferred = false;
    let (category, title, help) = catalogue::lookup(path)
        .or_else(|| {
            // An arbitrary network or dependency name is not an app setting.
            let name = match path {
                ["environment" | "labels", name] | ["build", "args", name] => *name,
                [name] if name.starts_with("x-") => *name,
                _ => return None,
            };
            if !name.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c)) {
                return None;
            }
            let description = model::predict(name)?;
            inferred = true;
            Some(description)
        })
        .unwrap_or(match path {
            ["environment", ..] => (
                "Application",
                "Variable personnalisée",
                "Rôle incertain. Consultez la documentation de l’image avant de changer cette variable.",
            ),
            ["labels", ..] => (
                "Service",
                "Étiquette personnalisée",
                "Rôle incertain. Vérifiez quel outil utilise cette étiquette Docker.",
            ),
            ["build", "args", ..] => (
                "Construction",
                "Argument personnalisé",
                "Rôle incertain. Consultez les instructions ARG du Dockerfile.",
            ),
            ["$project", ..] => (
                "Projet",
                "Option du projet",
                "Rôle incertain. Vérifiez cette option dans la documentation de Compose.",
            ),
            _ => (
                "Autres",
                "Option personnalisée",
                "Rôle incertain. Vérifiez le nom technique dans la documentation du service.",
            ),
        });

    Hint {
        title: title.into(),
        help: help.into(),
        category,
        sensitive,
        inferred,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_names_take_precedence_and_depend_on_context() {
        for (path, title) in [
            (&["ports", "0", "target"][..], "Port du conteneur"),
            (&["volumes", "target"], "Emplacement dans le conteneur"),
            (&["build", "target"], "Étape finale"),
            (
                &["depends_on", "backend", "condition"],
                "Condition de démarrage",
            ),
            (&["healthcheck", "interval"], "Fréquence des contrôles"),
            (&["environment", "TZ"], "Fuseau horaire"),
            (
                &["environment", "POSTGRES_PASSWORD"],
                "Mot de passe de la base",
            ),
            (
                &["environment", "POSTGRES_PASSWORD_FILE"],
                "Fichier du mot de passe",
            ),
            (
                &["$project", "volumes", "data", "external"],
                "Ressource externe",
            ),
        ] {
            let hint = describe(path);
            assert_eq!(hint.title, title);
            assert!(!hint.inferred && !hint.help.is_empty() && !hint.category.is_empty());
        }
    }

    #[test]
    fn names_outside_the_training_corpus_get_suggestions() {
        for (name, title) in [
            ("ACME_HTTP_PORT", "Port réseau"),
            ("acmeSSLHost", "Adresse du serveur"),
            ("BILLING_API_URL", "Adresse du service"),
            ("ECO_BIND_ADDRESS", "Adresse d’écoute"),
            ("LDAP_USER", "Nom d’utilisateur"),
            ("myAppDbPassword", "Mot de passe"),
            ("OFFICE_API_KEY", "Clé secrète"),
            ("MY_PRODUCT_TOKEN", "Jeton d’accès"),
            ("MYAPP_LOG_FILE", "Fichier de l’application"),
            ("INVOICE_EXPORT_DIR", "Chemin de stockage"),
            ("UPLOAD_FILE_SIZE", "Taille maximale"),
            ("X_CUSTOM_TIMEOUT", "Délai d’attente"),
            ("HEALTH_RETRIES", "Nombre de tentatives"),
            ("WEB_LOG_LEVEL", "Détail des journaux"),
            ("ANALYTICS_ENABLED", "Activation d’une option"),
            ("MARKET_LANG", "Langue et région"),
            ("LIBRARY_TZ", "Fuseau horaire"),
            ("LAB_INSTANCE_NAME", "Nom personnalisé"),
            ("REMOTE_WORKERS", "Tâches en parallèle"),
        ] {
            let hint = describe(&["environment", name]);
            assert!(hint.inferred, "{name}");
            assert_eq!(hint.title, title, "{name}");
        }
        assert!(describe(&["build", "args", "ACME_HTTP_PORT"]).inferred);
        assert!(describe(&["labels", "my.app.api.key"]).inferred);
    }

    #[test]
    fn weak_evidence_or_unrelated_paths_do_not_trigger_guesses() {
        for name in [
            "FOO_BAR",
            "NOTAPORT",
            "PORT_IS_OPEN",
            "未知",
            "DB_PORT_MISSING",
        ] {
            let hint = describe(&["environment", name]);
            assert!(!hint.inferred && hint.help.contains("incertain"), "{name}");
        }
        assert!(!describe(&["networks", "ACME_HTTP_PORT"]).inferred);
        assert!(!describe(&["depends_on", "ACME_HTTP_PORT"]).inferred);
        assert!(!describe(&["environment", "${APP_HTTP_PORT}"]).inferred);
    }

    #[test]
    fn potential_secrets_get_a_warning_even_when_the_model_abstains() {
        for path in [
            &["environment", "clientJwt"][..],
            &["environment", "DATABASE_URL"],
            &["environment", "PASSWORD_FILE"],
            &["labels", "traefik.http.middlewares.test.basicauth.users"],
            &["build", "args", "appApiKey"],
            &["$project", "secrets", "prod", "file"],
            &["command"],
            &["healthcheck", "test"],
        ] {
            assert!(describe(path).sensitive, "{path:?}");
        }
        assert!(!describe(&["environment", "TZ"]).sensitive);
        assert!(!describe(&["ports", "target"]).sensitive);
    }

    #[test]
    fn malformed_names_are_never_echoed_or_classified() {
        for key in ["PORT=do-not-show", "X\nAPI_PORT", &"ø".repeat(200)] {
            let hint = describe(&["environment", key]);
            assert!(!hint.inferred && hint.sensitive);
            assert!(!hint.help.contains("do-not-show") && !hint.title.contains("do-not-show"));
        }
        assert!(!describe(&[]).inferred);
        assert!(!describe(&["x-test"; 17]).inferred);
    }
}
