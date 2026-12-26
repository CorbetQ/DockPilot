//! Windows Hello confirmation for the native desktop window. The verifier
//! reports consent, not which Hello method (face, fingerprint, PIN) was used.
//! Each ticket holds its own WinRT operation. There is no shared success flag.
use ::windows::{
    Security::Credentials::UI::{UserConsentVerificationResult as Consent, UserConsentVerifier},
    Win32::{
        Foundation::HWND,
        System::WinRT::{
            IUserConsentVerifierInterop, RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize,
        },
    },
    core::{HSTRING, factory},
};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    marker::PhantomData,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, SystemTime},
};
use windows_future::{AsyncStatus, IAsyncOperation};
use zeroize::Zeroizing;

const WAIT: Duration = Duration::from_secs(60);
const UNAVAILABLE: &str =
    "Windows Hello indisponible. Configurez-le dans les options de connexion de Windows 11.";
const CANCELLED: &str = "Vérification Windows Hello annulée.";
const TIMEOUT: &str = "Délai de vérification Windows Hello dépassé.";
const CHANGED: &str = "L’action a changé. Vérifiez-la et confirmez à nouveau.";
const BUSY: &str = "Une vérification Windows Hello est déjà en cours.";

static ACTIVE: AtomicBool = AtomicBool::new(false);

// WinRT initialization must be balanced on the same thread, including when
// obtaining the factory or creating the prompt fails. Keep this guard !Send.
struct Apartment(PhantomData<Rc<()>>);

impl Apartment {
    fn enter() -> Result<Self, String> {
        if ACTIVE.swap(true, Ordering::AcqRel) {
            return Err(BUSY.into());
        }
        // SAFETY: winit owns the window on the STA UI thread. A successful
        // initialization, including S_FALSE, is balanced by this guard's Drop.
        if unsafe { RoInitialize(RO_INIT_SINGLETHREADED) }.is_err() {
            ACTIVE.store(false, Ordering::Release);
            return Err(UNAVAILABLE.into());
        }
        Ok(Self(PhantomData))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: the guard is created only after successful RoInitialize.
        unsafe { RoUninitialize() };
        ACTIVE.store(false, Ordering::Release);
    }
}

#[must_use]
pub(crate) struct Action {
    operation: IAsyncOperation<Consent>,
    digest: Zeroizing<[u8; 32]>,
    started: Instant,
    wall: SystemTime,
    consumed: Cell<bool>,
    // Fields are dropped in declaration order. Release COM objects first.
    _apartment: Apartment,
}

impl Drop for Action {
    fn drop(&mut self) {
        // No callback can publish results after this ticket disappears.
        if matches!(self.operation.Status(), Ok(AsyncStatus::Started) | Err(_)) {
            let _ = self.operation.Cancel();
        } else {
            let _ = self.operation.Close();
        }
    }
}

pub(crate) fn start_action(hwnd: isize, title: &str, binding: &[u8]) -> Result<Action, String> {
    if hwnd == 0
        || title.trim().is_empty()
        || title.chars().count() > 96
        || title.chars().any(char::is_control)
        || binding.is_empty()
    {
        return Err(UNAVAILABLE.into());
    }
    let apartment = Apartment::enter()?;
    let verifier: IUserConsentVerifierInterop =
        factory::<UserConsentVerifier, _>().map_err(|_| UNAVAILABLE)?;
    let message = HSTRING::from(format!("DockPilot — {title}"));
    // SAFETY: the caller passes the live HWND from eframe::Frame on its UI
    // thread. This borrows the owner handle and never destroys or stores it.
    let operation =
        unsafe { verifier.RequestVerificationForWindowAsync(HWND(hwnd as *mut _), &message) }
            .map_err(|_| UNAVAILABLE)?;
    Ok(Action {
        operation,
        digest: Zeroizing::new(Sha256::digest(binding).into()),
        started: Instant::now(),
        wall: SystemTime::now(),
        consumed: Cell::new(false),
        _apartment: apartment,
    })
}

fn verified(result: Consent) -> Result<(), &'static str> {
    match result {
        Consent::Verified => Ok(()),
        Consent::Canceled => Err(CANCELLED),
        Consent::DeviceBusy => Err(BUSY),
        Consent::RetriesExhausted => Err("Trop de tentatives Windows Hello. Réessayez plus tard."),
        Consent::DisabledByPolicy => {
            Err("Windows Hello est désactivé par la stratégie de sécurité.")
        }
        _ => Err(UNAVAILABLE),
    }
}

impl Action {
    fn expired(&self) -> bool {
        self.started.elapsed() >= WAIT || !matches!(self.wall.elapsed(), Ok(d) if d < WAIT)
    }
}

/// Read the result only after completion, without blocking the event loop.
/// The exact session and operation must still match the original request.
pub(crate) fn poll_action(ticket: &Action, binding: &[u8]) -> Option<Result<(), String>> {
    if ticket.consumed.get() {
        return Some(Err(CANCELLED.into()));
    }
    let decision = if ticket.expired() {
        Err(TIMEOUT)
    } else if binding.is_empty() || *ticket.digest != <[u8; 32]>::from(Sha256::digest(binding)) {
        Err(CHANGED)
    } else {
        match ticket.operation.Status() {
            Ok(AsyncStatus::Started) => return None,
            Ok(AsyncStatus::Completed) => ticket
                .operation
                .GetResults()
                .map_err(|_| UNAVAILABLE)
                .and_then(verified),
            Ok(AsyncStatus::Canceled) => Err(CANCELLED),
            _ => Err(UNAVAILABLE),
        }
    };
    ticket.consumed.set(true);
    if ticket.expired() {
        return Some(Err(TIMEOUT.into()));
    }
    Some(decision.map_err(str::to_owned))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_verified_result_grants_consent() {
        assert_eq!(verified(Consent::Verified), Ok(()));
        for result in [
            Consent::Canceled,
            Consent::DeviceBusy,
            Consent::DeviceNotPresent,
            Consent::DisabledByPolicy,
            Consent::NotConfiguredForUser,
            Consent::RetriesExhausted,
            Consent(-1),
        ] {
            assert!(verified(result).is_err());
        }
    }

    #[test]
    fn winrt_result_is_bound_to_one_unexpired_action() {
        // Use WinRT's ready operation, without opening a Hello dialog in CI.
        let body = b"session-a/remove/db";
        let ready = || {
            let apartment = Apartment::enter().unwrap();
            Action {
                operation: IAsyncOperation::ready(Ok(Consent::Verified)),
                digest: Zeroizing::new(Sha256::digest(body).into()),
                started: Instant::now(),
                wall: SystemTime::now(),
                consumed: Cell::new(false),
                _apartment: apartment,
            }
        };
        let approved = ready();
        assert!(Apartment::enter().is_err());
        assert_eq!(poll_action(&approved, body), Some(Ok(())));
        assert_eq!(poll_action(&approved, body), Some(Err(CANCELLED.into())));
        drop(approved);
        let changed = ready();
        assert_eq!(
            poll_action(&changed, b"session-b/remove/db"),
            Some(Err(CHANGED.into()))
        );
        assert_eq!(poll_action(&changed, body), Some(Err(CANCELLED.into())));
        drop(changed);
        let mut expired = ready();
        expired.wall -= WAIT;
        assert_eq!(poll_action(&expired, body), Some(Err(TIMEOUT.into())));
    }

    #[test]
    fn never_open_an_unowned_or_unbound_prompt() {
        assert!(start_action(0, "Supprimer le service", b"session-a").is_err());
        assert!(start_action(1, "Supprimer le service", b"").is_err());
        assert!(start_action(1, "Supprimer\0le service", b"session-a").is_err());
    }
}
