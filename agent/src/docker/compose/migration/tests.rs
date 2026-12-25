use super::*;
use std::os::unix::fs::symlink;

fn request() -> Value {
    json!({"action":"apply","name":"photos","files":["/opt/photos/compose.yaml"],"service":"server",
           "target":"v4.0.0","token":"a".repeat(64),"confirm":"photos","backupConfirmed":true,"checksConfirmed":true})
}

#[test]
fn application_requires_every_confirmation_and_only_allows_service_names_and_tags() {
    let parse = |v: &Value| validate_request(&serde_json::from_value(v.clone()).unwrap(), v);
    assert!(parse(&request()).unwrap());
    for (field, invalid) in [
        ("action", json!("deploy")),
        ("confirm", json!("other")),
        ("backupConfirmed", json!(false)),
        ("checksConfirmed", json!(null)),
        ("service", json!("--remove-orphans")),
        ("target", json!("img:x")),
        ("files", json!([])),
        ("contents", json!(["services: {}"])),
        ("token", json!("A".repeat(64))),
    ] {
        let mut v = request();
        v[field] = invalid;
        assert!(parse(&v).is_err(), "{field}");
    }
}

#[test]
fn immich_version_resolution_uses_image_metadata_and_rejects_downgrades() -> Result<()> {
    let version = |image: &Value, tag: &str| {
        runtime::source_version(image, &format!("immich:{tag}"), "immich:v4.0.0", true)
    };
    for image in [
        json!({"Config":{"Labels":{"org.opencontainers.image.version":"v3.2.1"}}}),
        json!({"Config":{"Labels":{"org.opencontainers.image.ref.name":"refs/tags/v3.2.1"}}}),
        json!({"Config":{"Env":["NOT_A_VERSION=v2.0.0","IMMICH_SOURCE_REF=refs/tags/v3.2.1"]}}),
        json!({"Config":{"Env":["IMMICH_BUILD=3.2.1"]}}),
    ] {
        assert_eq!(version(&image, "release")?, "3.2.1");
        assert!(version(&image, "v3.1.0").is_err());
    }
    assert_eq!(version(&Value::Null, "v3-cuda")?, "v3");
    assert_eq!(version(&Value::Null, "v3.5.0")?, "3.5.0");
    for tag in [
        "v2.5.0", "v4.0.1", "v5.0.0", "release", "latest", "v4.0.0", "v4",
    ] {
        assert!(version(&Value::Null, tag).is_err(), "{tag}");
    }
    assert!(runtime::source_version(&Value::Null, "web:1.9.9", "web:1.9.8", false).is_err());
    Ok(())
}

#[test]
fn model_guard_rejects_configuration_drift_replicas_and_lifecycle_commands() {
    let hash = "c".repeat(64);
    let info = json!({"Config":{"Labels":{"com.docker.compose.config-hash":hash}}});
    assert!(runtime::model_guard(&json!({"image":"web:1"}), &info, &hash).is_ok());
    assert!(runtime::model_guard(&json!({"image":"web:1"}), &info, &"b".repeat(64)).is_err());
    for spec in [
        json!({"scale":2}),
        json!({"deploy":{"replicas":3}}),
        json!({"pre_stop":[]}),
        json!({"post_start":[]}),
        json!({"build":{}}),
    ] {
        assert!(runtime::model_guard(&spec, &info, &hash).is_err());
    }
}

const ENV: &str = "DB_PASSWORD=hidden\nIMMICH_VERSION=v3\n";
const YAML: &str = "services:\n  server:\n    image: ghcr.io/immich-app/immich-server:v3\n";

fn plan() -> config::Plan {
    config::Plan {
        images: BTreeMap::from([(
            "server".into(),
            "ghcr.io/immich-app/immich-server:v4.0.0".into(),
        )]),
        contents: vec![YAML.replace("v3", "v4.0.0")],
        dotenv: Some(ENV.replace("v3", "v4.0.0")),
        immich: true,
    }
}

#[test]
fn resolved_preview_and_final_environment_may_only_change_expected_fields() -> Result<()> {
    let before = json!({"services":{
        "server":{"image":"ghcr.io/immich-app/immich-server:v3",
                 "environment":{"IMMICH_VERSION":"v3","DB_PASSWORD":"hidden"}},
        "db":{"image":"postgres:15","environment":{"A":"v3"}}
    }});
    let plan = plan();
    let mut after = before.clone();
    after["services"]["server"]["image"] = json!(plan.images["server"]);
    ensure_delta(&before, &after, &plan, "v4.0.0")?;
    after["services"]["server"]["environment"]["IMMICH_VERSION"] = json!("v4.0.0");
    ensure_delta(&before, &after, &plan, "v4.0.0")?;
    for (service, key) in [
        ("server", "DB_PASSWORD"),
        ("server", "IMMICH_VERSION"),
        ("db", "A"),
    ] {
        let mut changed = after.clone();
        changed["services"][service]["environment"][key] = json!("something else");
        let err = ensure_delta(&before, &changed, &plan, "v4.0.0").unwrap_err();
        assert_eq!(err.to_string(), SIDE_EFFECT);
    }
    Ok(())
}

fn project(dir: &Path) -> Result<Project> {
    let yaml = dir.join("compose.yaml");
    write_file(&yaml, YAML, None)?;
    write_file(&dir.join(".env"), ENV, None)?;
    Ok(Project {
        cwd: dir.to_owned(),
        files: vec![yaml],
        contents: vec![YAML.into()],
    })
}

fn backup_and_commit(
    state: &Path,
    p: &Project,
    env: Option<&str>,
    plan: &config::Plan,
    validate: impl FnOnce() -> Result<()>,
) -> Result<PathBuf> {
    let dir = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(state)?;
    safety::save_configuration(dir.path(), p, env)?;
    let saved = dir.keep();
    commit(&saved, p, env, plan, validate)?;
    Ok(saved)
}

#[test]
fn predeployment_error_restores_only_our_edits_and_never_blindly_overwrites_a_file() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let p = project(tmp.path())?;
    let after = plan();
    let error = backup_and_commit(tmp.path(), &p, Some(ENV), &after, || {
        assert_eq!(dotenv(&p)?, after.dotenv);
        assert_eq!(read_file(&p.files[0])?, after.contents[0]);
        bail!("Validation rejetée.")
    })
    .unwrap_err();
    assert!(!error.to_string().contains("hidden"));
    assert_eq!(dotenv(&p)?.as_deref(), Some(ENV));
    assert_eq!(read_file(&p.files[0])?, YAML);
    let error = backup_and_commit(tmp.path(), &p, Some(ENV), &after, || {
        fs::write(&p.files[0], "concurrent")?;
        bail!("Conflit.")
    })
    .unwrap_err();
    assert!(error.to_string().contains("incomplète"));
    assert_eq!(read_file(&p.files[0])?, "concurrent");
    assert_eq!(dotenv(&p)?.as_deref(), Some(ENV));
    Ok(())
}

#[test]
fn backup_keeps_originals_private_and_rejects_dotenv_symlinks() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let p = project(tmp.path())?;
    let backup = backup_and_commit(tmp.path(), &p, Some(ENV), &plan(), || Ok(()))?;
    assert_eq!(fs::metadata(&backup)?.mode() & 0o777, 0o700);
    for (file, text) in [("0.yaml", YAML), (".env", ENV)] {
        assert_eq!(read_file(&backup.join(file))?, text);
        assert_eq!(fs::metadata(backup.join(file))?.mode() & 0o777, 0o600);
    }
    fs::rename(p.cwd.join(".env"), p.cwd.join("moved"))?;
    symlink(p.cwd.join("moved"), p.cwd.join(".env"))?;
    assert!(dotenv(&p).is_err());
    Ok(())
}

#[test]
fn review_hides_resolved_secrets_and_token_is_bound_to_runtime_and_target() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let project = project(tmp.path())?;
    let input = request();
    let req = serde_json::from_value(input.clone())?;
    let plan = plan();
    let original = json!({"services":{"server":{"environment":{"DB_PASSWORD":"hidden"}}}});
    let mut changes = [runtime::Change {
        service: "server".into(),
        from: "ghcr.io/immich-app/immich-server:v3".into(),
        to: plan.images["server"].clone(),
        version: "v3".into(),
        id: "a".repeat(64),
        image: "sha256:abc".into(),
        started: "2026".to_owned(),
        target: updates::Target {
            config: "sha256:a".into(),
            manifest: "sha256:b".into(),
        },
        platform: updates::Platform::active(
            &Value::Null,
            &json!({"Os":"linux","Architecture":"arm64"}),
        )?,
    }];
    let preview = review(&original, &plan, &changes, "v4.0.0");
    assert!(!preview.to_string().contains("hidden"));
    assert_eq!(preview["images"][0]["service"], "server");
    let revision = |changes: &[runtime::Change], env: &str| {
        token(&req, &input, &project, Some(env), &original, &plan, changes)
    };
    let expected = revision(&changes, ENV)?;
    assert_eq!(expected.len(), 64);
    assert_eq!(revision(&changes, ENV)?, expected);
    assert_ne!(revision(&changes, "changed")?, expected);
    changes[0].target.manifest = "sha256:modified".into();
    assert_ne!(revision(&changes, ENV)?, expected);
    changes[0].target.manifest = "sha256:b".into();
    changes[0].id = "b".repeat(64);
    assert_ne!(revision(&changes, ENV)?, expected);
    Ok(())
}

#[test]
fn an_inherited_healthcheck_requires_a_real_test_in_the_target_image() {
    let service = json!({"healthcheck":{}});
    let valid = json!({"Config":{"Healthcheck":{"Test":["CMD","immich-healthcheck"]}}});
    let disabled = json!({"Config":{"Healthcheck":{"Test":["NONE"]}}});
    assert!(runtime::check_health_source(&service, &valid).is_ok());
    assert!(runtime::check_health_source(&service, &disabled).is_err());
    assert!(runtime::check_health_source(&service, &Value::Null).is_err());
    for spec in [
        json!({"healthcheck":{"disable":true}}),
        json!({"healthcheck":{"test":["CMD","true"]}}),
        json!({}),
    ] {
        assert!(runtime::check_health_source(&spec, &Value::Null).is_ok());
    }
}
