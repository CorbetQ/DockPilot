//! One local API account, independent of Unix/SSH accounts. Only the salted
//! password verifier survives a runner restart. Sessions never go to disk.
use anyhow::{Context, Result, ensure};
use argon2::{Algorithm, Argon2, Params, Version};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fmt::Write,
    fs::{self, File},
    io::Read,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

const FILE: &str = "auth.json";
const MAX_PASSWORD: usize = 512;
const MAX_FAILURES: u8 = 5;
const COOLDOWN: Duration = Duration::from_secs(60);
const IDLE: Duration = Duration::from_secs(15 * 60);
const LIFETIME: Duration = Duration::from_secs(8 * 60 * 60);
const MAX_SESSIONS: usize = 32;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum AuthError {
    ChangeRequired,
    Denied,
    RateLimited,
    WeakPassword,
    Internal,
}

// Pin the algorithm and parameters in the file format. An invalid or newer
// record cannot select weaker settings or trigger excessive memory allocation.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Account {
    scheme: Scheme,
    salt: [u8; 16],
    verifier: [u8; 32],
    temporary: bool,
}

#[derive(Serialize, Deserialize)]
enum Scheme {
    #[serde(rename = "argon2id-v19-m19456-t2-p1")]
    Argon2id,
}

fn derive(password: &str, salt: &[u8; 16]) -> Result<Zeroizing<[u8; 32]>> {
    let params = Params::new(19 * 1024, 2, 1, Some(32))?;
    let mut output = Zeroizing::new([0; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params).hash_password_into(
        password.as_bytes(),
        salt,
        &mut *output,
    )?;
    Ok(output)
}

fn random_hex<const N: usize>() -> Result<Zeroizing<String>> {
    let mut bytes = Zeroizing::new([0; N]);
    getrandom::fill(&mut *bytes)?;
    let mut secret = Zeroizing::new(String::with_capacity(2 * N));
    for b in bytes.iter() {
        write!(secret, "{b:02x}")?;
    }
    Ok(secret)
}

fn uid() -> u32 {
    // SAFETY: geteuid has no preconditions or side effects.
    unsafe { libc::geteuid() }
}

struct Store {
    dir: PathBuf,
    lock: File,
}

impl Drop for Store {
    fn drop(&mut self) {
        // A forked observer may still have the descriptor until exec.
        let _ = FileExt::unlock(&self.lock);
    }
}

impl Store {
    fn open(dir: &Path) -> Result<Self> {
        ensure!(
            dir.is_absolute() && dir.canonicalize()? == dir,
            "Emplacement du compte API invalide."
        );
        let lock = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(dir)?;
        let meta = lock.metadata()?;
        ensure!(
            meta.uid() == uid() && meta.mode() & 0o7777 == 0o700,
            "Le dossier du compte API doit être privé (0700)."
        );
        FileExt::try_lock_exclusive(&lock)
            .context("Compte API déjà utilisé par un autre agent.")?;
        Ok(Self {
            dir: dir.into(),
            lock,
        })
    }

    fn load(&self) -> Result<Account> {
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.dir.join(FILE))?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file()
                && meta.nlink() == 1
                && meta.uid() == uid()
                && meta.mode() & 0o7777 == 0o600
                && meta.len() <= 4096,
            "Fichier du compte API invalide ou non privé (0600)."
        );
        serde_json::from_reader(file.take(4097))
            .map_err(|_| anyhow::anyhow!("Fichier du compte API illisible."))
    }

    fn write(&self, account: &Account, initial: bool) -> Result<()> {
        let mut tmp = NamedTempFile::new_in(&self.dir)?;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        serde_json::to_writer(&mut tmp, account)?;
        tmp.as_file().sync_all()?;
        let path = self.dir.join(FILE);
        if initial {
            tmp.persist_noclobber(path)?;
        } else {
            tmp.persist(path)?;
        }
        Ok(())
    }
}

struct Session {
    digest: [u8; 32],
    started: Instant,
    seen: Instant,
}

pub(super) struct Auth {
    store: Store,
    account: Account,
    failures: u8,
    blocked_until: Option<Instant>,
    sessions: Vec<Session>,
}

impl Auth {
    /// Return the random bootstrap password only to the local initializer.
    /// Never replace an existing verifier, even if it is corrupt.
    pub(super) fn initialize(dir: &Path) -> Result<Zeroizing<String>> {
        let parent = dir.parent().context("Dossier du compte API invalide.")?;
        ensure!(
            dir.is_absolute() && dir.file_name().is_some() && parent.canonicalize()? == parent,
            "Emplacement du compte API invalide."
        );
        if let Err(e) = fs::DirBuilder::new().mode(0o700).create(dir)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
        let store = Store::open(dir)?;
        ensure!(!dir.join(FILE).try_exists()?, "Le compte API existe déjà.");
        let password = random_hex::<16>()?;
        let account = Account::new(&password, true)?;
        store.write(&account, true)?;
        store.lock.sync_all()?;
        Ok(password)
    }

    pub(super) fn load(dir: &Path) -> Result<Self> {
        let store = Store::open(dir)?;
        Ok(Self {
            account: store.load()?,
            store,
            failures: 0,
            blocked_until: None,
            sessions: Vec::new(),
        })
    }

    // One account, one failure counter shared by both endpoints and all peers.
    // A blocked request cannot extend the cooldown or run another password hash.
    fn verify(&mut self, user: &str, password: &str) -> Result<(), AuthError> {
        if self
            .blocked_until
            .is_some_and(|until| Instant::now() < until)
        {
            return Err(AuthError::RateLimited);
        }
        let matches =
            !password.is_empty()
                && password.len() <= MAX_PASSWORD
                && bool::from(self.account.verifier.ct_eq(
                    &*derive(password, &self.account.salt).map_err(|_| AuthError::Internal)?,
                ));
        if user != "admin" || !matches {
            self.failures += 1;
            if self.failures >= MAX_FAILURES {
                self.failures = 0;
                self.blocked_until = Some(Instant::now() + COOLDOWN);
            }
            return Err(AuthError::Denied);
        }
        self.failures = 0;
        Ok(())
    }

    pub(super) fn login(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<Zeroizing<String>, AuthError> {
        self.verify(user, password)?;
        if self.account.temporary {
            return Err(AuthError::ChangeRequired);
        }
        let token = random_hex::<32>().map_err(|_| AuthError::Internal)?;
        let now = Instant::now();
        self.purge(now);
        if self.sessions.len() >= MAX_SESSIONS {
            self.sessions.remove(0);
        }
        self.sessions.push(Session {
            digest: Sha256::digest(token.as_bytes()).into(),
            started: now,
            seen: now,
        });
        Ok(token)
    }

    pub(super) fn change(
        &mut self,
        user: &str,
        password: &str,
        new_password: &str,
    ) -> Result<(), AuthError> {
        self.verify(user, password)?;
        if new_password.len() > MAX_PASSWORD
            || new_password.chars().count() < 15
            || new_password.trim().is_empty()
            || new_password.chars().any(char::is_control)
            || new_password == password
        {
            return Err(AuthError::WeakPassword);
        }
        let account = Account::new(new_password, false).map_err(|_| AuthError::Internal)?;
        self.store
            .write(&account, false)
            .map_err(|_| AuthError::Internal)?;
        // Once rename succeeds, the previous password and all previously
        // issued tokens are invalid even if the directory fsync fails.
        self.account = account;
        self.sessions.clear();
        self.store.lock.sync_all().map_err(|_| AuthError::Internal)
    }

    fn purge(&mut self, now: Instant) {
        self.sessions.retain(|s| {
            now.duration_since(s.seen) < IDLE && now.duration_since(s.started) < LIFETIME
        });
    }

    pub(super) fn valid(&mut self, token: &str) -> bool {
        if token.len() != 64 {
            return false;
        }
        let now = Instant::now();
        self.purge(now);
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        for session in &mut self.sessions {
            if bool::from(session.digest.ct_eq(&digest)) {
                session.seen = now;
                return true;
            }
        }
        false
    }

    pub(super) fn logout(&mut self, token: &str) {
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        self.sessions
            .retain(|s| !bool::from(s.digest.ct_eq(&digest)));
    }
}

impl Account {
    fn new(password: &str, temporary: bool) -> Result<Self> {
        let mut salt = [0; 16];
        getrandom::fill(&mut salt)?;
        Ok(Self {
            scheme: Scheme::Argon2id,
            salt,
            verifier: *derive(password, &salt)?,
            temporary,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AuthError::*;
    use std::os::unix::fs::symlink;

    const PASS: &str = "une phrase de test";
    const NEXT: &str = "une autre phrase de test";

    #[test]
    fn bootstrap_cannot_read_or_reinitialize_and_change_survives_restart() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("account");
        let file = dir.join(FILE);
        let bootstrap = Auth::initialize(&dir)?;
        assert_eq!(bootstrap.len(), 32);
        assert_eq!(fs::metadata(&dir)?.mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&file)?.mode() & 0o777, 0o600);
        assert!(!fs::read_to_string(&file)?.contains(bootstrap.as_str()));
        assert!(Auth::initialize(&dir).is_err());
        let mut auth = Auth::load(&dir)?;
        assert!(Auth::load(&dir).is_err());
        assert_eq!(auth.login("admin", &bootstrap).err(), Some(ChangeRequired));
        assert!(auth.sessions.is_empty());
        assert_eq!(auth.change("other", &bootstrap, PASS), Err(Denied));
        assert_eq!(
            auth.change("admin", &bootstrap, &bootstrap),
            Err(WeakPassword)
        );
        assert_eq!(auth.change("admin", &bootstrap, "court"), Err(WeakPassword));
        let first_salt = auth.account.salt;
        auth.change("admin", &bootstrap, PASS).unwrap();
        assert_ne!(auth.account.salt, first_salt);
        let old_token = auth.login("admin", PASS).unwrap();
        drop(auth);
        assert_eq!(fs::metadata(&file)?.mode() & 0o777, 0o600);
        assert!(!fs::read_to_string(&file)?.contains(PASS));
        let mut auth = Auth::load(&dir)?;
        assert!(!auth.valid(&old_token));
        assert_eq!(auth.login("admin", &bootstrap).err(), Some(Denied));
        let token = auth.login("admin", PASS).unwrap();
        assert!(auth.valid(&token));
        assert_eq!(auth.change("admin", "incorrect", NEXT), Err(Denied));
        assert!(auth.valid(&token));
        auth.change("admin", PASS, NEXT).unwrap();
        assert!(!auth.valid(&token));
        assert_eq!(auth.login("admin", PASS).err(), Some(Denied));
        assert!(auth.login("admin", NEXT).is_ok());
        Ok(())
    }

    #[test]
    fn shared_rate_limit_expires_and_cannot_be_extended_by_blocked_requests() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("account");
        let password = Auth::initialize(&dir)?;
        let mut auth = Auth::load(&dir)?;
        for _ in 0..MAX_FAILURES - 1 {
            assert_eq!(auth.login("admin", "").err(), Some(Denied));
        }
        assert_eq!(auth.change("admin", "incorrect", NEXT), Err(Denied));
        let blocked = auth.blocked_until;
        assert_eq!(auth.login("admin", &password).err(), Some(RateLimited));
        assert_eq!(auth.change("admin", &password, PASS), Err(RateLimited));
        assert_eq!(auth.blocked_until, blocked);
        auth.blocked_until = Some(Instant::now());
        assert_eq!(auth.login("admin", &password).err(), Some(ChangeRequired));
        Ok(())
    }

    #[test]
    fn tokens_are_distinct_revocable_and_expire_even_with_activity() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("account");
        let password = Auth::initialize(&dir)?;
        let mut auth = Auth::load(&dir)?;
        auth.change("admin", &password, PASS).unwrap();
        let logout = auth.login("admin", PASS).unwrap();
        let idle = auth.login("admin", PASS).unwrap();
        let active = auth.login("admin", PASS).unwrap();
        assert_eq!(active.len(), 64);
        assert!(!auth.valid(&active[..63]));
        assert!(!auth.valid(&"0".repeat(64)));
        auth.logout(&logout);
        assert!(!auth.valid(&logout));
        assert!(auth.valid(&idle));
        assert!(auth.valid(&active));
        assert_eq!(auth.sessions.len(), 2);
        auth.sessions[0].seen -= IDLE;
        assert!(!auth.valid(&idle));
        assert!(auth.valid(&active));
        auth.sessions[0].started -= LIFETIME;
        assert!(!auth.valid(&active));
        assert!(auth.sessions.is_empty());
        Ok(())
    }

    #[test]
    fn failed_rotation_does_not_replace_the_active_password_or_revoke_sessions() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("account");
        let password = Auth::initialize(&dir)?;
        let mut auth = Auth::load(&dir)?;
        auth.change("admin", &password, PASS).unwrap();
        let token = auth.login("admin", PASS).unwrap();
        let previous = fs::read(dir.join(FILE))?;
        let offline = temp.path().join("offline");
        fs::rename(&dir, &offline)?;
        assert_eq!(auth.change("admin", PASS, NEXT), Err(Internal));
        fs::rename(&offline, &dir)?;
        assert!(auth.valid(&token));
        assert!(auth.login("admin", PASS).is_ok());
        assert!(fs::read(dir.join(FILE))? == previous);
        Ok(())
    }

    #[test]
    fn rejects_public_directory_symlinks_and_corrupt_or_shared_verifier() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("account");
        let alias = temp.path().join("alias");
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        symlink(&dir, &alias)?;
        assert!(Auth::initialize(&alias).is_err());
        assert!(Auth::initialize(&alias.join("new")).is_err());
        assert!(!dir.join("new").exists());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))?;
        assert!(Auth::initialize(&dir).is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        let file = dir.join(FILE);
        let other = dir.join("other");
        Auth::initialize(&dir)?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
        assert!(Auth::load(&dir).is_err());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
        fs::hard_link(&file, &other)?;
        assert!(Auth::load(&dir).is_err());
        fs::remove_file(&file)?;
        symlink(&other, &file)?;
        assert!(Auth::load(&dir).is_err());
        fs::remove_file(&file)?;
        fs::write(&other, "{}")?;
        fs::rename(&other, &file)?;
        assert!(Auth::load(&dir).is_err());
        assert!(Auth::initialize(&dir).is_err());
        assert_eq!(fs::read_to_string(&file)?, "{}");
        Ok(())
    }
}
