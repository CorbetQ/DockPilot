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
    pub(super) fn read(value: V) -> Self {
        let fallback = || {
            Self {
            warning: "Consignes officielles indisponibles. Consultez le guide de l’éditeur ou ajoutez vos notes avant de continuer.".into(),
            ..Self::default()
        }
        };
        // The server also enforces a tighter 20 KiB / 320 line budget.
        // Leave the full manual allowance available, independent of imports.
        if s(&value["warning"]).len() > 2048 {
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
