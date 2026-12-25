//! Imported notes are plain text. Opening a source is always an explicit
//! action and only the validated GitHub page may be passed to the OS.
use super::{V, s};
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct Source {
    pub(super) tag: String,
    pub(super) text: String,
    pub(super) url: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Procedure {
    pub(super) repo: String,
    pub(super) sources: Vec<Source>,
    pub(super) warning: String,
    #[serde(rename = "requestedTag")]
    requested_tag: String,
    #[serde(rename = "fetchedAt")]
    fetched_at: Option<i64>,
}

fn repo_name(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    [owner, name].into_iter().all(|segment| {
        !matches!(segment, "" | "." | "..")
            && segment.len() <= 100
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    })
}

impl Source {
    fn valid(&self, repo: &str) -> bool {
        if self.text.trim().is_empty()
            || self.tag.trim().is_empty()
            || self.tag.len() > 128
            || self.tag.chars().any(|c| c.is_control())
        {
            return false;
        }
        let Some(path) = self.url.strip_prefix("https://github.com/") else {
            return false;
        };
        if path.len() > 512
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.()/#+".contains(&b))
            || path.split('/').any(|p| matches!(p, "." | ".." | ""))
        {
            return false;
        }
        if path == format!("{repo}/releases/tag/{}", self.tag) {
            return true;
        }
        let Some((guide, _)) = path.split_once("/blob/") else {
            return false;
        };
        guide == repo
            || matches!(
                (repo, guide),
                ("immich-app/immich", "immich-app/static-pages")
                    | (
                        "nextcloud-releases/server",
                        "nextcloud/docker" | "nextcloud/documentation"
                    )
            )
    }
}

impl Procedure {
    pub(super) fn reading_date(&self) -> Option<String> {
        chrono::DateTime::from_timestamp(self.fetched_at?, 0)
            .map(|date| date.format("%d/%m/%Y · %H:%M UTC").to_string())
    }

    /// The release tag must identify this exact stage. An upstream guide
    /// on a floating branch is useful context but cannot verify the version.
    pub(super) fn correspondence(&self, target: &str) -> Result<(), &'static str> {
        if self.sources.is_empty() {
            return Err("Aucune consigne officielle exploitable pour ce palier.");
        }
        let target = target.strip_prefix('v').unwrap_or(target);
        let version = match (self.repo.as_str(), target.split_once('-')) {
            ("nextcloud-releases/server", Some((v, "apache" | "fpm" | "fpm-alpine")))
            | ("dani-garcia/vaultwarden", Some((v, "alpine" | "debian")))
            | ("grafana/grafana", Some((v, "ubuntu"))) => v,
            _ => target,
        };
        if version.is_empty() || !version.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            return Err("Version exacte de la documentation à confirmer.");
        }
        if !self.requested_tag.is_empty()
            && self
                .requested_tag
                .strip_prefix('v')
                .unwrap_or(&self.requested_tag)
                != version
        {
            return Err("La version recherchée dans le dépôt ne correspond pas au palier choisi.");
        }
        let mut matched = false;
        for src in &self.sources {
            if !src.url.contains("/releases/tag/") {
                continue;
            }
            if src.tag.strip_prefix('v').unwrap_or(&src.tag) == version
                && (self.requested_tag.is_empty() || self.requested_tag == src.tag)
            {
                matched = true;
            } else if !(self.repo == "immich-app/immich"
                && version.starts_with("4.")
                && src.tag == "v4.0.0")
            {
                return Err(
                    "Une note de version vise un autre palier. Comparez les originaux avant de poursuivre.",
                );
            }
        }
        if !matched {
            return Err("Les guides disponibles ne confirment pas la version exacte du palier.");
        }
        if !self.warning.is_empty() {
            return Err("La version correspond, mais les consignes sont partielles ou ambiguës.");
        }
        if self.reading_date().is_none() {
            return Err(
                "La date de consultation est inconnue. Vérifiez que ces consignes restent valables.",
            );
        }
        Ok(())
    }

    pub(super) fn read(value: V) -> Self {
        let fallback = || {
            Self {
            warning: "Consignes officielles indisponibles. Consultez le guide de l’éditeur ou ajoutez vos notes avant de continuer.".into(),
            ..Self::default()
        }
        };
        // The server also enforces a tighter 20 KiB / 320 line budget.
        // Leave the full manual allowance available, independent of imports.
        if s(&value["warning"]).len() > 2048 || s(&value["requestedTag"]).len() > 128 {
            return fallback();
        }
        let Ok(parsed) = serde_json::from_value::<Self>(value) else {
            return fallback();
        };
        if !parsed.repo.is_empty() && !repo_name(&parsed.repo)
            || parsed.sources.is_empty() && parsed.warning.trim().is_empty()
            || !parsed.sources.is_empty() && parsed.repo.is_empty()
            || parsed.sources.len() > 8
            || parsed.sources.iter().any(|src| !src.valid(&parsed.repo))
            || parsed
                .sources
                .iter()
                .map(|src| src.text.len())
                .sum::<usize>()
                > 24 * 1024
            || parsed
                .sources
                .iter()
                .map(|src| src.text.lines().count())
                .sum::<usize>()
                > 384
        {
            return fallback();
        }
        parsed
    }

    /// The classifier and the review UI share exactly the same line order.
    /// Source numbers refer to the displayed excerpts, not to the full web page.
    pub(super) fn lines<'a>(
        &'a self,
        manual: &'a str,
    ) -> impl Iterator<Item = (&'a str, usize, &'a str)> {
        self.sources
            .iter()
            .map(|src| (src.tag.as_str(), src.text.as_str()))
            .chain(std::iter::once(("Vos notes", manual)))
            .flat_map(|(name, body)| {
                body.lines()
                    .enumerate()
                    .map(move |(n, text)| (name, n + 1, text))
            })
    }
}
