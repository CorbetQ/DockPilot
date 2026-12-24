use super::*;
use russh::{
    keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
    server,
};
use tokio::net::TcpListener;

#[test]
fn profile_excludes_credentials_and_cannot_overwrite_changed_key() {
    fn check_send_sync<T: Send + Sync>() {}
    check_send_sync::<Remote>();
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("servers.json");
    let config = json!({"host":"192.168.10.2","port":2222,"user":"root","password":"private","keyPath":"secret"});
    let profile = || serde_json::from_value(config.clone()).unwrap();
    remember(&path, profile(), "SHA256:one").unwrap();
    assert!(remember(&path, profile(), "SHA256:two").is_err());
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
        tokio::spawn(async move {
            let mut input = vec![];
            let mut command = String::new();
            while let Some(msg) = channel.wait().await {
                match msg {
                    ChannelMsg::Exec { command: bytes, .. } => {
                        command = String::from_utf8(bytes).unwrap();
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
                assert_eq!(input.len(), 3 * MIB);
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

#[tokio::test]
async fn local_ssh_lifecycle() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let temp = tempfile::tempdir()?;
    let settings_path = temp.path().join("servers.json");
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
    let rejected = login(args.clone(), |_| false, &settings_path).await;
    assert!(rejected.is_err());
    assert!(!original.password_seen.load(Ordering::SeqCst));
    let mut invalid = args.clone();
    invalid["password"] = json!("bad");
    assert!(login(invalid, |_| true, &settings_path).await.is_err());
    assert!(!settings_path.exists());
    let session = login(args, |fp| fp.starts_with("SHA256:"), &settings_path).await?;
    fs::write(
        temp.path().join("dockpilot-agent-x86_64"),
        vec![41; 3 * MIB],
    )?;
    let remote = deploy(session, temp.path()).await?;
    let emit: Emit = Arc::new(|_| {});
    let (a, b) = tokio::join!(
        remote.call("live", json!({}), emit.clone()),
        remote.call("inventory", json!({"n":1}), emit.clone())
    );
    assert_eq!(a?["op"], "live");
    assert_eq!(b?["payload"]["n"], 1);
    let id = "abcdefabcdef";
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
