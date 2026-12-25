use super::*;
use serde_json::json;

fn official(gpu: &str) -> (String, Value) {
    let source = format!(
        "services:\n  photos:\n    image: {SERVER}:${{IMMICH_VERSION:-release}}\n    env_file: .env\n  model:\n    image: {ML}:${{IMMICH_VERSION:-release}}{gpu}\n    env_file: .env\n  database:\n    image: ghcr.io/immich-app/postgres:14-vectorchord0.4.3-pgvectors0.2.0\n"
    );
    let model = json!({"services":{
        "photos":{"image": format!("{SERVER}:v3")},
        "model":{"image":format!("{ML}:v3{gpu}")},
        "database":{"image":"ghcr.io/immich-app/postgres:14-vectorchord0.4.3-pgvectors0.2.0@sha256:example"}
    }});
    (source, model)
}

#[test]
fn official_project_changes_only_version_variable_and_retains_hardware_suffix() {
    let env = "# images\r\nDB_PASSWORD='a secret #1'\r\n  export IMMICH_VERSION = \"v3\"  # épinglée\r\nTZ=Europe/Paris";
    for gpu in ["", "-cuda", "-openvino", "-armnn", "-rocm", "-rknn"] {
        let (source, model) = official(gpu);
        let files = [source];
        let result = plan(&files, Some(env), &model, "model", "4.0.0").unwrap();
        assert!(result.immich);
        assert_eq!(result.contents, files);
        assert_eq!(result.dotenv.unwrap(), env.replace("v3", "v4.0.0"));
        assert_eq!(result.images.len(), 2);
        assert_eq!(result.images["photos"], format!("{SERVER}:v4.0.0"));
        assert_eq!(result.images["model"], format!("{ML}:v4.0.0{gpu}"));
    }
}

#[test]
fn version_line_is_narrow_and_refuses_ambiguous_values() {
    for env in [
        "IMMICH_VERSION=v3",
        "IMMICH_VERSION = 'v3' # xx\n",
        "IMMICH_VERSION=v3  # xx\nDB=\n",
        "DB=changé\n# IMMICH_VERSION=bad\nIMMICH_VERSION=v3\n",
    ] {
        assert_eq!(
            version_line(env, "v4.0.1").unwrap().0,
            env.replace("v3", "v4.0.1")
        );
    }
    for env in [
        "",
        "IMMICH_VERSION=${OTHER}",
        "IMMICH_VERSION=v3\nIMMICH_VERSION=v3",
        "A='long\nIMMICH_VERSION=v3\nline'",
        "B=\"long\nIMMICH_VERSION=v3\nline\"",
        "IMMICH_VERSION=v3\nC=${IMMICH_VERSION}",
        "A=hello\\\nIMMICH_VERSION=v3",
        "IMMICH_VERSION=v3; echo BAD",
        "IMMICH_VERSION=v3\nIMMICH_VERSION: v3",
    ] {
        assert!(version_line(env, "v4.0.1").is_err(), "{env:?}");
    }
}

#[test]
fn refuse_unready_or_ambiguous_immich_without_disclosing_secrets() {
    let (source, model) = official("-cuda");
    let files = [source];
    let env = Some("IMMICH_VERSION=v3\nDB_PASSWORD=hidden");
    for tag in [
        "v3.2.0",
        "v4",
        "v5.0.0",
        "v4.0.0-beta.1",
        "v4.0.0-cuda",
        "4.0.0+build",
        "release",
    ] {
        assert!(plan(&files, env, &model, "photos", tag).is_err());
    }
    for bad in [
        None,
        Some("IMMICH_VERSION=hidden"),
        Some("DB_PASSWORD=hidden"),
    ] {
        let err = plan(&files, bad, &model, "photos", "v4.0.0").err().unwrap();
        assert!(!err.to_string().contains("hidden"));
    }
    for (field, image) in [
        (
            "database",
            "ghcr.io/immich-app/postgres:14-vectorchord0.3.1",
        ),
        (
            "model",
            "ghcr.io/immich-app/immich-machine-learning:v3-cuda@sha256:abc",
        ),
        (
            "model",
            "ghcr.io/immich-app/immich-machine-learning:v3-special",
        ),
        ("photos", "ghcr.io/immich-app/immich-server:v2.1.0"),
        ("model", "mirror.example/immich-machine-learning:v3-cuda"),
    ] {
        let mut bad = model.clone();
        bad["services"][field]["image"] = json!(image);
        assert!(
            plan(&files, env, &bad, "photos", "v4.0.1").is_err(),
            "{image}"
        );
    }
}

#[test]
fn literal_immich_images_with_comments_and_anchors_elsewhere() {
    let input = format!(
        "# français\r\nx-env: &env\r\n  VILLE: Lyon\r\nservices:\r\n  photos:\r\n    image: '{SERVER}:v3'   # garder\r\n    environment: *env\r\n  model: {{image: \"{ML}:v3-openvino\"}}\r\n"
    );
    let (_, model) = official("-openvino");
    let result = plan(
        std::slice::from_ref(&input),
        None,
        &model,
        "photos",
        "v4.0.1",
    )
    .unwrap();
    assert_eq!(result.contents[0], input.replace(":v3", ":v4.0.1"));
    assert!(result.dotenv.is_none());
}

#[test]
fn targeted_tag_with_registry_port_and_same_image_in_multiple_services() {
    let input = "services:\n  one:\n    image: localhost:5000/app:v1.0.0\n  two:\n    image: \"localhost:5000/app:v1.0.0\" # note\n";
    let overrides = "services: {two: {restart: always}}";
    let model = json!({"services":{"one":{"image":"localhost:5000/app:v1.0.0"},"two":{"image":"localhost:5000/app:v1.0.0"}}});
    let result = plan(
        &[input.into(), overrides.into()],
        None,
        &model,
        "two",
        "v2.0.1-alpine",
    )
    .unwrap();
    assert_eq!(
        result.contents[0],
        input.replace("v1.0.0\"", "v2.0.1-alpine\"")
    );
    assert_eq!(result.contents[1], overrides);
    assert!(!result.immich);
    assert_eq!(result.images.len(), 1);
    assert_eq!(result.images["two"], "localhost:5000/app:v2.0.1-alpine");
}

#[test]
fn reject_ambiguous_edits_unsafe_targets_and_database_upgrades() {
    let model = json!({"services":{"web":{"image":"web:1"}}});
    for input in [
        "x-image: &image web:1\nservices: {web: {image: *image}}",
        "services: {web: {image: &image web:1}, two: {image: *image}}",
        "services: {web: {image: 'web:${VERSION}'}}",
        "services: {web: {image: web:1, image: web:1}}",
        "services: {web: {image: other:1}}",
    ] {
        assert!(plan(&[input.into()], None, &model, "web", "2").is_err());
    }
    let input = "services: {web: {image: web:1}}";
    assert!(plan(&[input.into(), input.into()], None, &model, "web", "2").is_err());
    for tag in [
        "1",
        "latest",
        "sh -c 2",
        "myhost/2",
        "h:2",
        "@sha256:abc",
        "\n2",
        "-2",
        "v2;true",
    ] {
        assert!(plan(&[input.into()], None, &model, "web", tag).is_err());
    }
    for image in [
        "postgres:15",
        "docker.io/valkey/valkey:9",
        "my/mariadb:latest",
        "mysql:5.7",
        "ghcr.io/immich-app/postgres:latest",
    ] {
        let model = json!({"services":{"db":{"image":image}}});
        assert!(
            plan(
                &[format!("services: {{db: {{image: {image}}}}}")],
                None,
                &model,
                "db",
                "19"
            )
            .is_err()
        );
    }
}

#[test]
fn patch_upgrade_can_combine_an_env_reference_with_a_literal_in_a_second_file() {
    let source = format!("services:\n  photos:\n    image: {SERVER}:$IMMICH_VERSION\n");
    let accelerator = format!("services:\n  model:\n    image: {ML}:v4.0.0-openvino # v4.0.0\n");
    let env = "DB_PASSWORD='v4.0.0'\nIMMICH_VERSION=v4.0.0";
    let resolved = json!({"services":{
        "photos":{"image": format!("{SERVER}:v4.0.0")},
        "model":{"image":format!("{ML}:v4.0.0-openvino")},
    }});
    let result = plan(
        &[source.clone(), accelerator.clone()],
        Some(env),
        &resolved,
        "photos",
        "v4.0.1",
    )
    .unwrap();
    assert_eq!(result.contents[0], source);
    assert_eq!(
        result.contents[1],
        accelerator.replacen("v4.0.0", "v4.0.1", 1)
    );
    assert_eq!(
        result.dotenv.as_deref(),
        Some("DB_PASSWORD='v4.0.0'\nIMMICH_VERSION=v4.0.1")
    );
}
