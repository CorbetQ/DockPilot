//! Independent transport. No SSH key, fallback or shell for API monitoring.
use super::*;
use dockpilot_api::{Endpoint, allows};

pub struct Client {
    endpoint: Endpoint,
    token: Zeroizing<String>,
    closed: AtomicBool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Profile {
    pub address: SocketAddr,
    pub pin: String,
}
impl Profile {
    pub(crate) fn load() -> Option<Self> {
        let file = settings_path().ok()?.with_file_name("api.json");
        serde_json::from_slice(&fs::read(file).ok()?).ok()
    }
    pub(crate) fn save(&self) -> Result<()> {
        let path = settings_path()?.with_file_name("api.json");
        let dir = path.parent().context("Dossier inaccessible.")?;
        fs::create_dir_all(dir)?;
        let f = NamedTempFile::new_in(dir)?;
        serde_json::to_writer(f.as_file(), self)?;
        f.as_file().sync_all()?;
        f.persist(path)?;
        Ok(())
    }
}

pub(crate) struct SignIn {
    pub profile: Profile,
    pub password: Zeroizing<String>,
    pub new_password: Option<Zeroizing<String>>,
}
pub(crate) enum Outcome {
    Connected(Arc<Remote>),
    Change(Zeroizing<String>),
}
#[derive(Serialize)]
struct Credentials<'a> {
    user: &'static str,
    password: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    new_password: Option<&'a str>,
}
impl SignIn {
    pub(crate) fn run(self) -> Result<Outcome> {
        let endpoint = Endpoint::new(self.profile.address, &self.profile.pin)?;
        let mut password = self.password;
        let post = |path: &str, password: &str, new_password: Option<&str>| {
            let body = Zeroizing::new(serde_json::to_vec(&Credentials {
                user: "admin",
                password,
                new_password,
            })?);
            endpoint.post(path, None, &body)
        };
        if let Some(new) = self.new_password {
            let (code, _) = post("/v1/password", &password, Some(&new))?;
            match code {
                200 => password = new,
                400 => {
                    bail!("Utilisez un nouveau mot de passe différent de 15 caractères minimum.")
                }
                _ => return Err(auth_error(code)),
            }
        }
        let (code, body) = post("/v1/login", &password, None)?;
        match code {
            409 => return Ok(Outcome::Change(password)),
            200 => (),
            _ => return Err(auth_error(code)),
        }
        #[derive(Deserialize)]
        struct AccessToken {
            token: String,
        }
        let token = Zeroizing::new(serde_json::from_slice::<AccessToken>(&body)?.token);
        ensure!(
            token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()),
            "Jeton API invalide."
        );
        Ok(Outcome::Connected(Arc::new(Remote::Api(Arc::new(
            Client {
                endpoint,
                token,
                closed: AtomicBool::new(false),
            },
        )))))
    }
}
fn auth_error(code: u16) -> anyhow::Error {
    anyhow!(match code {
        401 => "Identifiant ou mot de passe API incorrect.",
        429 => "Trop de tentatives. Réessayez après une minute.",
        _ => "Service d’authentification indisponible.",
    })
}
impl Client {
    fn read(&self, op: &str, p: Value) -> Result<Value> {
        ensure!(
            allows(op, &p),
            "API en lecture seule. Passez par SSH pour administrer."
        );
        ensure!(!self.closed.load(Ordering::Acquire), "Session API fermée.");
        let (code, body) = self.endpoint.post(
            "/v1/read",
            Some(&self.token),
            &serde_json::to_vec(&json!({"op":op,"payload":p}))?,
        )?;
        match code {
            200 => {}
            401 => {
                self.closed.store(true, Ordering::Release);
                bail!("Session API expirée.")
            }
            403 => bail!("Lecture interdite par l’API."),
            _ => bail!("Relevé API indisponible. Vérifiez le service d’observation."),
        }
        let mut result: Value = serde_json::from_slice(&body)?;
        Ok(result
            .get_mut("value")
            .context("Réponse API incomplète.")?
            .take())
    }
}
impl Remote {
    pub(crate) fn api_address(&self) -> Option<SocketAddr> {
        if let Self::Api(c) = self {
            Some(c.endpoint.address)
        } else {
            None
        }
    }
    pub(crate) fn is_api(&self) -> bool {
        matches!(self, Self::Api(_))
    }
    pub(crate) fn is_observer(&self) -> bool {
        match self {
            Self::Api(_) => true,
            Self::Ssh(r) => r.is_observer(),
        }
    }
    pub(crate) fn expired(&self) -> bool {
        matches!(self,Self::Ssh(r) if r.expired())
    }
    pub(crate) fn activity(&self) {
        if let Self::Ssh(r) = self {
            r.activity()
        }
    }
    pub(crate) fn fingerprint(&self) -> &str {
        match self {
            Self::Ssh(r) => &r.ssh.fingerprint,
            Self::Api(r) => &r.endpoint.pin,
        }
    }
    pub(crate) fn is_closed(&self) -> bool {
        match self {
            Self::Ssh(r) => r.is_closed(),
            Self::Api(r) => r.closed.load(Ordering::Acquire),
        }
    }
    pub(crate) async fn close(&self) {
        match self {
            Self::Ssh(r) => r.close().await,
            Self::Api(c) => {
                if !c.closed.swap(true, Ordering::AcqRel) {
                    let c = c.clone();
                    let _ = task::spawn_blocking(move || {
                        c.endpoint.post("/v1/logout", Some(&c.token), b"{}")
                    })
                    .await;
                }
            }
        }
    }
    pub(crate) async fn call(&self, op: &str, p: Value, emit: Emit) -> Result<Value> {
        match self {
            Self::Ssh(r) => r.call(op, p, emit).await,
            Self::Api(c) => {
                let c = c.clone();
                let name = op.to_owned();
                task::spawn_blocking(move || c.read(&name, p)).await?
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_contains_only_endpoint_and_certificate() {
        let p = Profile {
            address: "127.0.0.1:9443".parse().unwrap(),
            pin: "ab".repeat(32),
        };
        assert_eq!(
            json!(p),
            json!({"address":"127.0.0.1:9443","pin":"ab".repeat(32)})
        );
    }
}
