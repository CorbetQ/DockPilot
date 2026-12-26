//! Only real foreground input renews the administrative lease. Automatic polls,
//! terminal output and background checks cannot keep an elevated connection alive.
use super::{Remote, Value};
use anyhow::{Result, ensure};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant, SystemTime};

const IDLE: Duration = Duration::from_secs(15 * 60);
pub(crate) const EXPIRED: &str =
    "Autorisation d’administration expirée après 15 minutes sans activité. Reconnectez-vous.";
const DENIED: &str = "Accès en lecture seule. Changez de compte pour administrer ce serveur.";

struct Activity {
    monotonic: Instant,
    wall: SystemTime,
    revoked: bool,
}
impl Activity {
    fn now() -> Self {
        Self {
            monotonic: Instant::now(),
            wall: SystemTime::now(),
            revoked: false,
        }
    }
}
pub(super) struct Access {
    // Revocation is irreversible. No new request may be started while an
    // existing data-protection or deployment operation is completing.
    last_input: Option<Mutex<Activity>>,
    writing: AtomicUsize,
}

pub(super) struct InFlight<'a>(&'a AtomicUsize);
impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Access {
    pub(super) fn new(observer: bool) -> Self {
        Self {
            last_input: (!observer).then(|| Mutex::new(Activity::now())),
            writing: AtomicUsize::new(0),
        }
    }

    fn expired(&self, refresh: bool) -> bool {
        let Some(last) = &self.last_input else {
            return false;
        };
        let Ok(mut t) = last.lock() else { return true };
        // Android may suspend monotonic time during deep sleep. Also consult
        // elapsed wall time and close on an invalid wall clock.
        if t.revoked
            || t.monotonic.elapsed() >= IDLE
            || !matches!(t.wall.elapsed(), Ok(elapsed) if elapsed < IDLE)
        {
            t.revoked = true;
            return true;
        }
        if refresh {
            *t = Activity::now();
        }
        false
    }

    pub(super) fn authorize(&self, op: &str, p: &Value) -> Result<Option<InFlight<'_>>> {
        // Count writes *before* checking the clock so a concurrent watchdog
        // cannot disconnect an already admitted mutation.
        let writing = matches!(
            op,
            "recreate"
                | "action"
                | "composeApply"
                | "composeMigrate"
                | "updateContainer"
                | "sshRootSet"
                | "apiInstall"
                | "operations"
                | "recovery"
        ) || (op == "collector" && p["action"] != "status");
        let flight = writing.then(|| {
            self.writing.fetch_add(1, Ordering::SeqCst);
            InFlight(&self.writing)
        });
        if self.last_input.is_none() {
            ensure!(
                matches!(
                    op,
                    "live"
                        | "history"
                        | "inventory"
                        | "storage"
                        | "incidents"
                        | "alertSnapshot"
                        | "checkUpdates"
                ) || (op == "collector" && p["action"] == "status"),
                DENIED
            );
        }
        ensure!(!self.expired(false), EXPIRED);
        Ok(flight)
    }
}
impl super::SshRemote {
    pub(crate) fn is_observer(&self) -> bool {
        self.access.last_input.is_none()
    }
    pub(crate) fn expired(&self) -> bool {
        self.access.expired(false)
    }
    pub(crate) fn activity(&self) {
        self.access.expired(true);
    }
}
impl Remote {
    pub(crate) async fn watch_admin(remote: std::sync::Weak<Self>) {
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let Some(r) = remote.upgrade() else { break };
            let Self::Ssh(r) = r.as_ref() else { break };
            if r.is_closed() || r.is_observer() {
                break;
            }
            if r.expired() {
                let _ = tokio::time::timeout(
                    Duration::from_secs(2),
                    r.terminal("terminalClose", &Value::Null, Arc::new(|_| {})),
                )
                .await;
                r.ssh.forget().await;
                if r.access.writing.load(Ordering::SeqCst) == 0 {
                    r.close().await;
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn idle_lease_cannot_be_revived_and_pending_mutation_can_finish() {
        let a = Access::new(false);
        let active = a.authorize("composeApply", &Value::Null).unwrap();
        a.last_input.as_ref().unwrap().lock().unwrap().monotonic = Instant::now() - IDLE;
        assert!(a.expired(true));
        assert!(a.authorize("terminalOpen", &Value::Null).is_err());
        assert!(a.authorize("recovery", &Value::Null).is_err());
        assert_eq!(a.writing.load(Ordering::SeqCst), 1);
        drop(active);
        assert_eq!(a.writing.load(Ordering::SeqCst), 0);
    }
    #[test]
    fn sleep_time_counts_towards_admin_expiry() {
        let session = Access::new(false);
        session.last_input.as_ref().unwrap().lock().unwrap().wall = SystemTime::now() - IDLE;
        assert!(session.expired(true));
        // A later clock adjustment must never revive the expired lease.
        session.last_input.as_ref().unwrap().lock().unwrap().wall = SystemTime::now();
        assert!(session.authorize("terminalOpen", &Value::Null).is_err());
    }
    #[test]
    fn observer_can_monitor_but_cannot_request_side_effects() {
        let a = Access::new(true);
        assert!(!a.expired(true));
        for op in [
            "alertSnapshot",
            "inventory",
            "live",
            "incidents",
            "history",
            "checkUpdates",
        ] {
            assert!(a.authorize(op, &Value::Null).is_ok());
        }
        for op in [
            "terminalOpen",
            "files",
            "download",
            "logs",
            "action",
            "config",
            "updateContainer",
            "operations",
            "collector",
            "recovery",
            "unknown",
        ] {
            assert!(a.authorize(op, &json!({"action":"install"})).is_err());
        }
    }
}
