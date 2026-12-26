mod api;
mod docker;
mod guard;
mod monitor;
mod observe;
mod ssh_root;
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::io::{self, Read};

fn dispatch() -> Result<Value> {
    let mut buffer = Vec::new();
    io::stdin()
        .take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut buffer)?;
    ensure!(
        buffer.len() <= 16 * 1024 * 1024,
        "Requête trop volumineuse."
    );
    let input: Value = serde_json::from_slice(&buffer)?;
    let op = input["op"].as_str().unwrap_or_default();
    let payload = &input["payload"];
    if std::env::args().nth(1).as_deref() == Some("--api-observe") {
        ensure!(dockpilot_api::allows(op, payload), "Requête API interdite.");
        return observe::handle(op, payload);
    }
    if std::env::args().nth(1).as_deref() == Some("--observe") {
        return observe::handle(op, payload);
    }
    if op == "updateContainer"
        || (op == "composeMigrate" && payload["action"] == "apply")
        || (op == "composeApply" && payload["action"] == "update")
    {
        // This is a one-request SSH process. A network drop during the
        // cold copy must not bypass the guard that resumes the services.
        // SAFETY: SIG_IGN installs no user callback or shared state.
        let previous = unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) };
        ensure!(
            previous != libc::SIG_ERR,
            "Protection de la session SSH indisponible."
        );
    }
    guard::track(&input, op, payload, || match op {
        "apiInstall" => api::provision(payload),
        "operations" => guard::handle(payload),
        "incidents" => guard::incidents(),
        "sshRootStatus" | "sshRootSet" => ssh_root::handle(op, payload),
        // Keep host alerts available even if Docker is unavailable, and vice versa.
        "alertSnapshot" => Ok(json!({
            "live":monitor::alert_sample(payload).ok(),
            "incidents":guard::incidents().ok(),
            "inventory":docker::service_states().ok()
        })),
        "live" | "history" | "collector" => monitor::handle(op, payload),
        _ => docker::handle(op, payload),
    })
}
fn main() -> Result<()> {
    if let Some(cmd) = std::env::args().nth(1)
        && cmd.starts_with("api-")
    {
        return api::cli(&cmd);
    }
    if std::env::args().nth(1).as_deref() == Some("watch") {
        return guard::tick();
    }
    if std::env::args().nth(1).as_deref() == Some("collect") {
        return monitor::collect();
    }
    let result = match dispatch() {
        Ok(value) => json!({"value":value}),
        Err(e) => json!({"error":e.to_string()}),
    };
    serde_json::to_writer(io::stdout().lock(), &result)?;
    Ok(())
}
