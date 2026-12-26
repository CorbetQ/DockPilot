//! One-shot state shared by Android callbacks and the egui thread.
//! No JNI dependencies, so replay, ownership and timeout checks run on the host.
use sha2::{Digest, Sha256};
use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

pub(super) const CANCELLED: &str = "Authentification biométrique annulée.";
pub(super) const TIMEOUT: &str = "Délai de vérification biométrique dépassé.";
const CHANGED: &str = "L’action a changé. Vérifiez-la et confirmez à nouveau.";
const ACTION_WAIT: Duration = Duration::from_secs(60);
const PROFILE_WAIT: Duration = Duration::from_secs(120);

pub(super) fn digest(binding: &[u8]) -> [u8; 32] {
    Sha256::digest(binding).into()
}

type Decision = Result<(), &'static str>;

pub(super) struct Approval<P> {
    pub(super) prompt: Arc<P>,
    action: bool,
    start: Instant,
    wall: SystemTime,
    decision: Option<Decision>,
}

impl<P> Approval<P> {
    pub(super) fn new(prompt: Arc<P>, action: bool) -> Self {
        Self {
            prompt,
            action,
            start: Instant::now(),
            wall: SystemTime::now(),
            decision: None,
        }
    }

    /// The vault supplies no ticket. An action requires the exact prompt
    /// instance even if its payload and title match a previous request.
    pub(super) fn belongs_to(&self, ticket: Option<&Arc<P>>) -> bool {
        match ticket {
            Some(ticket) => self.action && Arc::ptr_eq(ticket, &self.prompt),
            None => !self.action,
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.decision.is_none()
    }

    pub(super) fn complete(&mut self, decision: Decision) {
        if self.pending() {
            self.decision = Some(decision);
        }
    }

    pub(super) fn expired(&self) -> bool {
        // Android's monotonic clock can pause during deep sleep. Fail closed
        // on either deadline or a rollback of the wall clock.
        let limit = if self.action {
            ACTION_WAIT
        } else {
            PROFILE_WAIT
        };
        self.start.elapsed() >= limit || !matches!(self.wall.elapsed(), Ok(d) if d < limit)
    }

    /// Consume every terminal result, including a rejected or expired prompt.
    pub(super) fn take(&mut self, original: &[u8], binding: Option<&[u8]>) -> Option<Decision> {
        let decision = if self.expired() {
            Err(TIMEOUT)
        } else if let Some(Err(error)) = self.decision {
            Err(error)
        } else if self.action && !binding.is_some_and(|b| !b.is_empty() && original == digest(b)) {
            Err(CHANGED)
        } else {
            self.decision?
        };
        self.decision = Some(Err(CANCELLED));
        Some(decision)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_and_action_tickets_are_not_interchangeable() {
        let ticket = Arc::new(());
        let action = Approval::new(ticket.clone(), true);
        let vault = Approval::new(Arc::new(()), false);
        assert!(action.belongs_to(Some(&ticket)));
        assert!(!action.belongs_to(Some(&Arc::new(()))));
        assert!(!action.belongs_to(None));
        assert!(vault.belongs_to(None));
        assert!(!vault.belongs_to(Some(&ticket)));
    }

    #[test]
    fn only_a_matching_action_can_be_consumed_once() {
        let mut action = Approval::new(Arc::new(()), true);
        let body = b"session-a/remove/db";
        let hash = digest(body);
        assert_eq!(action.take(&hash, Some(body)), None);
        action.complete(Ok(()));
        assert_eq!(action.take(&hash, Some(body)), Some(Ok(())));
        action.complete(Ok(()));
        assert_eq!(action.take(&hash, Some(body)), Some(Err(CANCELLED)));
        for other in [
            None,
            Some(b"".as_slice()),
            Some(b"session-b/remove/db"),
            Some(b"session-a/remove/web"),
        ] {
            let mut action = Approval::new(Arc::new(()), true);
            action.complete(Ok(()));
            assert_eq!(action.take(&hash, other), Some(Err(CHANGED)));
            assert_eq!(action.take(&hash, Some(body)), Some(Err(CANCELLED)));
        }
    }

    #[test]
    fn late_success_cannot_revive_a_cancelled_or_expired_action() {
        let mut action = Approval::new(Arc::new(()), true);
        action.complete(Err(CANCELLED));
        action.complete(Ok(()));
        assert_eq!(action.take(&[], Some(b"test")), Some(Err(CANCELLED)));
        for wall in [true, false] {
            let mut action = Approval::new(Arc::new(()), true);
            action.complete(Ok(()));
            if wall {
                action.wall -= ACTION_WAIT;
            } else {
                action.start -= ACTION_WAIT;
            }
            assert_eq!(
                action.take(&digest(b"test"), Some(b"test")),
                Some(Err(TIMEOUT))
            );
        }
    }

    #[test]
    fn lost_callback_and_clock_rollback_never_leave_a_valid_ticket() {
        for drift in [ACTION_WAIT, Duration::from_secs(3600)] {
            let mut action = Approval::new(Arc::new(()), true);
            if drift == ACTION_WAIT {
                action.wall -= drift;
            } else {
                action.wall += drift;
            }
            assert_eq!(
                action.take(&digest(b"payload"), Some(b"payload")),
                Some(Err(TIMEOUT))
            );
            assert!(!action.pending());
        }
    }

    #[test]
    fn vault_keeps_its_own_deadline_and_does_not_require_an_action_binding() {
        let mut vault = Approval::new(Arc::new(()), false);
        vault.wall -= ACTION_WAIT;
        vault.complete(Ok(()));
        assert_eq!(vault.take(b"encrypted profile", None), Some(Ok(())));
    }
}
