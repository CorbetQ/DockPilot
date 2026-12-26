//! One HTTPS request per connection. No redirects, cookies, compression, proxy
//! discovery or plaintext fallback. The server and app share the same limits.
use anyhow::{Context, Result, bail, ensure};
use rustls::client::{
    WebPkiServerVerifier,
    danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, Error, RootCertStore, ServerConnection,
    SignatureScheme, StreamOwned,
};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

pub const TLS_NAME: &str = "dockpilot.invalid";
pub const MAX_RESPONSE: usize = 32 * 1024 * 1024;
const MAX_REQUEST: usize = 2 * 1024 * 1024;
const HEADER: usize = 4096;

pub fn allows(op: &str, p: &Value) -> bool {
    matches!(
        op,
        "inventory"
            | "live"
            | "history"
            | "storage"
            | "alertSnapshot"
            | "incidents"
            | "checkUpdates"
    ) || (op == "collector" && p["action"] == "status")
}

pub fn fingerprint(der: &[u8]) -> String {
    format!("{:x}", Sha256::digest(der))
}

#[derive(Debug)]
struct Pinned(String);
impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        // Only the exact, out-of-band pinned self-signed certificate can be a
        // trust anchor. Keep WebPKI validity, EKU and SAN checks as well.
        if !chain.is_empty() || fingerprint(end) != self.0 {
            return Err(Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ));
        }
        let mut store = RootCertStore::empty();
        store.add(end.clone().into_owned())?;
        WebPkiServerVerifier::builder_with_provider(Arc::new(store), Arc::new(provider()))
            .build()
            .map_err(|_| Error::General("Certificat API invalide".into()))?
            .verify_server_cert(end, chain, name, ocsp, now)
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("TLS 1.3 requis".into()))
    }
    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature(
            msg,
            cert,
            sig,
            &provider().signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

struct Deadline(TcpStream, Instant);
impl Deadline {
    fn remaining(&self) -> io::Result<Duration> {
        self.1
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(io::ErrorKind::TimedOut.into())
    }
}
impl Read for Deadline {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.set_read_timeout(Some(self.remaining()?))?;
        self.0.read(buf)
    }
}
impl Write for Deadline {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.set_write_timeout(Some(self.remaining()?))?;
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

fn header(r: &mut impl Read) -> Result<Zeroizing<Vec<u8>>> {
    let mut buf = Zeroizing::new(Vec::new());
    for _ in 0..HEADER {
        let mut b = [0];
        r.read_exact(&mut b)?;
        buf.push(b[0]);
        if buf.ends_with(b"\r\n\r\n") {
            return Ok(buf);
        }
    }
    bail!("En-tête HTTP trop long.")
}

fn field<'a>(headers: &[httparse::Header<'a>], key: &str) -> Result<Option<&'a str>> {
    let mut matching = headers.iter().filter(|h| h.name.eq_ignore_ascii_case(key));
    let first = matching.next();
    ensure!(matching.next().is_none(), "En-tête HTTP répété.");
    first
        .map(|h| std::str::from_utf8(h.value))
        .transpose()
        .map_err(Into::into)
}

fn body(
    headers: &[httparse::Header],
    r: &mut impl Read,
    limit: usize,
) -> Result<Zeroizing<Vec<u8>>> {
    ensure!(
        field(headers, "Transfer-Encoding")?.is_none()
            && field(headers, "Content-Encoding")?.is_none()
            && field(headers, "Content-Type")? == Some("application/json"),
        "Encodage HTTP refusé."
    );
    let len = field(headers, "Content-Length")?.context("Longueur absente.")?;
    ensure!(
        len.bytes().all(|b| b.is_ascii_digit()),
        "Longueur invalide."
    );
    let size = len.parse::<usize>()?;
    ensure!(size <= limit, "Taille limite dépassée.");
    let mut out = Zeroizing::new(vec![0; size]);
    r.read_exact(&mut out)?;
    Ok(out)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub op: String,
    pub payload: Value,
}

pub struct Request<'a> {
    pub path: &'a str,
    pub token: Option<&'a str>,
    pub body: &'a [u8],
}
pub type Reply = (u16, Zeroizing<Vec<u8>>);

fn receive(
    stream: &mut (impl Read + Write),
    handler: impl FnOnce(Request<'_>) -> Reply,
) -> Result<Reply> {
    let data = header(stream)?;
    let mut headers = [httparse::EMPTY_HEADER; 24];
    let mut request = httparse::Request::new(&mut headers);
    ensure!(
        request.parse(&data)?.is_complete()
            && request.method == Some("POST")
            && request.version == Some(1),
        "Requête refusée."
    );
    let h = request.headers;
    ensure!(
        field(h, "Host")?.is_some()
            && field(h, "Origin")?.is_none()
            && field(h, "Expect")?.is_none(),
        "Origine ou requête refusée."
    );
    let path = request.path.context("Route manquante.")?;
    let token = field(h, "Authorization")?.and_then(|v| v.strip_prefix("Bearer "));
    let limit = if path == "/v1/read" {
        MAX_REQUEST
    } else {
        8192
    };
    let payload = body(h, stream, limit)?;
    Ok(handler(Request {
        path,
        token,
        body: &payload,
    }))
}

pub fn serve(
    tcp: TcpStream,
    conn: ServerConnection,
    handler: impl FnOnce(Request<'_>) -> Reply,
) -> Result<()> {
    let mut tls = StreamOwned::new(conn, Deadline(tcp, Instant::now() + Duration::from_secs(8)));
    let (code, body) =
        receive(&mut tls, handler).unwrap_or_else(|_| (400, Zeroizing::new(b"{}".to_vec())));
    ensure!(body.len() <= MAX_RESPONSE, "Réponse trop longue.");
    tls.sock.1 = Instant::now() + Duration::from_secs(10);
    let status = match code {
        200 => "OK",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Bad Request",
    };
    write!(
        tls,
        "HTTP/1.1 {code} {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\r\n",
        body.len()
    )?;
    tls.write_all(&body)?;
    tls.conn.send_close_notify();
    tls.flush()?;
    Ok(())
}

pub struct Endpoint {
    pub address: SocketAddr,
    pub pin: String,
    tls: Arc<ClientConfig>,
}
impl Endpoint {
    pub fn new(address: SocketAddr, pin: &str) -> Result<Self> {
        let pin = pin.replace([' ', ':'], "").to_ascii_lowercase();
        ensure!(
            address.port() != 0 && !address.ip().is_unspecified() && !address.ip().is_multicast(),
            "Adresse API invalide."
        );
        ensure!(
            pin.len() == 64 && pin.bytes().all(|b| b.is_ascii_hexdigit()),
            "Empreinte SHA-256 du certificat attendue (64 caractères)."
        );
        let tls = ClientConfig::builder_with_provider(Arc::new(provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned(pin.clone())))
            .with_no_client_auth();
        Ok(Self {
            address,
            pin,
            tls: Arc::new(tls),
        })
    }
    pub fn post(&self, path: &str, token: Option<&str>, data: &[u8]) -> Result<Reply> {
        ensure!(
            matches!(
                path,
                "/v1/login" | "/v1/password" | "/v1/read" | "/v1/logout"
            ) && data.len() <= MAX_REQUEST,
            "Requête API invalide."
        );
        let tcp = TcpStream::connect_timeout(&self.address, Duration::from_secs(6))
            .context("API inaccessible. Vérifiez le réseau privé, le port et le service.")?;
        let conn = ClientConnection::new(self.tls.clone(), ServerName::try_from(TLS_NAME)?)?;
        let mut tls = StreamOwned::new(
            conn,
            Deadline(tcp, Instant::now() + Duration::from_secs(10)),
        );
        while tls.conn.is_handshaking() {
            tls.conn.complete_io(&mut tls.sock).context(
                "Identité TLS de l’API non vérifiée. Contrôlez l’empreinte sur le serveur.",
            )?;
        }
        tls.sock.1 =
            Instant::now() + Duration::from_secs(if path == "/v1/read" { 125 } else { 20 });
        write!(
            tls,
            "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
            self.address,
            data.len()
        )?;
        if let Some(bearer) = token {
            ensure!(
                !bearer.is_empty()
                    && bearer.len() <= 256
                    && bearer.bytes().all(|b| b.is_ascii_hexdigit()),
                "Jeton API invalide."
            );
            write!(tls, "Authorization: Bearer {bearer}\r\n")?;
        }
        tls.write_all(b"\r\n")?;
        tls.write_all(data)?;
        tls.flush()?;
        let data = header(&mut tls)?;
        let mut headers = [httparse::EMPTY_HEADER; 16];
        let mut response = httparse::Response::new(&mut headers);
        ensure!(
            response.parse(&data)?.is_complete() && response.version == Some(1),
            "Réponse API invalide."
        );
        Ok((
            response.code.context("Statut absent.")?,
            body(response.headers, &mut tls, MAX_RESPONSE)?,
        ))
    }
}

// Same portable backend as russh on ARM64 Android, Windows and musl.
// TLS 1.3 only. This backend currently lacks hybrid post-quantum key exchange.
#[allow(deprecated)]
pub fn provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_or_ambiguous_requests_never_dispatch() {
        for extra in [
            "Origin: https://example.net",
            "Content-Length: 2",
            "Transfer-Encoding: chunked",
            "Authorization: Bearer 1\r\nAuthorization: Bearer 2",
            "Content-Encoding: gzip",
        ] {
            let mut reader=io::Cursor::new(format!("POST /v1/read HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 2\r\n{extra}\r\n\r\n{{}}").into_bytes());
            assert!(receive(&mut reader, |_| panic!("invalid request")).is_err());
        }
    }
}
