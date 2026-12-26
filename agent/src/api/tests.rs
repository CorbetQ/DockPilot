use super::*;
use std::os::unix::fs::PermissionsExt;
use wire::Endpoint;

#[test]
fn no_public_listener_or_privileged_port() {
    for name in [
        "[::]:9443",
        "0.0.0.0:9443",
        "198.51.100.91:9443",
        "[::ffff:127.0.0.1]:9443",
        "10.0.0.1:22",
        "1.2.3.4:443",
    ] {
        assert!(address(name).is_err(), "{name}");
    }
    for name in [
        "127.0.0.1:9443",
        "192.168.10.11:9443",
        "100.65.1.2:9443",
        "[fd12::1]:9443",
    ] {
        assert!(address(name).is_ok(), "{name}");
    }
}

#[test]
fn https_pin_password_rotation_read_scope_and_revocation() -> Result<()> {
    let state = tempfile::tempdir()?;
    let dir = state.path();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    let password = init(dir)?;
    assert!(init(dir).is_err());
    let auth = Mutex::new(Auth::load(dir)?);
    let tls = Arc::new(tls_config(dir)?);
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let endpoint = listener.local_addr()?;
    let server =
        |client: &Endpoint, path: &str, token: Option<&str>, body: &Value| -> Result<Reply> {
            std::thread::scope(|s| {
                let t = s.spawn(|| -> Result<()> {
                    let (stream, _) = listener.accept()?;
                    wire::serve(stream, ServerConnection::new(tls.clone())?, |r| {
                        dispatch(&auth, r, |q| {
                            assert_eq!(q.op, "live");
                            Ok(br#"{"value":{"cpu":17}}"#.to_vec())
                        })
                    })
                });
                let ret = client.post(path, token, &serde_json::to_vec(body)?);
                let accepted = t.join().unwrap();
                if ret.is_ok() {
                    accepted?;
                }
                ret
            })
        };
    let client = Endpoint::new(endpoint, &wire::fingerprint(&identity(dir, "cert.der")?))?;
    let bad = Endpoint::new(endpoint, &"00".repeat(32))?;
    let login = json!({"user":"admin","password":password.as_str()});
    assert!(server(&bad, "/v1/login", None, &login).is_err());
    assert_eq!(server(&client, "/v1/login", None, &login)?.0, 409);
    let read = json!({"op":"live","payload":{}});
    assert_eq!(server(&client, "/v1/read", None, &read)?.0, 401);
    let new = "fixture de changement unique";
    let mut change = login.clone();
    change["new_password"] = json!(new);
    assert_eq!(server(&client, "/v1/password", None, &change)?.0, 200);
    assert_eq!(server(&client, "/v1/login", None, &login)?.0, 401);
    let (status, response) = server(
        &client,
        "/v1/login",
        None,
        &json!({"user":"admin","password":new}),
    )?;
    assert_eq!(status, 200);
    let v: Value = serde_json::from_slice(&response)?;
    let token = Some(v["token"].as_str().unwrap());
    for op in [
        "collector",
        "sshRootSet",
        "terminalOpen",
        "logs",
        "action",
        "composeApply",
        "recovery",
        "apiInstall",
        "updateContainer",
        "operations",
        "files",
        "unknown",
    ] {
        let q = json!({"op":op,"payload":{"action":"install","role":"admin"}});
        assert_eq!(server(&client, "/v1/read", token, &q)?.0, 403, "{op}");
    }
    assert_eq!(server(&client, "/v1/read", token, &read)?.0, 200);
    assert_eq!(server(&client, "/v1/logout", token, &json!({}))?.0, 200);
    assert_eq!(server(&client, "/v1/read", token, &read)?.0, 401);
    Ok(())
}

#[test]
fn installer_dry_run_and_rollback() {
    // SAFETY: geteuid has no preconditions. Never exercise fixtures as root.
    if unsafe { libc::geteuid() } != 0 {
        assert!(
            std::process::Command::new("sh")
                .arg("src/api/setup/test.sh")
                .status()
                .unwrap()
                .success()
        );
    }
}
