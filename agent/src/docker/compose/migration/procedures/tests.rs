use super::*;

const IMAGE: &str = "ghcr.io/immich-app/immich-server:v3";
const VAULT: &str = "vaultwarden/server:1.32.0";

fn release(path: &str, body: &str) -> Value {
    let (repo, tag) = path.split_once("/releases/tags/").unwrap();
    json!({"tag_name":tag, "draft":false, "prerelease":false,
        "html_url":format!("https://github.com/{repo}/releases/tag/{tag}"),"body":body})
}

#[test]
fn no_network_for_unknown_images_or_non_numeric_release_tags() {
    for (image, tag) in [
        ("registry.example/immich-app/immich-server:3.0.0", "v4.0.1"),
        ("private/vaultwarden", "1.0.0"),
        ("vaultwarden/server-evil", "1.0.0"),
        ("localhost:5000/vaultwarden/server", "1.0.0"),
        (IMAGE, "v4.0.0?token=secret"),
        (IMAGE, "../../latest"),
        (IMAGE, "v4.0.0-local1"),
        (IMAGE, "4.0.0+build"),
        (VAULT, "latest"),
        ("pihole/pihole", "2026.13.0"),
    ] {
        let v = collect(image, "3", tag, |_, _| panic!("network request"));
        assert_eq!(v["sources"], json!([]));
        assert_ne!(v["warning"], "");
        assert!(!v.to_string().contains("secret"));
    }
}

#[test]
fn resolves_registry_aliases_and_tag_conventions_without_sending_current_tag() {
    for (image, target, expected) in [
        (
            "pihole/pihole",
            "2026.07.2",
            "pi-hole/docker-pi-hole/releases/tags/2026.07.2",
        ),
        (
            "index.docker.io/vaultwarden/server:private",
            "1.35.0-alpine",
            "dani-garcia/vaultwarden/releases/tags/1.35.0",
        ),
        (
            "grafana/grafana",
            "11.1.0",
            "grafana/grafana/releases/tags/v11.1.0",
        ),
        (
            "jellyfin/jellyfin",
            "12.4",
            "jellyfin/jellyfin/releases/tags/v12.4",
        ),
        (
            "ghcr.io/home-assistant/home-assistant",
            "2026.1.1",
            "home-assistant/core/releases/tags/2026.1.1",
        ),
    ] {
        let result = collect(image, "my-secret", target, |path, raw| {
            assert_eq!(path, expected);
            assert!(!raw);
            Ok(release(path, "Upgrade notes").to_string())
        });
        assert_eq!(result["sources"][0]["text"], "Upgrade notes");
        assert_eq!(result["warning"], "");
    }
}

#[test]
fn immich_uses_the_base_release_and_guide_only_when_crossing_the_major_version() {
    for (current, target, tags) in [
        ("v3", "4.0.1", vec!["v4.0.0", "v4.0.1", "Guide Immich v4"]),
        ("3.5.0", "v4.0.0", vec!["v4.0.0", "Guide Immich v4"]),
        ("4.0.0", "v4.0.1", vec!["v4.0.1"]),
    ] {
        let result = collect(IMAGE, current, target, |path, raw| {
            if raw {
                assert!(path.starts_with("immich-app/static-pages/contents/"));
                Ok("metadata\n## Upgrading to v4\nRead this.".into())
            } else {
                Ok(release(path, "Upgrade now.").to_string())
            }
        });
        let actual: Vec<_> = result["sources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["tag"].as_str().unwrap())
            .collect();
        assert_eq!(actual, tags);
        assert_eq!(result["warning"], "");
        assert!(!result.to_string().contains("metadata"));
    }
}

#[test]
fn rejects_mistagged_or_unpublished_data_and_preserves_partial_success() {
    for (key, bad) in [
        ("tag_name", json!("1.35.1")),
        ("html_url", json!("https://example.org")),
        ("prerelease", json!(true)),
        ("draft", json!(true)),
        ("body", json!(null)),
    ] {
        let result = collect(VAULT, "", "1.35.0", |path, _| {
            let mut r = release(path, "unverified");
            r[key] = bad.clone();
            Ok(r.to_string())
        });
        assert_eq!(result["sources"], json!([]));
        assert_ne!(result["warning"], "");
        assert!(!result.to_string().contains("unverified"));
    }
    let partial = collect(IMAGE, "v3", "v4.0.0", |path, raw| {
        if raw {
            Err(NETWORK)
        } else {
            Ok(release(path, "Upgrade").to_string())
        }
    });
    assert_eq!(partial["sources"][0]["tag"], "v4.0.0");
    assert!(partial["warning"].as_str().unwrap().contains(NETWORK));
}

#[test]
fn skips_change_log_noise_without_losing_breaking_changes_or_nested_code() {
    let notes = "## What's Changed\n* noise\n### 🚨 Breaking Changes\nUpgrade SQL.\n## How to update\n```\n# Highlights\nexample\n```\n## Highlights\nnoise\n";
    assert_eq!(
        excerpts(notes),
        "### 🚨 Breaking Changes\nUpgrade SQL.\n## How to update\n```\n# Highlights\nexample\n```\n"
    );
    let result = collect(VAULT, "", "1.35.0", |path, _| {
        Ok(release(path, "Unclear\u{202e} text.").to_string())
    });
    assert_eq!(result["sources"][0]["text"], "Unclear text.");
    assert_ne!(result["warning"], "");
}

#[test]
fn guides_come_from_fixed_project_paths_including_the_target_version() {
    let nextcloud = collect(
        "nextcloud:32.0.0-apache",
        "",
        "33.0.3-apache",
        |path, raw| {
            if !raw {
                return Ok(release(path, "Update").to_string());
            }
            if path.starts_with("nextcloud/docker/") {
                return Ok("# Update to a newer version\nOne major version at a time\n# Adding Features\nnoise".into());
            }
            assert_eq!(
                path,
                "nextcloud/documentation/contents/admin_manual/release_notes/upgrade_to_33.rst?ref=stable33"
            );
            Ok("Upgrade to Nextcloud 33\nSystem requirements".into())
        },
    );
    assert_eq!(nextcloud["sources"][2]["tag"], "Guide Nextcloud 33");
    assert!(!nextcloud.to_string().contains("noise"));
    let paperless = collect(
        "ghcr.io/paperless-ngx/paperless-ngx:2.0.0",
        "",
        "2.17.1",
        |path, raw| {
            if !raw {
                return Ok(release(path, "Update").to_string());
            }
            assert_eq!(
                path,
                "paperless-ngx/paperless-ngx/contents/docs/administration.md?ref=v2.17.1"
            );
            Ok("## Updating Paperless\n### Docker Route\nCheck\n### Bare Metal Route\nnoise\n### Database Upgrades\nSQL\n## Utilities\nnoise".into())
        },
    );
    assert!(!paperless.to_string().contains("noise"));
    assert!(
        paperless["sources"][1]["text"]
            .as_str()
            .unwrap()
            .contains("SQL")
    );
}

#[test]
fn cumulative_limits_keep_complete_lines_and_report_truncation() {
    for line in ["é\n", &format!("{}\n", "💡".repeat(75))] {
        let result = collect(IMAGE, "v3", "v4.0.1", |path, raw| {
            if raw {
                Ok(format!("## Upgrading to v4\n{}", line.repeat(600)))
            } else {
                Ok(release(path, &line.repeat(600)).to_string())
            }
        });
        let texts: Vec<_> = result["sources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["text"].as_str().unwrap())
            .collect();
        assert_eq!(texts.len(), 3);
        assert!(texts.iter().all(|t| t.ends_with(line.trim_end())));
        assert!(texts.join("\n").len() <= MAX_BYTES);
        assert!(texts.join("\n").lines().count() <= MAX_LINES);
        assert!(result["warning"].as_str().unwrap().contains("limité"));
    }
}

#[test]
#[ignore = "Accesses live official repositories via GitHub HTTPS"]
fn live_official_procedures() {
    for (image, version, tag, snippets) in [
        (
            IMAGE,
            "3.4.0",
            "v4.0.1",
            vec![
                "IMMICH_VERSION",
                "VectorChord",
                "MACHINE_LEARNING_MODEL_REVISION",
            ],
        ),
        (VAULT, "1.34.0", "1.38.0", vec!["Upgrade notes"]),
        (
            "nextcloud:31.0.1",
            "31.0.1",
            "32.0.10-apache",
            vec!["one major version at a time", "Upgrade to Nextcloud 32"],
        ),
        (
            "ghcr.io/paperless-ngx/paperless-ngx:2.15.0",
            "2.15.0",
            "2.17.1",
            vec!["Docker Route", "Database Upgrades"],
        ),
    ] {
        let result = fetch(image, version, tag);
        let sources = result["sources"].as_array().unwrap();
        println!(
            "{} · {} sources · {}",
            result["repo"],
            sources.len(),
            result["warning"]
        );
        for s in sources {
            let text = s["text"].as_str().unwrap();
            println!(
                "{} · {} bytes · {} lines",
                s["tag"],
                text.len(),
                text.lines().count()
            );
        }
        for snippet in snippets {
            assert!(
                sources
                    .iter()
                    .any(|s| s["text"].as_str().unwrap().contains(snippet)),
                "missing {snippet}"
            );
        }
    }
}

#[test]
fn imported_sources_identify_exact_release_and_read_time() {
    let result = collect(VAULT, "1.30.0", "1.35.0-alpine", |path, _| {
        Ok(release(path, "Upgrade now.").to_string())
    });
    assert_eq!(result["requestedTag"], "1.35.0");
    assert!(result["fetchedAt"].as_u64().unwrap() > 0);
}
