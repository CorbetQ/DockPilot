//! All writable paths and optional OpenSSH host keys live in a temporary
//! directory. No test starts, modifies, or reloads a real SSH server.
use super::*;
use std::cell::Cell;
use std::os::unix::fs::symlink;
use std::process::{Command, Stdio};

fn peer() -> Peer {
    Peer {
        source: "192.0.2.9".parse().unwrap(),
        local: "192.0.2.10".parse().unwrap(),
        port: 22,
        standard: true,
    }
}

fn temp() -> Result<(tempfile::TempDir, Config)> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        dir: dir.path().canonicalize()?,
        owner: dir.path().metadata()?.uid(),
    };
    fs::create_dir(config.snippets())?;
    fs::write(
        config.dir.join("sshd_config"),
        format!(
            "Include {}/*.conf\nPermitRootLogin no\n",
            config.snippets().display()
        ),
    )?;
    Ok((dir, config))
}

fn status(c: &Config, h: &impl Host) -> Result<Value> {
    manage(c, h, peer(), "sshRootStatus", &json!({}))
}

fn request(s: &Value, enabled: bool) -> Value {
    json!({"enabled":enabled,"revision":s["revision"],"confirm":if enabled {"ENABLE ROOT"} else {"RESTORE"}})
}

fn apply(c: &Config, h: &impl Host, s: &Value, enabled: bool) -> Result<Value> {
    manage(c, h, peer(), "sshRootSet", &request(s, enabled))
}

struct Fixture<'a> {
    config: &'a Config,
    password: bool,
    auth: &'static str,
    fail: Cell<&'static str>,
    reloads: Cell<usize>,
    lease: Cell<Option<u64>>,
}
impl<'a> Fixture<'a> {
    fn new(config: &'a Config) -> Self {
        Self {
            config,
            password: true,
            auth: "any",
            fail: Cell::new(""),
            reloads: Cell::new(0),
            lease: Cell::new(None),
        }
    }
}

impl Host for Fixture<'_> {
    fn account(&self) -> &str {
        "nobody"
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.fail.get() != "validation" || !self.config.path().exists(),
            "invalid"
        );
        Ok(())
    }
    fn effective(&self, user: Option<&str>, peer: Peer) -> Result<Policy> {
        let rule = self.config.rule()?;
        let root = rule.filter(|r| {
            r.source == peer.source
                && user == Some("root")
                && (r.lease.is_none() || r.lease == self.lease.get())
        });
        let mode = root.map_or("no", |rule| rule.mode);
        let pass = if self.password { "yes" } else { "no" };
        let mut policy = format!(
            "permitrootlogin {mode}\npasswordauthentication {pass}\npubkeyauthentication yes\nauthenticationmethods {}\nusedns no\nforcecommand none\nchrootdirectory none\n",
            self.auth
        );
        if rule.is_some()
            && (self.fail.get() == "other-source" && user == Some("root") && root.is_none()
                || self.fail.get() == "other-user" && user == Some("nobody")
                || self.fail.get() == "other-option" && root.is_some())
        {
            policy.push_str("allowagentforwarding yes\n");
        }
        Ok(Policy(policy))
    }
    fn schedule_lease(&self, token: u64) -> Result<()> {
        ensure!(self.fail.get() != "no-timer", "timer missing");
        assert!(
            !self.config.path().exists(),
            "temporary permission scheduled too late"
        );
        self.lease.set(Some(token));
        Ok(())
    }
    fn reload(&self) -> Result<()> {
        self.reloads.set(self.reloads.get() + 1);
        if self.fail.get() == "reload" {
            self.fail.set("");
            bail!("reload");
        }
        Ok(())
    }
}

#[test]
fn config_lock_ends_with_the_operation_even_when_the_fd_is_duplicated() -> Result<()> {
    let (_temp, config) = temp()?;
    let guard = config.lock()?;
    // A concurrent fork keeps a copy of the open file description until exec.
    let inherited = guard.0.try_clone()?;
    assert!(config.lock().is_err());
    drop(guard);
    let next = config.lock()?;
    drop(inherited);
    assert!(config.lock().is_err());
    drop(next);
    Ok(())
}

#[test]
fn reversible_single_address_and_unchanged_files() -> Result<()> {
    for password in [true, false] {
        let (_temp, config) = temp()?;
        let original = config.base_hash()?;
        let mut host = Fixture::new(&config);
        host.password = password;
        let s = status(&config, &host)?;
        let mode = "prohibit-password";
        assert_eq!(s["canTemporaryPassword"], password);
        assert_eq!(s["targetMode"], mode);
        let enabled = apply(&config, &host, &s, true)?;
        assert_eq!(enabled["mode"], mode);
        assert!(
            enabled["managed"] == true
                && enabled["canRestore"] == true
                && enabled["enabled"] == true
        );
        assert_eq!(config.path().metadata()?.mode() & 0o777, 0o600);
        assert_eq!(config.base_hash()?, original);
        assert!(apply(&config, &host, &s, true).is_err());
        let reverted = apply(&config, &host, &enabled, false)?;
        assert_eq!(s, reverted);
        assert_eq!(host.reloads.get(), 2);
        assert_eq!(fs::read_dir(config.snippets())?.count(), 0);
    }
    Ok(())
}

#[test]
fn reject_invalid_confirmation_stale_direct_login_or_multi_factor() -> Result<()> {
    let (_temp, c) = temp()?;
    let mut h = Fixture::new(&c);
    let s = status(&c, &h)?;
    let bad = json!({"enabled":true,"confirm":"yes","revision":s["revision"]});
    assert!(manage(&c, &h, peer(), "sshRootSet", &bad).is_err());
    let mut direct = peer();
    direct.standard = false;
    let locked = manage(&c, &h, direct, "sshRootStatus", &Value::Null)?;
    assert_eq!(locked["canEnable"], false);
    assert!(manage(&c, &h, direct, "sshRootSet", &request(&locked, true)).is_err());
    fs::write(c.snippets().join("20-site.conf"), "Port 2022\n")?;
    assert!(apply(&c, &h, &s, true).is_err());
    h.auth = "publickey,password";
    assert_eq!(status(&c, &h)?["canEnable"], false);
    assert!(!c.path().exists());
    assert_eq!(h.reloads.get(), 0);
    Ok(())
}

#[test]
fn unsafe_files_and_manual_edits_are_never_overwritten() -> Result<()> {
    let (_temp, c) = temp()?;
    let h = Fixture::new(&c);
    let s = status(&c, &h)?;
    let sentinel = c.dir.join("sentinel");
    fs::write(&sentinel, "existing")?;
    symlink(&sentinel, c.path())?;
    assert!(apply(&c, &h, &s, true).is_err());
    assert_eq!(fs::read_to_string(&sentinel)?, "existing");
    fs::remove_file(c.path())?;
    let active = apply(&c, &h, &s, true)?;
    let changed = format!("{}PermitRootLogin yes\n", fs::read_to_string(c.path())?);
    fs::write(c.path(), &changed)?;
    assert!(apply(&c, &h, &active, false).is_err());
    assert_eq!(fs::read_to_string(c.path())?, changed);
    assert_eq!(h.reloads.get(), 1);
    Ok(())
}

#[test]
fn rejects_other_effective_changes_and_rolls_back_reload_both_ways() -> Result<()> {
    let (_temp, c) = temp()?;
    let h = Fixture::new(&c);
    let s = status(&c, &h)?;
    for fault in [
        "validation",
        "other-source",
        "other-user",
        "other-option",
        "reload",
    ] {
        h.fail.set(fault);
        let error = apply(&c, &h, &s, true).expect_err(fault);
        let expected = match fault {
            "validation" => "invalid",
            "reload" => "reload",
            _ => OTHER,
        };
        assert_eq!(error.to_string(), expected, "{fault}");
        assert!(!c.path().exists());
    }
    assert_eq!(h.reloads.get(), 2);
    let active = apply(&c, &h, &s, true)?;
    let saved = fs::read(c.path())?;
    h.fail.set("reload");
    assert!(apply(&c, &h, &active, false).is_err());
    assert_eq!(fs::read(c.path())?, saved);
    assert_eq!(h.reloads.get(), 5);
    Ok(())
}

#[test]
fn disallow_broad_subnets_and_ambiguous_connections() {
    for raw in [
        "127.0.0.1",
        "::1",
        "0.0.0.0",
        "ff02::1",
        "fe80::1",
        "169.254.1.1",
        "::ffff:127.0.0.1",
    ] {
        assert!(!acceptable(raw.parse().unwrap()), "{raw}");
    }
    let text = Rule {
        source: "2001:db8::8".parse().unwrap(),
        mode: "yes",
        lease: None,
    }
    .render();
    assert!(text.contains("/128"));
    assert!(Rule::parse(&text).is_ok());
    assert!(Rule::parse(&text.replace("/128", "/64")).is_err());
    assert!(Rule::parse(&text.replace("User root", "User *")).is_err());
}

struct Local(PathBuf);
impl Host for Local {
    fn account(&self) -> &str {
        "nobody"
    }

    fn validate(&self) -> Result<()> {
        let status = Command::new("/usr/sbin/sshd")
            .arg("-t")
            .arg("-f")
            .arg(&self.0)
            .status()?;
        ensure!(status.success(), "sshd -t refused test fixture");
        Ok(())
    }
    fn effective(&self, user: Option<&str>, p: Peer) -> Result<Policy> {
        let mut command = Command::new("/usr/sbin/sshd");
        command.arg("-T").arg("-f").arg(&self.0);
        if let Some(user) = user {
            command.arg("-C").arg(format!(
                "user={user},addr={},host={},laddr={},lport={}",
                p.source, p.source, p.local, p.port
            ));
        }
        let output = command.output()?;
        ensure!(output.status.success(), "sshd -T refused test fixture");
        Ok(Policy(String::from_utf8(output.stdout)?))
    }
    fn reload(&self) -> Result<()> {
        Ok(())
    }
}

#[test]
#[ignore = "Requires local ssh-keygen and sshd; only validates ephemeral files"]
fn openssh_validates_debian_style_config_without_starting_a_server() -> Result<()> {
    let (_temp, c) = temp()?;
    let key = c.dir.join("key");
    let result = Command::new("/usr/bin/ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key)
        .stdin(Stdio::null())
        .status()?;
    ensure!(result.success(), "fixture key unavailable");
    let host = Local(c.dir.join("sshd_config"));
    for password in ["yes", "no"] {
        fs::write(
            &host.0,
            format!(
                "Include {}/*.conf\nHostKey {}\nPermitRootLogin no\nPasswordAuthentication {password}\nKbdInteractiveAuthentication no\nUsePAM yes\nPrintMotd no\nAcceptEnv LANG LC_*\nSubsystem sftp internal-sftp\nMatch User nobody\n  X11Forwarding no\n",
                c.snippets().display(),
                key.display()
            ),
        )?;
        let s = status(&c, &host)?;
        assert_eq!(s["mode"], "no");
        let applied = apply(&c, &host, &s, true)?;
        assert_eq!(applied["mode"], "prohibit-password");
        assert_eq!(apply(&c, &host, &applied, false)?, s);
        if password == "yes" {
            // Validate the exact Match / nested Include combination, changing
            // only the volatile directory for the isolated fixture.
            let lease = Rule {
                source: peer().source,
                mode: "yes",
                lease: Some(1234),
            };
            let runtime = c.dir.join("runtime.conf");
            fs::write(
                c.path(),
                lease
                    .render()
                    .replace("/run/dockpilot-root-1234.conf", runtime.to_str().unwrap()),
            )?;
            fs::write(&runtime, "PermitRootLogin yes\n")?;
            host.validate()?;
            let active = Probes::read(&host, peer(), peer().source)?;
            assert_eq!(active.root.mode()?, "yes");
            assert_eq!(active.other_ip.mode()?, "no");
            assert_eq!(active.other_user.mode()?, "no");
            fs::remove_file(runtime)?;
            host.validate()?;
            assert_eq!(host.effective(Some("root"), peer())?.mode()?, "no");
            fs::remove_file(c.path())?;
        }
    }
    fs::write(c.path(), include_str!("../../observer/sshd.conf"))?;
    host.validate()?;
    let observer = host.effective(Some("dockpilot-view"), peer())?;
    for (field, expected) in [
        ("authenticationmethods", "publickey"),
        ("authorizedkeysfile", "/etc/ssh/dockpilot-view.keys"),
        (
            "forcecommand",
            "/usr/bin/sudo -n -- /usr/local/sbin/dockpilot-observer",
        ),
        ("disableforwarding", "yes"),
        ("permittty", "no"),
        ("permittunnel", "no"),
        ("permituserrc", "no"),
    ] {
        assert_eq!(observer.field(field), Some(expected), "{field}");
    }
    assert_eq!(
        host.effective(Some("root"), peer())?.field("forcecommand"),
        Some("none")
    );
    Ok(())
}

#[test]
fn password_requires_a_distinct_confirmation_and_server_timer() -> Result<()> {
    let (_temp, c) = temp()?;
    let h = Fixture::new(&c);
    let s = status(&c, &h)?;
    assert_eq!(s["targetMode"], "prohibit-password");
    let mut req = request(&s, true);
    req["temporaryPassword"] = json!(true);
    assert!(manage(&c, &h, peer(), "sshRootSet", &req).is_err());
    req["confirm"] = json!("ENABLE ROOT FOR 15 MIN");
    h.fail.set("no-timer");
    assert!(manage(&c, &h, peer(), "sshRootSet", &req).is_err());
    assert!(!c.path().exists());
    h.fail.set("");
    let active = manage(&c, &h, peer(), "sshRootSet", &req)?;
    assert_eq!(active["mode"], "yes");
    assert_eq!(active["temporary"], true);
    assert!(!fs::read_to_string(c.path())?.contains("PermitRootLogin yes"));
    // Simulate a server-side expiry with no connection from the client.
    h.lease.set(None);
    let expired = status(&c, &h)?;
    assert_eq!(expired["mode"], "no");
    assert!(apply(&c, &h, &active, false).is_err());
    assert_eq!(apply(&c, &h, &expired, false)?, s);
    Ok(())
}

#[test]
fn root_lease_parser_refuses_modified_runtime_path() {
    let r = Rule {
        source: peer().source,
        mode: "yes",
        lease: Some(9),
    };
    let text = r.render();
    assert!(Rule::parse(&text).is_ok());
    assert!(Rule::parse(&text.replace("/run/", "/tmp/")).is_err());
    assert!(Rule::parse(&text.replace("9.conf", "09.conf")).is_err());
    assert!(Rule::parse(&(text + "PermitRootLogin yes\n")).is_err());
}
