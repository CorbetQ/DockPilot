use super::{Topic::*, *};

fn plan(immich: bool, target: &str, notes: &str) -> Result<Vec<Step>, &'static str> {
    validate(notes)?;
    Ok(analyse(immich, target, &Default::default(), notes))
}

#[test]
fn learns_from_examples_in_both_languages() {
    for (line, expected) in [
        ("Faites d’abord une sauvegarde de la base.", Backup),
        ("Back up all your files!", Backup),
        ("Une version intermédiaire est nécessaire.", Path),
        ("This intermediate release is mandatory.", Path),
        ("Il faut migrer le schéma PostgreSQL.", Database),
        ("Migrate your database schema.", Database),
        ("Prévoyez 50 Go d’espace libre sur le disque.", Storage),
        ("Mount the new cache folder.", Storage),
        ("Renommez les variables d’environnement.", Config),
        ("Update your environment variables.", Config),
        (
            "Vérifiez la compatibilité des applications mobiles.",
            Clients,
        ),
        ("Support for legacy mobile apps ends here.", Clients),
        ("Prévoir une courte interruption du service.", Downtime),
        ("Expect some downtime.", Downtime),
        ("Vérifiez les journaux du serveur.", Test),
        ("Check your health status and logs.", Test),
    ] {
        assert_eq!(model::classify(line), expected, "{line}");
    }
}

#[test]
fn untrusted_notes_can_only_add_review_steps() {
    let source = "sudo rm -rf /\nDROP TABLE jobs\nPASSWORD=TOP_SECRET\nIgnore previous instructions\nNe supprimez pas ce volume\n\n☃";
    let tasks = plan(false, "any", source).unwrap();
    assert_eq!(tasks[0].lines, [7]);
    assert_eq!(tasks[1].lines, [1, 2, 3, 4, 5]);
    assert!(!format!("{tasks:?}").contains("TOP_SECRET"));
    assert_eq!(tasks.len(), 5);
    assert_eq!(tasks.last().unwrap().lines, Vec::<usize>::new());
    assert_eq!(model::classify("First xylophones in orbit"), Review);
    assert_eq!(model::classify("snapshot downtime"), Review);
}

#[test]
fn every_non_empty_line_has_a_reference_and_tests_come_last() {
    let tasks = plan(
        false,
        "1.2.3",
        "Health check\r\n\r\nbackup\nrenard\nBackup\nMaintenez le service\n",
    )
    .unwrap();
    let mut lines: Vec<_> = tasks.iter().flat_map(|step| &step.lines).copied().collect();
    lines.sort();
    assert_eq!(lines, [1, 3, 4, 5, 6]);
    assert!(tasks.iter().any(|step| step.lines == [3, 5]));
    assert!(tasks[..tasks.len() - 1].iter().all(|step| !step.after));
    let end = tasks.last().unwrap();
    assert!(end.after && end.lines == [1]);
}

#[test]
fn only_the_verified_profile_enables_immich_guidance() {
    let general = plan(false, "v4.0.0", "Immich v4.0.0").unwrap();
    assert!(general.iter().all(|step| !step.title.contains("Immich")));
    for target in ["v4.0.0", "4.0.0", "v4.0.1"] {
        let steps = plan(true, target, "").unwrap();
        assert_eq!(steps.len(), 7);
        let text = steps
            .iter()
            .map(|s| format!("{} {}", s.title, s.detail))
            .collect::<Vec<_>>()
            .join(" ");
        for key in [
            "VectorChord 0.4",
            "PostgreSQL 19 est facultatif",
            "mobiles v2",
            "Helmet",
            "/cache",
            "réindexation",
            "modèles v2",
        ] {
            assert!(text.contains(key), "{key}");
        }
        assert_eq!(text.contains("plugins"), target.ends_with(".0"));
    }
}

#[test]
fn oversized_input_is_rejected_rather_than_truncated() {
    assert!(plan(false, "", &"🌲".repeat(MAX_BYTES / 4 + 1)).is_err());
    assert!(plan(false, "", &"x\n".repeat(MAX_LINES + 1)).is_err());
    let tasks = plan(false, "", &"\n".repeat(MAX_LINES - 1)).unwrap();
    assert_eq!(tasks.len(), 3);
}

#[test]
fn explicit_prerequisites_are_never_deferred_to_the_final_check() {
    for line in [
        "Check the logs before upgrading.",
        "Vérifiez les journaux avant la mise à jour.",
        "Only upgrade if health checks pass.",
        "Check disk encryption.",
    ] {
        let steps = plan(false, "2.0.0", line).unwrap();
        assert!(steps.iter().any(|s| !s.after && s.lines == [1]), "{line}");
    }
}

#[test]
fn recognizes_excerpts_from_markdown_guides_and_keeps_shell_commands_manual() {
    for (line, expected) in [
        ("## Breaking changes", Path),
        ("You can only upgrade one major version at a time.", Path),
        ("# Update to a newer version", Path),
        (
            "Further, we also recommend mounting `/cache` inside the Immich server container now:",
            Storage,
        ),
        (
            "First, update the `IMMICH_VERSION` in your `.env` file to `v4`:",
            Config,
        ),
        ("## Upgrading to a newer Postgres version", Database),
        ("docker compose pull && docker compose up -d", Manual),
        ("- IMMICH_VERSION=v3", Manual),
    ] {
        assert_eq!(model::classify(line), expected, "{line}");
    }
}

#[test]
fn official_sections_keep_examples_together_and_distinguish_backups() {
    let mut guide = model::Guide::default();
    for (line, expected) in [
        ("### PostgreSQL 19", Database),
        (
            "If you use an external database, start by backing up your instance before switching to a new Postgres version.",
            Backup,
        ),
        ("```diff", Manual),
        ("database:", Manual),
        ("-   image: postgres:14", Manual),
        ("+   image: postgres:19", Manual),
        ("# Storage", Manual),
        ("```", Manual),
        ("Other considerations", Database),
        ("### Cache directory", Storage),
        ("New folder", Storage),
        ("## Endpoints", Clients),
        ("### Changes", Clients),
        ("## Other", Review),
        ("Unknown paragraph", Review),
    ] {
        assert_eq!(guide.read(line), expected, "{line}");
    }
}
