use super::*;
use russh::{
    keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
    server,
};
use std::sync::atomic::AtomicUsize;
use tokio::net::TcpListener;

#[test]
fn profile_excludes_credentials_and_cannot_overwrite_changed_key() {
    fn check_send_sync<T: Send + Sync>() {}
    check_send_sync::<Remote>();
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("servers.json");
    let config = json!({"host":"192.168.10.2","port":2222,"user":"root","password":"private","keyPath":"secret"});
    let profile = || serde_json::from_value(config.clone()).unwrap();
    remember(&path, profile(), "SHA256:one", None).unwrap();
    assert!(remember(&path, profile(), "SHA256:two", None).is_err());
    let saved = fs::read_to_string(path).unwrap();
    assert!(!saved.contains("private") && !saved.contains("secret"));
    assert!(saved.contains("SHA256:one"));
    assert!(checked_dir(".dockpilot-123456789012").is_ok());
    assert!(checked_dir(".dockpilot-12345678901;").is_err());
    assert!(checked_dir("../.dockpilot-123456789012").is_err());
}

#[derive(Default, Clone)]
struct Mock {
    password_seen: Arc<AtomicBool>,
    cleaned: Arc<AtomicBool>,
    elevated: Arc<AtomicUsize>,
}

async fn mock_sudo(channel: &mut Channel<server::Msg>, command: &str) -> Result<()> {
    ensure!(command.contains("/usr/bin/sudo -k"), "missing sudo");
    ensure!(!command.contains("fixture-password"), "leaked password");
    if !command.contains("nopass") {
        channel.extended_data_bytes(1, "[DockPilot-").await?;
        channel.extended_data_bytes(1, "sudo]").await?;
        let mut line = Vec::new();
        while let Some(ChannelMsg::Data { data }) = channel.wait().await {
            line.extend_from_slice(&data);
            if line.ends_with(b"\n") {
                break;
            }
        }
        ensure!(line == b"fixture-password\n", "expected one password");
        if command.contains("denied") {
            // Even a server reflecting the secret must not leak it into an error.
            channel
                .extended_data_bytes(1, "fixture-password\n[DockPilot-sudo]")
                .await?;
            return Ok(());
        }
    }
    channel.data_bytes("\x1eDockPilot-").await?;
    channel.data_bytes("root\x1f").await?;
    let mut body = Vec::new();
    while let Some(ChannelMsg::Data { data }) = channel.wait().await {
        body.extend_from_slice(&data);
    }
    ensure!(body == b"DP\nrequest", "bad payload");
    channel.data_bytes("done").await?;
    channel.exit_status(0).await?;
    Ok(())
}
impl server::Handler for Mock {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        self.password_seen.store(true, Ordering::SeqCst);
        Ok(if user == "foo" && password == "dummy" {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        mut channel: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        let cleanup = self.cleaned.clone();
        let elevated = self.elevated.clone();
        tokio::spawn(async move {
            let mut input = vec![];
            let mut command = String::new();
            while let Some(msg) = channel.wait().await {
                match msg {
                    ChannelMsg::Exec { command: bytes, .. } => {
                        command = String::from_utf8(bytes).unwrap();
                        if command.contains("mock-sudo") {
                            elevated.fetch_add(1, Ordering::SeqCst);
                            let _ = mock_sudo(&mut channel, &command).await;
                            let _ = channel.close().await;
                            return;
                        }
                        if command == GUARD {
                            channel
                                .data_bytes(".dockpilot-abcdefghij12\n")
                                .await
                                .unwrap();
                        }
                    }
                    ChannelMsg::Data { data } => {
                        if command.contains("exec -it ") {
                            let _ = channel.data_bytes(data).await;
                        } else {
                            input.extend_from_slice(&data);
                        }
                    }
                    ChannelMsg::Eof => break,
                    ChannelMsg::Close => return,
                    _ => {}
                }
            }
            let mut code = 0;
            if command.ends_with("uname -m") {
                channel.data_bytes("x86_64\n").await.unwrap();
            } else if command == GUARD {
                cleanup.store(true, Ordering::SeqCst);
            } else if command.starts_with("set -euC") {
                #[cfg(not(windows))]
                assert_eq!(input.len(), 3 * MIB);
                #[cfg(windows)]
                crate::integrity::verify("x86_64", &input).unwrap();
            } else if command == "exec /usr/bin/sudo -n -- /usr/local/sbin/dockpilot-observer" {
                let req: Value = serde_json::from_slice(&input).unwrap();
                let result = if req["op"] == "observerHello" {
                    json!({"role":"observer","protocol":1})
                } else {
                    req
                };
                channel
                    .data_bytes(json!({"value":result}).to_string())
                    .await
                    .unwrap();
            } else if command.ends_with("/agent") {
                let request: Value = serde_json::from_slice(&input).unwrap();
                channel
                    .data_bytes(json!({"value":request}).to_string())
                    .await
                    .unwrap();
            } else if command.contains("dockpilot '/partial'") {
                channel.data_bytes("partial contents").await.unwrap();
                code = 1;
            } else if command.contains("dockpilot '/file'") {
                channel.data_bytes(vec![0, 255, 1]).await.unwrap();
            }
            let _ = channel.exit_status(code).await;
            let _ = channel.eof().await;
            let _ = channel.close().await;
        });
        Ok(())
    }
}

async fn mock_server() -> Result<(Value, Mock)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let args =
        json!({"host":"127.0.0.1","port":port,"user":"foo","method":"password","password":"dummy"});
    let state = Mock::default();
    let original = state.clone();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let handler = state.clone();
            tokio::spawn(async move {
                // In-process fixture only. No shell is ever spawned.
                let key = PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]));
                let mut conf = server::Config::default();
                conf.keys = vec![key];
                conf.auth_rejection_time = Duration::ZERO;
                if let Ok(session) = server::run_stream(Arc::new(conf), socket, handler).await {
                    let _ = session.await;
                }
            });
        }
    });
    Ok((args, original))
}

#[tokio::test]
async fn sudo_waits_for_prompt_and_stops_after_rejection() -> Result<()> {
    let (mut args, state) = mock_server().await?;
    let temp = tempfile::tempdir()?;
    let profile = temp.path().join("servers.json");
    args["elevation"] = json!("sudo");
    args["elevationPassword"] = json!("fixture-password");
    let session = login(args, |_| true, &profile).await?;
    let call = |cmd| run(&session, cmd, b"request".to_vec(), 32, 3);
    assert_eq!(call("mock-sudo authorized").await?, b"done");
    assert_eq!(call("mock-sudo nopass").await?, b"done");
    let (a, b) = tokio::join!(call("mock-sudo denied"), call("mock-sudo denied"));
    for result in [a, b] {
        let message = result.unwrap_err().to_string();
        assert!(message.contains("refusé") && !message.contains("fixture-password"));
    }
    assert!(session.rejected());
    assert_eq!(state.elevated.load(Ordering::SeqCst), 3);
    assert!(!fs::read_to_string(profile)?.contains("fixture-password"));
    Ok(())
}

#[test]
fn validate_elevation_input() {
    for settings in [
        json!({"elevation":"su"}),
        json!({"elevation":"sudo","elevationPassword":"pwd\ncmd"}),
        json!({"elevation":"su","elevationPassword":"pwd\0cmd"}),
        json!({"elevation":"invalid"}),
        json!({"elevation":1}),
    ] {
        assert!(Elevation::take(&mut settings.clone()).is_err());
    }
    assert!(matches!(
        Elevation::take(&mut json!({"elevation":"sudo"})),
        Ok(Some(Elevation::Sudo(_)))
    ));
}

#[tokio::test]
async fn local_ssh_lifecycle() -> Result<()> {
    let (args, original) = mock_server().await?;
    let temp = tempfile::tempdir()?;
    let settings_path = temp.path().join("servers.json");
    let rejected = login(args.clone(), |_| false, &settings_path).await;
    assert!(rejected.is_err());
    assert!(!original.password_seen.load(Ordering::SeqCst));
    let mut invalid = args.clone();
    invalid["password"] = json!("bad");
    assert!(login(invalid, |_| true, &settings_path).await.is_err());
    assert!(!settings_path.exists());
    let session = login(args, |fp| fp.starts_with("SHA256:"), &settings_path).await?;
    #[cfg(not(windows))]
    let payload = vec![41; 3 * MIB];
    #[cfg(windows)]
    let payload = crate::integrity::fixture("x86_64")?;
    fs::write(temp.path().join("dockpilot-agent-x86_64"), payload)?;
    let remote = deploy(session, temp.path()).await?;
    assert!(remote.fingerprint().starts_with("SHA256:"));
    let emit: Emit = Arc::new(|_| {});
    let (a, b) = tokio::join!(
        remote.call("live", json!({}), emit.clone()),
        remote.call("inventory", json!({"n":1}), emit.clone())
    );
    assert_eq!(a?["op"], "live");
    assert_eq!(b?["payload"]["n"], 1);
    let id = "abcdefabcdef";
    for (op, payload) in [
        ("checkUpdates", json!({"ids":[id]})),
        ("sshRootStatus", json!({})),
        (
            "sshRootSet",
            json!({"enabled":false,"revision":"test","confirm":"RESTORE"}),
        ),
        (
            "updateContainer",
            json!({"id":id,"current":"before","target":"after","confirm":id}),
        ),
    ] {
        let req = remote.call(op, payload.clone(), emit.clone()).await?;
        assert_eq!(req, json!({"op":op,"payload":payload,"initialUser":"foo"}));
    }
    let dest = temp.path().join("download");
    let fetch = |path: &str| json!({"id":id,"path":path,"destination":dest});
    fs::write(&dest, "preserved")?;
    assert!(
        remote
            .call("download", fetch("/partial"), emit.clone())
            .await
            .is_err()
    );
    assert_eq!(fs::read(&dest)?, b"preserved");
    remote
        .call("download", fetch("/file"), emit.clone())
        .await?;
    assert_eq!(fs::read(&dest)?, vec![0, 255, 1]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    remote
        .call(
            "terminalOpen",
            json!({"id":id,"cols":80,"rows":24}),
            Arc::new(move |data| {
                let _ = tx.send(data);
            }),
        )
        .await?;
    remote
        .call("terminalWrite", json!({"data":"hello\n"}), emit)
        .await?;
    assert_eq!(
        timeout(Duration::from_secs(2), rx.recv()).await?,
        Some(Some(b"hello\n".to_vec()))
    );
    remote.close().await;
    assert!(remote.is_closed() && original.cleaned.load(Ordering::SeqCst));
    Ok(())
}

// Optional Linux smoke test for a disposable Debian container on loopback.
// Its sshd has users fixture (sudo), nopass (sudo NOPASSWD); /usr/bin/docker
// points at /bin/true. Supply their shared temporary SSH password and the separate
// root password on stdin. The fixture never needs a Docker socket.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "Requires a disposable SSH server on DOCKPILOT_FIXTURE_PORT"]
async fn elevated_openssh_fixture() -> Result<()> {
    let port = std::env::var("DOCKPILOT_FIXTURE_PORT")?.parse::<u16>()?;
    let mut password = String::new();
    let mut root = String::new();
    std::io::stdin().read_line(&mut password)?;
    std::io::stdin().read_line(&mut root)?;
    let (password, root) = (password.trim_end(), root.trim_end());
    ensure!(
        !password.is_empty() && !root.is_empty(),
        "Missing fixture input"
    );
    let temp = tempfile::tempdir()?;
    let profile = temp.path().join("servers.json");
    fs::copy(
        "/bin/cat",
        temp.path()
            .join(format!("dockpilot-agent-{}", std::env::consts::ARCH)),
    )?;
    for (user, method, secret) in [
        ("fixture", "sudo", password),
        ("nopass", "sudo", ""),
        ("nopass", "sudo", password),
        ("fixture", "su", root),
    ] {
        eprintln!("Testing {method} for {user}");
        let args = json!({"host":"127.0.0.1","port":port,"user":user,
            "method":"password","password":password,"elevation":method,"elevationPassword":secret});
        let ssh = login(args, |_| true, &profile).await?;
        let root_check = run(&ssh, "id -u && pwd", vec![], 100, 10).await?;
        ensure!(root_check == b"0\n/root\n", "Unexpected identity or home");
        let remote = deploy(ssh, temp.path()).await?;
        let body: Vec<u8> = (0..=255).cycle().take(MIB + 57).collect();
        let (a, b) = tokio::join!(
            run(&remote.ssh, &remote.agent, body.clone(), body.len(), 30),
            run(&remote.ssh, "printf hello", vec![], 32, 15),
        );
        ensure!(a? == body && b? == b"hello", "Corrupt concurrent transfer");
        let mut term = remote
            .ssh
            .open(
                "IFS= read -r line && printf '%s' \"$line\"",
                Input::Terminal(80, 24),
            )
            .await?;
        term.data_bytes("hello\n").await?;
        let mut output = vec![];
        while let Some(msg) = term.wait().await {
            if let ChannelMsg::Data { data } = msg {
                output.extend_from_slice(&data);
            }
        }
        ensure!(output == b"hello", "Unexpected terminal output");
        remote.close().await;
    }
    let raw = fs::read_to_string(profile)?;
    ensure!(
        !raw.contains(root) && !raw.contains(password),
        "Secret in saved profile"
    );
    Ok(())
}

#[tokio::test]
async fn saved_credentials_require_both_pins_before_authentication() -> Result<()> {
    let (mut args, state) = mock_server().await?;
    let temp = tempfile::tempdir()?;
    let profile = temp.path().join("servers.json");
    args["pin"] = json!("SHA256:missing");
    assert!(
        login(
            args.clone(),
            |_| panic!("unexpected trust prompt"),
            &profile
        )
        .await
        .is_err()
    );
    assert!(!state.password_seen.load(Ordering::SeqCst));
    let mut ordinary = args.clone();
    ordinary.as_object_mut().unwrap().remove("pin");
    let session = login(ordinary, |_| true, &profile).await?;
    state.password_seen.store(false, Ordering::SeqCst);
    assert!(
        login(
            args.clone(),
            |_| panic!("unexpected trust prompt"),
            &profile
        )
        .await
        .is_err()
    );
    assert!(!state.password_seen.load(Ordering::SeqCst));
    args["pin"] = json!(session.fingerprint);
    login(args, |_| panic!("unexpected trust prompt"), &profile).await?;
    assert!(state.password_seen.load(Ordering::SeqCst));
    Ok(())
}

#[test]
fn profiles_upgraded_from_last_login_are_scoped_and_rotation_preserves_other_hosts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("servers.json");
    fs::write(
        &file,
        serde_json::to_vec(
            &json!({"trusted":{"[192.0.2.1]:22":"SHA256:one"},"last":{"host":"192.0.2.1","port":22,"user":"one"}}),
        )?,
    )?;
    let other = || {
        serde_json::from_value(json!({"host":"192.0.2.2","port":22,"user":"two","name":"Second"}))
            .unwrap()
    };
    remember(&file, other(), "SHA256:two", None)?;
    assert_eq!(settings(&file)?.profiles.len(), 2);
    assert!(remember(&file, other(), "SHA256:new", Some("SHA256:stale")).is_err());
    remember(&file, other(), "SHA256:new", Some("SHA256:two"))?;
    let s = settings(&file)?;
    assert_eq!(s.profiles.len(), 2);
    assert_eq!(s.last.unwrap().name, "Second");
    assert_eq!(s.trusted["[192.0.2.1]:22"], "SHA256:one");
    assert_eq!(s.trusted["[192.0.2.2]:22"], "SHA256:new");
    Ok(())
}

#[tokio::test]
async fn reassociation_requires_the_new_pin_before_password_auth_and_rejects_old_vault()
-> Result<()> {
    let (mut args, state) = mock_server().await?;
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("servers.json");
    let actual = login(args.clone(), |_| true, &file).await?.fingerprint;
    let profile = settings(&file)?.last.unwrap();
    remember(&file, profile, "SHA256:retired", Some(&actual))?;
    state.password_seen.store(false, Ordering::SeqCst);
    args["rotation"] = json!({"old":"SHA256:retired","new":"SHA256:wrong"});
    assert!(
        login(
            args.clone(),
            |_| panic!("No trust-on-first-use during rotation"),
            &file
        )
        .await
        .is_err()
    );
    assert!(!state.password_seen.load(Ordering::SeqCst));
    args["rotation"]["new"] = json!(actual);
    login(
        args.clone(),
        |_| panic!("No trust-on-first-use during rotation"),
        &file,
    )
    .await?;
    assert!(state.password_seen.load(Ordering::SeqCst));
    state.password_seen.store(false, Ordering::SeqCst);
    args.as_object_mut().unwrap().remove("rotation");
    args["pin"] = json!("SHA256:retired");
    assert!(
        login(args, |_| panic!("No trust-on-first-use with vault"), &file)
            .await
            .is_err()
    );
    assert!(!state.password_seen.load(Ordering::SeqCst));
    Ok(())
}

#[tokio::test]
async fn observer_connects_without_an_upload_and_rejects_admin_requests() -> Result<()> {
    let (mut args, state) = mock_server().await?;
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("servers.json");
    args["access"] = json!("Observe");
    let ssh = login(args, |_| true, &file).await?;
    let remote = deploy(ssh, temp.path()).await?;
    assert!(remote.is_observer());
    assert!(remote.guard.lock().await.is_none());
    let emit: Emit = Arc::new(|_| {});
    let result = remote.call("live", json!({}), emit.clone()).await?;
    assert_eq!(result["op"], "live");
    assert_eq!(result["initialUser"], "foo");
    for op in ["config", "terminalOpen", "updateContainer", "operations"] {
        assert!(remote.call(op, Value::Null, emit.clone()).await.is_err());
    }
    assert_eq!(state.elevated.load(Ordering::SeqCst), 0);
    remote.close().await;
    Ok(())
}

#[test]
fn older_and_removed_logins_still_support_verified_rotation() {
    let conf: Settings = serde_json::from_value(json!({
        "trusted":{"[192.0.2.1]:22":"SHA256:one","[2001:db8::8]:2222":"SHA256:two"},
        "last":{"host":"192.0.2.1","port":22,"user":"owner"}
    }))
    .unwrap();
    let list = list_profiles(conf);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["user"], "owner");
    assert_eq!(list[1]["trustOnly"], true);
    assert_eq!(list[1]["host"], "2001:db8::8");
    assert_eq!(list[1]["trusted"], "SHA256:two");
}
