//! One optional Android login, sealed only after both SSH and the Docker
//! handshake succeed. The ordinary servers.json file never holds secrets.
use super::{Login, access::Mode};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
};
use zeroize::Zeroize;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    #[serde(default)]
    name: String,
    host: String,
    port: String,
    user: String,
    pin: String,
    by_key: bool,
    access: Mode,
    separate_password: bool,
    password: String,
    key: String,
    admin_password: String,
}

impl Drop for Credentials {
    fn drop(&mut self) {
        self.password.zeroize();
        self.key.zeroize();
        self.admin_password.zeroize();
    }
}

impl Credentials {
    fn capture(f: &Login) -> Self {
        Self {
            name: f.name.clone(),
            host: f.host.trim().into(),
            port: f.port.clone(),
            user: f.user.trim().into(),
            pin: String::new(),
            by_key: f.by_key,
            access: f.access,
            separate_password: f.separate_password,
            password: f.password.clone(),
            key: if f.by_key {
                f.key.clone()
            } else {
                String::new()
            },
            admin_password: if f.needs_prompt() {
                f.admin_password.clone()
            } else {
                String::new()
            },
        }
    }

    fn into_login(mut self) -> (Login, String) {
        let f = Login {
            name: self.name.clone(),
            host: self.host.clone(),
            port: self.port.clone(),
            user: self.user.clone(),
            by_key: self.by_key,
            access: self.access,
            separate_password: self.separate_password,
            password: std::mem::take(&mut self.password),
            key: std::mem::take(&mut self.key),
            admin_password: std::mem::take(&mut self.admin_password),
            ..Default::default()
        };
        (f, self.pin.clone())
    }
}

// The only unencrypted metadata is a unique Keystore alias, also bound to
// the ciphertext by GCM. Never overwrite the previous alias on failed enrolment.
const ID_LEN: usize = 32;
const MAX_FILE: u64 = 4 * 1024 * 1024 + 128;

fn read_record(path: &Path) -> io::Result<(String, Vec<u8>)> {
    let mut file = fs::File::open(path)?;
    if file.metadata()?.len() > MAX_FILE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut id = [0; ID_LEN];
    file.read_exact(&mut id)?;
    if !id.iter().all(u8::is_ascii_hexdigit) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut blob = Vec::new();
    file.take(MAX_FILE).read_to_end(&mut blob)?;
    if blob.is_empty() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((String::from_utf8_lossy(&id).into_owned(), blob))
}

fn write_record(path: &Path, id: &str, blob: &[u8]) -> io::Result<()> {
    if id.len() != ID_LEN
        || !id.bytes().all(|c| c.is_ascii_hexdigit())
        || blob.is_empty()
        || blob.len() as u64 + ID_LEN as u64 > MAX_FILE
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut temp =
        tempfile::NamedTempFile::new_in(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    temp.write_all(id.as_bytes())?;
    temp.write_all(blob)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

#[cfg(target_os = "android")]
mod device;
#[cfg(target_os = "android")]
pub(super) use device::Vault;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encrypted_payload_restores_original_account_and_only_relevant_secrets() {
        for mode in [
            Mode::Direct,
            Mode::Observe,
            Mode::Su,
            Mode::NoPassword,
            Mode::Sudo,
        ] {
            for by_key in [true, false] {
                let f = Login {
                    host: "192.168.20.1".into(),
                    port: "2222".into(),
                    user: "alex".into(),
                    by_key,
                    access: mode,
                    password: "ssh-password".into(),
                    key: "key".into(),
                    admin_password: "admin".into(),
                    ..Default::default()
                };
                let mut saved = Credentials::capture(&f);
                saved.pin = "SHA256:original".to_owned();
                let bytes = serde_json::to_vec(&saved).unwrap();
                let (mut restored, pin) = serde_json::from_slice::<Credentials>(&bytes)
                    .unwrap()
                    .into_login();
                assert_eq!(pin, "SHA256:original");
                assert_eq!(restored.host, f.host);
                assert_eq!(restored.port, f.port);
                assert_eq!(restored.user, "alex");
                assert_eq!(restored.key.is_empty(), !by_key);
                assert_eq!(restored.admin_password.is_empty(), !f.needs_prompt());
                assert_eq!(restored.access, mode);
                assert_eq!(restored.password, f.password);
                if mode == Mode::Sudo && !by_key {
                    assert_eq!(
                        restored.access_parameters(),
                        ("sudo", "ssh-password".into())
                    );
                }
                restored.clear_credentials();
            }
        }
    }
    #[test]
    fn incomplete_update_does_not_replace_a_saved_login() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault");
        let alias = "a".repeat(32);
        write_record(&path, &alias, b"sealed").unwrap();
        assert!(write_record(&path, &alias, &[]).is_err());
        assert_eq!(read_record(&path).unwrap(), (alias, b"sealed".to_vec()));
        fs::write(&path, [b'/'; 40]).unwrap();
        assert!(read_record(&path).is_err());
        fs::write(&path, b"bad").unwrap();
        assert!(read_record(&path).is_err());
    }
}
