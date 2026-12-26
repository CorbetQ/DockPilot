//! Exercise the real child process over the same duplex Unix socket handed
//! to stdin and stdout by the Accept=yes unit. No Docker or systemd needed.
use serde_json::{Value, json};
use std::io::Read;
use std::net::Shutdown;
use std::os::{fd::OwnedFd, unix::net::UnixStream};
use std::process::Command;
use std::time::Duration;

fn request(body: Value) -> Value {
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_dockpilot-agent"))
        .arg("--api-observe")
        .stdin(OwnedFd::from(server.try_clone().unwrap()))
        .stdout(OwnedFd::from(server))
        .spawn()
        .unwrap();
    serde_json::to_writer(&client, &body).unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    let mut bytes = Vec::new();
    client.read_to_end(&mut bytes).unwrap();
    assert!(child.wait().unwrap().success());
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn socket_reports_real_host_measurement() {
    let result = request(json!({"op":"live","payload":{"hostOnly":true}}));
    assert!(
        result["value"]["time"].is_number() && result["value"]["ramTotal"].is_number(),
        "{:?}",
        result["error"]
    );
}
#[test]
fn socket_cannot_be_switched_to_the_admin_dispatcher() {
    for op in [
        "observerHello",
        "terminalOpen",
        "config",
        "collector",
        "apiInstall",
        "composeApply",
        "recovery",
        "sshRootSet",
    ] {
        let v = request(json!({"op":op,"role":"admin","payload":{"action":"unknown","op":"live"}}));
        assert_eq!(v["error"], "Requête API interdite.");
        assert!(v.get("value").is_none());
    }
}
