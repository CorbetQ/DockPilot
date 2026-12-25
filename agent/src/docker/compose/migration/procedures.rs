//! Fetch public upgrade instructions during preview only. The client treats
//! the result as untrusted text. URLs are built here, never followed from
//! labels, release bodies, or the user's Compose file.
use crate::docker::{execute, updates};
use semver::Version;
use serde_json::{Value, json};
use std::process::Command;

#[cfg(test)]
mod tests;

const IMMICH: &str = "immich-app/immich";
const NEXTCLOUD: &str = "nextcloud-releases/server";
const PAPERLESS: &str = "paperless-ngx/paperless-ngx";
const IMMICH_GUIDE: &str =
    "apps/root.immich.app/src/routes/(shell)/blog/(posts)/v4-migration/+page.md";
const MAX_BYTES: usize = 20 * 1024;
const MAX_LINES: usize = 320;
const NETWORK: &str =
    "GitHub inaccessible. Vérifiez curl, le réseau et les certificats du serveur.";
const INVALID: &str = "Source absente ou non vérifiable pour cette version.";
type Download = Result<String, &'static str>;

// Registry, namespace and image must all match. Even an OCI source annotation
// is not proof of ownership and must not trigger an outbound request.
fn repository(image: &str) -> Option<(&'static str, &'static str)> {
    let canonical = updates::reference(image).ok()?;
    Some(match canonical.rsplit_once(':')?.0 {
        "ghcr.io/immich-app/immich-server" | "ghcr.io/immich-app/immich-machine-learning" => {
            (IMMICH, "v")
        }
        "docker.io/library/nextcloud" => (NEXTCLOUD, "v"),
        "ghcr.io/paperless-ngx/paperless-ngx" | "docker.io/paperlessngx/paperless-ngx" => {
            (PAPERLESS, "v")
        }
        "docker.io/vaultwarden/server" | "ghcr.io/dani-garcia/vaultwarden" => {
            ("dani-garcia/vaultwarden", "")
        }
        "docker.io/homeassistant/home-assistant" | "ghcr.io/home-assistant/home-assistant" => {
            ("home-assistant/core", "")
        }
        "docker.io/jellyfin/jellyfin" | "ghcr.io/jellyfin/jellyfin" => ("jellyfin/jellyfin", "v"),
        "docker.io/grafana/grafana" | "docker.io/grafana/grafana-oss" => ("grafana/grafana", "v"),
        "docker.io/jc21/nginx-proxy-manager" => ("NginxProxyManager/nginx-proxy-manager", "v"),
        "docker.io/portainer/portainer-ce" => ("portainer/portainer", ""),
        "docker.io/adguard/adguardhome" => ("AdguardTeam/AdGuardHome", "v"),
        "docker.io/louislam/uptime-kuma" => ("louislam/uptime-kuma", ""),
        "docker.io/gitea/gitea" => ("go-gitea/gitea", "v"),
        "docker.io/library/traefik" => ("traefik/traefik", "v"),
        "docker.io/library/caddy" => ("caddyserver/caddy", "v"),
        "docker.io/prom/prometheus" => ("prometheus/prometheus", "v"),
        "docker.io/deluan/navidrome" => ("navidrome/navidrome", "v"),
        "docker.io/syncthing/syncthing" => ("syncthing/syncthing", "v"),
        "docker.io/actualbudget/actual-server" => ("actualbudget/actual", "v"),
        "ghcr.io/gethomepage/homepage" => ("gethomepage/homepage", "v"),
        "docker.io/pihole/pihole" => ("pi-hole/docker-pi-hole", ""),
        _ => return None,
    })
}

// Only transmit a numeric release number. Do not send free-form tags, current
// versions, image names or any server configuration to GitHub.
fn number<'a>(repo: &str, target: &'a str) -> Option<&'a str> {
    let target = target.strip_prefix('v').unwrap_or(target);
    let value = match (repo, target.split_once('-')) {
        (NEXTCLOUD, Some((v, "apache" | "fpm" | "fpm-alpine")))
        | ("dani-garcia/vaultwarden", Some((v, "alpine" | "debian")))
        | ("grafana/grafana", Some((v, "ubuntu"))) => v,
        _ => target,
    };
    if value.len() > 32 || !value.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        return None;
    }
    if repo == "pi-hole/docker-pi-hole" {
        // Pi-hole tags are calendar versions such as 2026.07.2, not SemVer.
        let (year, rest) = value.split_once('.')?;
        let (month, patch) = rest.split_once('.')?;
        if year.len() != 4 || month.len() != 2 || !(1..=12).contains(&month.parse::<u8>().ok()?) {
            return None;
        }
        patch.parse::<u64>().ok()?;
    } else if repo == "jellyfin/jellyfin" && value.matches('.').count() == 1 {
        Version::parse(&format!("{value}.0")).ok()?;
    } else {
        Version::parse(value).ok()?;
    }
    Some(value)
}

fn github(path: &str, raw: bool) -> Download {
    let accept = if raw {
        "Accept: application/vnd.github.raw+json"
    } else {
        "Accept: application/vnd.github+json"
    };
    let response = execute(
        Command::new("curl").args([
            "--disable", // First option, ignore local curlrc (redirects, credentials, etc.).
            "--silent",
            "--proto",
            "=https",
            "--no-location",
            "--connect-timeout",
            "3",
            "--max-time",
            "8",
            "--max-filesize",
            "2097152",
            "--user-agent",
            "DockPilot",
            "--header",
            accept,
            "--write-out",
            "\n%{http_code}",
            "--url",
            &format!("https://api.github.com/repos/{path}"),
        ]),
        10,
    )
    .map_err(|_| NETWORK)?;
    let (body, status) = response.rsplit_once('\n').ok_or(INVALID)?;
    match status {
        "200" if body.len() <= 2 * 1024 * 1024 => Ok(body.to_owned()),
        "403" | "429" => Err("Accès GitHub limité. Réessayez plus tard."),
        _ => Err(INVALID),
    }
}

struct Source {
    tag: String,
    url: String,
    path: String,
    // Required heading in the independently maintained guide. A change to
    // the upstream document structure must not silently import unrelated text.
    heading: Option<&'static str>,
}

impl Source {
    fn release(repo: &str, tag: String) -> Self {
        Self {
            url: format!("https://github.com/{repo}/releases/tag/{tag}"),
            path: format!("{repo}/releases/tags/{tag}"),
            tag,
            heading: None,
        }
    }

    fn guide(repo: &str, rev: &str, path: &str, tag: String, heading: &'static str) -> Self {
        let file = path.split('#').next().unwrap_or_default();
        Self {
            tag,
            url: format!("https://github.com/{repo}/blob/{rev}/{path}"),
            path: format!("{repo}/contents/{file}?ref={rev}"),
            heading: Some(heading),
        }
    }

    fn extract(&self, body: &str) -> Download {
        if let Some(heading) = self.heading {
            let section = if body.starts_with(heading) {
                body
            } else {
                let at = body.find(&format!("\n{heading}")).ok_or(INVALID)?;
                &body[at + 1..]
            };
            return Ok(match heading {
                "# Update to a newer version" => {
                    section.split("\n# ").next().unwrap_or_default().into()
                }
                "## Updating Paperless" => {
                    let update = section.split("\n## ").next().unwrap_or_default();
                    let docker = update.split("### Bare Metal").next().unwrap_or_default();
                    if !docker.contains("### Docker") {
                        return Err(INVALID);
                    }
                    match update.find("### Database Upgrades") {
                        Some(i) => format!("{docker}\n{}", &update[i..]),
                        None => docker.into(),
                    }
                }
                _ => section.into(),
            });
        }
        let release: Value = serde_json::from_str(body).map_err(|_| INVALID)?;
        if release["tag_name"] != self.tag
            || release["html_url"] != self.url
            || release["draft"] != false
            || release["prerelease"] != false
        {
            return Err(INVALID);
        }
        let notes = release["body"].as_str().ok_or("Aucune note publiée.")?;
        Ok(excerpts(notes))
    }
}

#[rustfmt::skip]
const ACTION: &[&str] = &[
    "breaking", "upgrad", "migration", "updat", "important", "warning",
    "compatib", "deprecat", "prerequi", "mise à jour", "required",
    "postgres", "database", "configuration", "installation",
];
#[rustfmt::skip]
const NOISE: &[&str] = &[
    "what's changed", "what’s changed", "changelog", "highlights",
    "new contributors", "bug fixes", "features", "other changes",
    "enhancements", "documentation", "translations",
];

// Keep introductions and upgrade sections in their original order, including
// nested headings and code blocks. Do not let a long PR list bury a later
// breaking-change notice.
fn excerpts(notes: &str) -> String {
    let mut output = String::new();
    let mut fence = false;
    let mut skip = false;
    for line in notes.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fence = !fence;
        }
        let mut line = line;
        if !fence && line.starts_with('#') {
            let title = line.trim_start_matches('#').trim().to_ascii_lowercase();
            // An upgrade section can appear after (or nested inside) the
            // automatic change log. Resume at the next actionable heading.
            if title.starts_with("backup") || ACTION.iter().any(|cue| title.contains(cue)) {
                skip = false;
            } else if NOISE.iter().any(|cue| title.contains(cue))
                || title.starts_with('[') && title.contains("](https://github.com/")
            {
                skip = true;
            }
        }
        if !fence && trimmed.starts_with(['*', '-']) && trimmed.contains("/pull/") {
            // Preserve the description but omit generated attribution links.
            if let Some((description, suffix)) = line.rsplit_once(" by @")
                && suffix.contains("https://github.com/")
            {
                line = description;
            }
        }
        if !skip && !trimmed.starts_with("**Full Changelog**") && !trimmed.starts_with("<img ") {
            output.push_str(line);
            output.push('\n');
        }
    }
    if output.trim().is_empty() {
        // With only a changelog, retain a short excerpt and its exact link.
        return notes.lines().take(6).collect::<Vec<_>>().join("\n");
    }
    output
}

fn requests(repo: &str, version: &str, number: &str, tag: String) -> Vec<Source> {
    let mut list = Vec::new();
    let major = number.split('.').next().unwrap_or_default();
    let current = version.trim_start_matches('v').split('.').next();
    if repo == IMMICH && major == "4" && current != Some("4") && tag != "v4.0.0" {
        list.push(Source::release(repo, "v4.0.0".into()));
    }
    list.push(Source::release(repo, tag.clone()));
    match repo {
        IMMICH if major == "4" && current != Some("4") => list.push(Source::guide(
            "immich-app/static-pages",
            "main",
            IMMICH_GUIDE,
            "Guide Immich v4".into(),
            "## Upgrading to v4",
        )),
        NEXTCLOUD => {
            list.push(Source::guide(
                "nextcloud/docker",
                "master",
                "README.md#update-to-a-newer-version",
                "Guide Docker Nextcloud".into(),
                "# Update to a newer version",
            ));
            list.push(Source::guide(
                "nextcloud/documentation",
                &format!("stable{major}"),
                &format!("admin_manual/release_notes/upgrade_to_{major}.rst"),
                format!("Guide Nextcloud {major}"),
                "Upgrade to Nextcloud ",
            ));
        }
        PAPERLESS => list.push(Source::guide(
            repo,
            &tag,
            "docs/administration.md#updating",
            format!("Guide Paperless {tag}"),
            "## Updating Paperless",
        )),
        _ => {}
    }
    list
}

pub(super) fn fetch(image: &str, version: &str, target: &str) -> Value {
    collect(image, version, target, github)
}

fn collect(
    image: &str,
    version: &str,
    target: &str,
    mut get: impl FnMut(&str, bool) -> Download,
) -> Value {
    let Some((repo, prefix)) = repository(image) else {
        return json!({"repo":"","sources":[],"warning":"Aucun dépôt officiel référencé pour cette image. Consultez la procédure de l’éditeur."});
    };
    let Some(number) = number(repo, target) else {
        return json!({"repo":repo,"sources":[],"warning":"Impossible d’associer ce tag à une version officielle précise."});
    };
    // Attach the requested version and read time to this preview. Dates
    // are not release dates and never authorize a deployment on their own.
    let requested_tag = format!("{prefix}{number}");
    let fetched_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs());
    let mut remaining = MAX_BYTES;
    let mut lines = MAX_LINES;
    let mut sources = Vec::new();
    let mut warnings = Vec::new();
    let mut guidance = false;
    for source in requests(repo, version, number, requested_tag.clone()) {
        let raw = source.heading.is_some();
        let data = get(&source.path, raw).and_then(|body| source.extract(&body));
        let content = match data {
            Ok(text) => text,
            Err(e) => {
                warnings.push(format!("{} · {e}", source.tag));
                continue;
            }
        };

        // Preserve room for the actual guide when a release consists mostly
        // of a change log. Never slice a line in the middle of an instruction.
        let limit = if raw {
            remaining
        } else {
            remaining.min(6 * 1024)
        };
        let line_limit = if raw { lines } else { lines.min(90) };
        let mut text = String::new();
        let mut count = 0;
        for line in content.lines().map(str::trim_end).filter(|s| !s.is_empty()) {
            if count == line_limit || text.len() + line.len() + 1 > limit {
                warnings.push(format!(
                    "{} · Extrait limité. Consultez aussi la source complète.",
                    source.tag
                ));
                break;
            }
            text.extend(line.chars().filter(|c| {
                !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            }));
            text.push('\n');
            count += 1;
        }
        if text.trim().is_empty() {
            warnings.push(format!("{} · Aucun passage exploitable.", source.tag));
            continue;
        }
        lines -= count;
        remaining -= text.len();
        let normalized = text.to_ascii_lowercase();
        guidance |= raw
            || [
                "upgrad",
                "breaking",
                "migration",
                "before updating",
                "how to update",
                "mise à jour",
            ]
            .iter()
            .any(|cue| normalized.contains(cue));
        sources.push(json!({"tag":source.tag,"url":source.url,"text":text.trim_end()}));
    }
    if !guidance && !sources.is_empty() {
        warnings.push(
            "Aucune consigne de migration claire détectée. Vérifiez le guide de l’éditeur.".into(),
        );
    }
    json!({"repo":repo,"sources":sources,"warning":warnings.join("\n"),"requestedTag":requested_tag,"fetchedAt":fetched_at})
}
