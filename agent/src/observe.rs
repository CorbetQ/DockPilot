//! Entry point for the administrator-installed, fixed SSH observer command.
//! Intentionally independent of the ordinary dispatcher. A request cannot choose
//! this role or switch back to the full dispatcher with a payload field.
use crate::{docker, guard, monitor};
use anyhow::{Result, bail};
use serde_json::{Value, json};

pub(super) fn handle(op: &str, payload: &Value) -> Result<Value> {
    match op {
        "observerHello" => Ok(json!({"role":"observer","protocol":1})),
        "storage" => docker::handle(op, &Value::Null),
        "inventory" => {
            let mut inv = docker::handle(op, &Value::Null)?;
            // Compose paths and mount layout are administrative information.
            if let Some(items) = inv["containers"].as_array_mut() {
                for item in items {
                    if let Some(container) = item.as_object_mut() {
                        container.remove("mounts");
                    }
                }
            }
            if let Some(groups) = inv["projects"].as_array_mut() {
                for project in groups {
                    project["files"] = json!([]);
                }
            }
            Ok(inv)
        }
        "incidents" => guard::incidents(),
        "live" | "history" => monitor::handle(op, payload),
        "collector" if payload["action"] == "status" => {
            monitor::handle(op, &json!({"action":"status"}))
        }
        "checkUpdates" => docker::handle(op, &json!({"ids":payload["ids"]})),
        "alertSnapshot" => Ok(json!({
            "live":monitor::alert_sample(payload).ok(),
            "inventory":docker::service_states().ok(),
            "incidents":guard::incidents().ok()
        })),
        _ => bail!("Accès en lecture seule. Reconnectez-vous avec un compte administrateur."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn read_only_profile_cannot_change_role_even_with_admin_payload() {
        assert_eq!(
            handle("observerHello", &Value::Null).unwrap()["role"],
            "observer"
        );
        for op in [
            "action",
            "config",
            "recreate",
            "sshRootSet",
            "terminalOpen",
            "files",
            "logs",
            "download",
            "collector",
            "composeRead",
            "composeApply",
            "composeMigrate",
            "updateContainer",
            "operations",
            "recovery",
            "unknown",
        ] {
            let p = json!({"role":"admin","op":"live","action":"install","enabled":true});
            assert!(
                handle(op, &p)
                    .unwrap_err()
                    .to_string()
                    .contains("lecture seule"),
                "{op}"
            );
        }
    }
}
