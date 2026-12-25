//! Compute a migration without mutating files or returning their values to the client.
//! The caller also checks the effective Compose model before and after the edit.
use crate::docker::{object_name, updates::reference};
use anyhow::{Context, Result, ensure};
use regex::Regex;
use semver::Version;
use serde_json::Value;
use serde_yaml::Value as Yaml;
use std::collections::BTreeMap;

mod scalar;
#[cfg(test)]
mod tests;

const SERVER: &str = "ghcr.io/immich-app/immich-server";
const ML: &str = "ghcr.io/immich-app/immich-machine-learning";
const ACCELERATION: [&str; 5] = ["-cuda", "-armnn", "-openvino", "-rocm", "-rknn"];
const ENV_ERROR: &str = "Définissez une seule valeur simple de IMMICH_VERSION dans le .env du projet. Les expressions, doublons et lignes multiples nécessitent une édition manuelle.";
const IMAGE_ERROR: &str = "Une image explicite est requise dans un seul fichier Compose. Vérifiez les surcharges, les variables et les ancres.";
const TAG_ERROR: &str = "Indiquez un tag de version précis, sans dépôt ni empreinte.";
const IMMICH_TAG_ERROR: &str = "Sélectionnez une version stable d’Immich v4, par exemple v4.0.0.";

pub(super) struct Plan {
    pub contents: Vec<String>,
    /// None means leave the existing .env untouched.
    pub dotenv: Option<String>,
    pub images: BTreeMap<String, String>,
    pub immich: bool,
}

fn split(image: &str) -> (&str, &str) {
    let image = image.split_once('@').map_or(image, |(s, _)| s);
    match image.rsplit_once(':') {
        Some((repo, tag)) if !tag.contains('/') => (repo, tag),
        _ => (image, "latest"),
    }
}

fn acceleration(tag: &str) -> &'static str {
    ACCELERATION
        .into_iter()
        .find(|s| tag.ends_with(s))
        .unwrap_or("")
}

fn stable(tag: &str) -> Option<Version> {
    let v = Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()?;
    (v.pre.is_empty() && v.build.is_empty()).then_some(v)
}

pub(super) fn version(tag: &str) -> Option<Version> {
    stable(tag.strip_suffix(acceleration(tag))?)
}

fn immich_tag(target: &str) -> Result<String> {
    let v = stable(target)
        .filter(|v| v.major == 4)
        .context(IMMICH_TAG_ERROR)?;
    Ok(format!("v{v}"))
}

fn validate_repo(repo: &str) -> Result<()> {
    let name = repo.rsplit('/').next().unwrap_or_default();
    ensure!(
        !matches!(name, "immich-server" | "immich-machine-learning"),
        "Les images Immich personnalisées nécessitent une migration manuelle."
    );
    ensure!(
        ![
            "postgres",
            "timescaledb",
            "postgis",
            "pgvector",
            "pgvecto",
            "mysql",
            "mariadb",
            "mongo",
            "redis",
            "valkey",
            "percona",
            "cockroach",
            "cassandra",
            "elasticsearch",
            "opensearch",
            "influxdb",
            "clickhouse",
            "mssql"
        ]
        .iter()
        .any(|db| name.contains(db)),
        "Ce moteur de données nécessite sa propre procédure de migration. Consultez le guide de l’éditeur et mettez-le à jour séparément."
    );
    Ok(())
}

fn check_vectorchord(services: &serde_json::Map<String, Value>) -> Result<()> {
    let re = Regex::new(r"(?i)vectorchord-?v?(\d+)\.(\d+)")?;
    for cfg in services.values() {
        let Some(image) = cfg["image"].as_str() else {
            continue;
        };
        if let Some(caps) = re.captures(image) {
            let major = caps[1].parse::<u64>().unwrap_or_default();
            let minor = caps[2].parse::<u64>().unwrap_or_default();
            ensure!(
                major > 0 || minor >= 4,
                "Immich v4 requiert VectorChord 0.4 ou plus récent. Mettez à jour l’extension séparément, puis relancez l’analyse."
            );
        }
    }
    Ok(())
}

fn version_line(input: &str, target: &str) -> Result<(String, String)> {
    // Refuse ambiguous .env syntax, notably an apparent assignment inside a
    // quoted multiline secret. Never return the offending line in an error.
    let assignment = Regex::new(
        r#"^[ \t]*(?:export[ \t]+)?([A-Za-z_][A-Za-z0-9_.-]*)[ \t]*=[ \t]*(?:"((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)'|([^'" \t].*?|))[ \t]*(?:[ \t]#.*)?$"#,
    )?;
    let mut hit = None;
    let mut offset = 0;
    for raw in input.split_inclusive('\n') {
        let start = offset;
        offset += raw.len();
        let line = raw.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        ensure!(!line.ends_with('\\') && !line.contains('\r'), ENV_ERROR);
        let caps = assignment.captures(line).context(ENV_ERROR)?;
        let value = (2..=4).find_map(|i| caps.get(i)).context(ENV_ERROR)?;
        if &caps[1] == "IMMICH_VERSION" {
            ensure!(hit.is_none() && object_name(value.as_str()), ENV_ERROR);
            hit = Some((
                start + value.start()..start + value.end(),
                value.as_str().to_owned(),
            ));
        } else {
            ensure!(
                !value.as_str().contains("$IMMICH_VERSION")
                    && !value.as_str().contains("${IMMICH_VERSION"),
                ENV_ERROR
            );
        }
    }
    let (range, old) = hit.context(ENV_ERROR)?;
    let mut updated = input.to_owned();
    updated.replace_range(range, target);
    Ok((updated, old))
}

// A single explicit declaration is required. The same service may have
// unrelated overrides in other project files.
fn declaration(docs: &[Yaml], service: &str) -> Result<(usize, String)> {
    let mut found = None;
    for (i, doc) in docs.iter().enumerate() {
        if let Some(image) = doc
            .get("services")
            .and_then(|s| s.get(service))
            .and_then(|s| s.get("image"))
        {
            ensure!(found.is_none(), IMAGE_ERROR);
            found = Some((i, image.as_str().context(IMAGE_ERROR)?.to_owned()));
        }
    }
    found.context(IMAGE_ERROR)
}

fn variable_expression(image: &str, repo: &str, suffix: &str) -> bool {
    let Some(tag) = image
        .strip_prefix(repo)
        .and_then(|s| s.strip_prefix(':'))
        .and_then(|s| s.strip_suffix(suffix))
    else {
        return false;
    };
    if matches!(tag, "$IMMICH_VERSION" | "${IMMICH_VERSION}") {
        return true;
    }
    tag.strip_prefix("${IMMICH_VERSION")
        .and_then(|s| s.strip_suffix('}'))
        .and_then(|s| s.strip_prefix(":-").or_else(|| s.strip_prefix('-')))
        .is_some_and(object_name)
}

pub(super) fn plan(
    contents: &[String],
    dotenv: Option<&str>,
    resolved: &Value,
    service: &str,
    target: &str,
) -> Result<Plan> {
    let services = resolved["services"].as_object().context(IMAGE_ERROR)?;
    let selected = services
        .get(service)
        .and_then(|s| s["image"].as_str())
        .context(IMAGE_ERROR)?;
    let (selected_repo, _) = split(selected);
    let immich = matches!(selected_repo, SERVER | ML);
    let tag = if immich {
        check_vectorchord(services)?;
        immich_tag(target)?
    } else {
        validate_repo(selected_repo)?;
        ensure!(target.bytes().any(|b| b.is_ascii_digit()), TAG_ERROR);
        target.to_owned()
    };
    ensure!(
        tag.len() <= 128
            && !tag.starts_with(['-', '.'])
            && tag
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c)),
        TAG_ERROR
    );
    let mut result = Plan {
        contents: contents.to_vec(),
        dotenv: None,
        images: BTreeMap::new(),
        immich,
    };
    let mut docs = contents
        .iter()
        .map(|s| serde_yaml::from_str::<Yaml>(s))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| anyhow::anyhow!(IMAGE_ERROR))?;
    let mut server = false;
    let mut ml = false;
    for (name, cfg) in services {
        let Some(image) = cfg["image"].as_str() else {
            continue;
        };
        let (repo, current) = split(image);
        if immich {
            // Include the optional ML image even if the user chose the server
            // under a nonstandard service name (and vice versa).
            let seen = match repo {
                SERVER => &mut server,
                ML => &mut ml,
                _ => {
                    ensure!(
                        !matches!(
                            repo.rsplit('/').next(),
                            Some("immich-server" | "immich-machine-learning")
                        ),
                        "Image Immich personnalisée dans ce projet. Coordonnez la migration manuellement."
                    );
                    continue;
                }
            };
            ensure!(
                !*seen,
                "Plusieurs services Immich du même type. Coordonnez la migration manuellement."
            );
            *seen = true;
        } else if name != service {
            continue;
        }
        ensure!(
            object_name(name) && cfg["build"].is_null(),
            "Service construit localement ou nom de service non pris en charge."
        );
        ensure!(
            !image.contains('@'),
            "Image épinglée par empreinte. Mettez à jour l’empreinte manuellement."
        );
        reference(image)?;
        let suffix = if repo == ML {
            acceleration(current)
        } else {
            ""
        };
        let base = current.strip_suffix(suffix).unwrap_or(current);
        if immich {
            ensure!(
                matches!(base, "v3" | "v4" | "release" | "latest" | "3" | "4")
                    || stable(base).is_some_and(|v| matches!(v.major, 3 | 4)),
                "Version source Immich non prise en charge. Migrez d’abord vers une version stable v3 ou v4 et vérifiez les suffixes matériels."
            );
        }
        let next = format!("{repo}:{tag}{suffix}");
        reference(&next)?;
        let (index, raw) = declaration(&docs, name)?;
        if immich && variable_expression(&raw, repo, suffix) {
            let (changed, original) = version_line(dotenv.context(ENV_ERROR)?, &tag)?;
            ensure!(
                original == base,
                "IMMICH_VERSION est surchargée. Vérifiez le fichier .env utilisé par Compose."
            );
            if original != tag {
                result.dotenv = Some(changed);
            }
        } else {
            ensure!(raw == image, IMAGE_ERROR);
            if image != next {
                result.contents[index] =
                    scalar::replace(&result.contents[index], &mut docs[index], name, &raw, &next)?;
            }
        }
        result.images.insert(name.clone(), next);
    }
    ensure!(
        !immich || server,
        "Serveur Immich officiel absent du projet. Mettez à jour le serveur et le service ML ensemble."
    );
    ensure!(
        !result.images.is_empty() && (contents != result.contents || result.dotenv.is_some()),
        "Cette version est déjà configurée. Utilisez la vérification d’image du tag actuel."
    );
    Ok(result)
}
