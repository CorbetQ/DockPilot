//! An inventory of declared settings. No value is sent to the name classifier.
use super::Yaml;
use super::assistant::{self, Hint};
use super::source::{Part, Path, Source, at, text};
use std::collections::BTreeSet;

pub(super) struct Parameter {
    pub path: Path,
    pub name: String,
    pub hint: Hint,
    pub masked: bool,
    pub preview: Option<String>,
    pub advice: Option<&'static str>,
    pub line: Option<usize>,
    pub editable: bool,
    pub variables: Vec<String>,
    pair: Option<String>,
    search: String,
}

pub(super) fn fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'à' | 'â' => 'a',
            'ç' => 'c',
            'î' | 'ï' => 'i',
            'ô' => 'o',
            'ù' | 'û' => 'u',
            _ => c,
        })
        .collect()
}

// Only canonical variable names can leave a NAME=value pair. Never use a
// command, URL, assignment value or interpolation expression as a key.
pub(super) fn env_name(s: &str) -> bool {
    s.len() <= 128
        && s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}
fn references(s: &str) -> Vec<String> {
    let mut names = BTreeSet::new();
    let mut rest = s;
    while let Some((_, tail)) = rest.split_once('$') {
        if let Some(after) = tail.strip_prefix('$') {
            rest = after;
            continue;
        }
        let Some(var) = tail.strip_prefix('{') else {
            rest = tail;
            continue;
        };
        let end = var
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(var.len());
        let key = &var[..end];
        if env_name(key) && var[end..].starts_with(['}', ':', '+', '-', '?']) {
            names.insert(key.to_string());
            if names.len() == 8 {
                break;
            }
        }
        rest = &var[end..];
    }
    names.into_iter().collect()
}

fn label(path: &[Part]) -> String {
    let mut out = String::new();
    for part in path {
        match part {
            Part::Key(key) => {
                if !out.is_empty() {
                    out.push('.');
                }
                if key.len() <= 192 && !key.contains(['=', '\r', '\n']) {
                    out.push_str(key);
                } else {
                    out.push('…');
                }
            }
            Part::Index(n) => out.push_str(&format!("[{n}]")),
        }
    }
    out
}

fn advice(key: &str, value: &str) -> Option<&'static str> {
    match key {
        "privileged" if value == "true" => {
            Some("Ce service dispose de privilèges étendus sur le serveur.")
        }
        "network_mode" if value == "host" => {
            Some("Ce service partage le réseau de l’hôte. Vérifiez les ports publiés.")
        }
        "volumes" if value.contains("/docker.sock") => {
            Some("L’accès au socket Docker peut donner le contrôle du serveur.")
        }
        "image" if value.contains("@sha256:") => {
            Some("Image figée par empreinte. Les mises à jour de tag ne s’appliquent pas.")
        }
        "image"
            if !value.contains('$')
                && (value.ends_with(":latest") || !value.rsplit('/').next()?.contains(':')) =>
        {
            Some(
                "Le tag latest peut changer de version majeure. Préférez un tag de version pour limiter les surprises.",
            )
        }
        "ports" if value.starts_with("0.0.0.0:") || value.starts_with("[::]:") => {
            Some("Ce port écoute sur toutes les interfaces. Vérifiez le pare-feu.")
        }
        _ => None,
    }
}

impl Parameter {
    fn new(path: &[Part], relative: &[Part], value: &Yaml, source: &Source) -> Self {
        let key = relative.first().map_or("", Part::key);
        let mut keys: Vec<_> = relative
            .iter()
            .filter_map(|p| match p {
                Part::Key(k) => Some(k.as_str()),
                _ => None,
            })
            .collect();
        let raw = text(value).unwrap_or_default();
        let mut name = label(relative);
        let mut pair = None;
        let mut supported = true;
        if matches!(relative.last(), Some(Part::Index(_)))
            && matches!(
                keys.as_slice(),
                ["environment" | "labels"] | ["build", "args"]
            )
        {
            let k = raw.split_once('=').map_or(raw.as_str(), |(k, _)| k);
            if env_name(k)
                || key == "labels"
                    && k.len() <= 128
                    && !k.is_empty()
                    && k.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            {
                name = format!("{}.{k}", label(&relative[..relative.len() - 1]));
                keys.push(k);
                pair = Some(k.into());
            } else {
                supported = false;
            }
        }
        if path.first().is_none_or(|p| p.key() != "services") {
            keys.insert(0, "$project");
        }
        let hint = assistant::describe(&keys);
        // Explicit allow-list: a missed secret classification must never cause
        // a raw variable, command, label, build argument or URL to be revealed.
        let masked = hint.sensitive
            || raw.contains(['$', '\n', '\r'])
            || !matches!(
                key,
                "image"
                    | "restart"
                    | "cpus"
                    | "mem_limit"
                    | "ports"
                    | "expose"
                    | "read_only"
                    | "privileged"
                    | "network_mode"
                    | "platform"
                    | "container_name"
                    | "init"
                    | "hostname"
                    | "shm_size"
                    | "pull_policy"
            );
        let preview = (!masked).then(|| raw.chars().take(78).collect());
        let variables = if !hint.sensitive
            && matches!(key, "environment" | "image" | "volumes" | "ports" | "build")
        {
            references(&raw)
        } else {
            vec![]
        };
        let search = fold(&format!(
            "{} {} {} {} {}",
            name,
            hint.title,
            hint.category,
            hint.help,
            variables.join(" ")
        ));
        let editable =
            source.editable(path) && supported && !raw.contains(['\n', '\r']) && !value.is_null();
        Self {
            path: path.to_vec(),
            name,
            hint,
            masked,
            preview,
            advice: advice(key, &raw),
            line: source.locations.get(path).copied(),
            editable,
            variables,
            pair,
            search,
        }
    }

    pub fn matches(&self, query: &str) -> bool {
        query
            .split_whitespace()
            .all(|word| self.search.contains(word))
    }

    pub fn initial(&self, doc: &Yaml) -> Option<String> {
        let s = text(at(doc, &self.path)?)?;
        Some(if self.pair.is_some() {
            s.split_once('=').map_or("", |(_, v)| v).to_owned()
        } else {
            s
        })
    }

    pub fn replacement(&self, doc: &Yaml, input: &str) -> Result<Yaml, &'static str> {
        if !self.editable || input.contains(['\r', '\n', '\0']) {
            return Err("Modifiez cette valeur dans le YAML.");
        }
        if let Some(k) = &self.pair {
            // Bare NAME inherits from the process environment. NAME= is a
            // different instruction: keep the original spelling on a no-op.
            if input.is_empty() && at(doc, &self.path).and_then(Yaml::as_str) == Some(k.as_str()) {
                return Ok(Yaml::String(k.clone()));
            }
            return Ok(Yaml::String(format!("{k}={input}")));
        }
        match at(doc, &self.path) {
            Some(Yaml::String(_)) => Ok(Yaml::String(input.to_owned())),
            Some(Yaml::Bool(_)) => input
                .parse()
                .map(Yaml::Bool)
                .map_err(|_| "Choisissez oui ou non."),
            Some(Yaml::Number(_)) => serde_yaml::from_str::<Yaml>(input)
                .ok()
                .filter(|y| y.as_f64().is_some_and(f64::is_finite))
                .ok_or("Saisissez un nombre valide, avec un point pour les décimales."),
            _ => Err("Modifiez ce type de valeur dans le YAML."),
        }
    }
}

pub(super) struct Catalog {
    pub source: Source,
    pub params: Vec<Parameter>,
    pub truncated: bool,
    pub categories: BTreeSet<&'static str>,
}

impl Catalog {
    pub fn new(input: &str, doc: &Yaml, service: Option<&str>) -> Self {
        let mut result = Self {
            source: Source::read(input).unwrap_or_default(),
            params: vec![],
            truncated: false,
            categories: BTreeSet::new(),
        };
        let mut path = service
            .map(|id| vec!["services".into(), id.into()])
            .unwrap_or_default();
        if let Some(root) = at(doc, &path) {
            let start = path.len();
            result.visit(&mut path, start, root);
        }
        result
    }

    fn visit(&mut self, path: &mut Path, start: usize, item: &Yaml) {
        if self.params.len() >= 1024 || path.len() > 32 {
            self.truncated = true;
            return;
        }
        match item {
            Yaml::Mapping(map) if !map.is_empty() => {
                for (key, value) in map {
                    if self.truncated {
                        break;
                    }
                    let Some(k) = key.as_str() else { continue };
                    if path.is_empty() && k == "services" {
                        continue;
                    }
                    path.push(k.into());
                    self.visit(path, start, value);
                    path.pop();
                }
            }
            Yaml::Sequence(seq) if !seq.is_empty() => {
                for (index, value) in seq.iter().enumerate() {
                    if self.truncated {
                        break;
                    }
                    path.push(Part::Index(index));
                    self.visit(path, start, value);
                    path.pop();
                }
            }
            Yaml::Tagged(tag) => self.visit(path, start, &tag.value),
            _ if path.len() > start => {
                let param = Parameter::new(path, &path[start..], item, &self.source);
                self.categories.insert(param.hint.category);
                self.params.push(param);
            }
            _ => {}
        }
    }
}

pub(super) const PRESETS: &[(&str, &str, &str)] = &[
    ("environment", "Variable d’environnement", "Valeur"),
    ("ports", "Port publié", "8080:80"),
    ("volumes", "Stockage", "./data:/data"),
    ("image", "Image Docker", "nginx:alpine"),
    ("restart", "Redémarrage", "unless-stopped"),
    ("mem_limit", "Mémoire maximale", "512m"),
    ("cpus", "Nombre de cœurs", "1.5"),
    ("platform", "Plateforme", "linux/arm64"),
    ("env_file", "Fichier de variables", "./.env"),
];

pub(super) fn add(
    source: &Source,
    input: &str,
    doc: &Yaml,
    service: &str,
    key: &str,
    name: &str,
    value: &str,
) -> Result<String, &'static str> {
    let mut path: Path = vec!["services".into(), service.into()];
    let service = at(doc, &path).ok_or("Choisissez un service.")?;
    if key != "environment" && value.trim().is_empty() || value.contains(['\r', '\n', '\0']) {
        return Err("Saisissez une valeur sur une seule ligne.");
    }
    let item = Yaml::String(value.to_owned());
    let refused = "Ce format requiert l’éditeur YAML. La source est inchangée.";
    let result = if key == "environment" {
        if !env_name(name) {
            return Err("Utilisez des lettres, des chiffres et le signe _ pour la variable.");
        }
        match service.get(key) {
            Some(Yaml::Sequence(seq)) => {
                if seq
                    .iter()
                    .filter_map(Yaml::as_str)
                    .any(|s| s.split('=').next() == Some(name))
                {
                    return Err("Cette variable existe déjà.");
                }
                path.push(key.into());
                source.insert(
                    input,
                    doc,
                    &path,
                    None,
                    Yaml::String(format!("{name}={value}")),
                )
            }
            Some(Yaml::Mapping(map)) => {
                if map.contains_key(name) {
                    return Err("Cette variable existe déjà.");
                }
                path.push(key.into());
                source.insert(input, doc, &path, Some(name), item)
            }
            None => {
                let mut env = serde_yaml::Mapping::new();
                env.insert(name.into(), item);
                source.insert(input, doc, &path, Some(key), Yaml::Mapping(env))
            }
            _ => None,
        }
    } else if matches!(key, "ports" | "volumes" | "env_file") {
        if service.get(key).is_some() {
            if service[key]
                .as_sequence()
                .is_some_and(|s| s.contains(&item))
            {
                return Err("Cette entrée existe déjà.");
            }
            path.push(key.into());
            source.insert(input, doc, &path, None, item)
        } else {
            source.insert(input, doc, &path, Some(key), Yaml::Sequence(vec![item]))
        }
    } else if service.get(key).is_some() {
        return Err("Ce paramètre existe déjà. Sélectionnez-le dans la liste.");
    } else {
        source.insert(input, doc, &path, Some(key), item)
    };
    result.ok_or(refused)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn load(s: &str) -> (Yaml, Catalog) {
        let doc = serde_yaml::from_str(s).unwrap();
        let catalog = Catalog::new(s, &doc, Some("web"));
        (doc, catalog)
    }
    fn param<'a>(catalog: &'a Catalog, name: &str) -> &'a Parameter {
        catalog.params.iter().find(|p| p.name == name).unwrap()
    }
    #[test]
    fn both_variable_notations_and_long_syntax_have_searchable_private_names() {
        let input = r#"services:
  web:
    image: nginx:${TAG:-latest}
    ports:
      - target: 80
        published: '8090'
    volumes:
      - {type: bind, source: /var/run/docker.sock, target: /var/run/docker.sock}
    environment:
      - TZ=Europe/Oslo
      - POSTGRES_PASSWORD=opaque$unlisted${HIDDEN}
      - ACME_HTTP_PORT=1888
      - FROM_HOST
    labels: ["proxy.url=https://private.invalid/?key=do-not-log"]
    command: echo sensitive_text
  db:
    environment: {TZ: 'Europe/Paris'}
volumes:
  data:
    external: true
"#;
        let (doc, catalog) = load(input);
        let port = param(&catalog, "ports[0].target");
        assert_eq!(port.hint.title, "Port du conteneur");
        assert!(port.editable);
        assert!(port.replacement(&doc, "non").is_err());
        let next = catalog
            .source
            .replace(
                input,
                &doc,
                &port.path,
                port.replacement(&doc, "81").unwrap(),
            )
            .unwrap();
        assert_eq!(next, input.replace("target: 80", "target: 81"));
        assert!(param(&catalog, "image").variables == ["TAG"]);
        assert!(param(&catalog, "volumes[0].source").advice.is_some());
        assert!(param(&catalog, "environment.TZ").matches("fuseau horaire"));
        assert!(param(&catalog, "environment.ACME_HTTP_PORT").hint.inferred);
        assert!(param(&catalog, "environment.POSTGRES_PASSWORD").matches("mot de passe"));
        for p in &catalog.params {
            for secret in [
                "opaque",
                "unlisted",
                "hidden",
                "private.invalid",
                "sensitive_text",
                "europe/oslo",
                "1888",
            ] {
                assert!(
                    !p.matches(secret)
                        && p.preview
                            .as_ref()
                            .is_none_or(|s| !s.to_lowercase().contains(secret))
                );
            }
        }
        let bare = param(&catalog, "environment.FROM_HOST");
        assert_eq!(bare.replacement(&doc, "").unwrap(), "FROM_HOST");
        assert_eq!(bare.replacement(&doc, "a=b").unwrap(), "FROM_HOST=a=b");
        let project = Catalog::new(input, &doc, None);
        assert_eq!(project.params.len(), 1);
        assert_eq!(project.params[0].hint.title, "Ressource externe");
        let db = Catalog::new(input, &doc, Some("db"));
        assert_eq!(db.params[0].hint.title, "Fuseau horaire");
        assert!(db.params[0].masked);
    }

    #[test]
    fn add_keeps_notation_and_does_not_replace_an_inherited_map() {
        for line in [
            "environment: [TZ=UTC]",
            "environment: {TZ: UTC}",
            "environment:\n      TZ: UTC",
            "environment:\n      - TZ=UTC",
        ] {
            let input = format!("services:\n  web:\n    image: web # keep\n    {line}\n");
            let (doc, catalog) = load(&input);
            assert!(
                add(
                    &catalog.source,
                    &input,
                    &doc,
                    "web",
                    "environment",
                    "TZ",
                    "a"
                )
                .is_err()
            );
            let next = add(
                &catalog.source,
                &input,
                &doc,
                "web",
                "environment",
                "WEB_PORT",
                "0080",
            )
            .unwrap();
            let (updated, idx) = load(&next);
            assert_eq!(
                doc["services"]["web"]["environment"].is_sequence(),
                updated["services"]["web"]["environment"].is_sequence()
            );
            assert!(next.contains("# keep"));
            assert_eq!(
                param(&idx, "environment.WEB_PORT")
                    .initial(&updated)
                    .unwrap(),
                "0080"
            );
        }
        let input = "x-base: &default\n  environment: {TZ: UTC}\nservices:\n  web:\n    <<: *default\n    image: nginx\n";
        let (doc, catalog) = load(input);
        assert!(
            add(
                &catalog.source,
                input,
                &doc,
                "web",
                "environment",
                "WEB_PORT",
                "80"
            )
            .is_err()
        );
        assert!(param(&catalog, "image").editable);
        assert!(!param(&catalog, "<<.environment.TZ").editable);
    }

    #[test]
    fn malformed_or_escaped_references_do_not_leak_text() {
        assert_eq!(
            references("abc$unlisted $\u{24}{ESCAPED} ${APP_NAME:-fallback} ${PORT}"),
            ["APP_NAME", "PORT"]
        );
        assert!(references("pass$secret ${partial").is_empty());
    }
}
