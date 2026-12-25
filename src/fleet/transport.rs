//! TLS transport for agent/collector communication.
//!
//! `rustls` provides the TLS implementation; this module only wires it to
//! blocking `std::net` sockets and manages the collector's local CA material.
//! There is no plaintext fallback: if TLS cannot be configured the service
//! refuses to start.

use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
};

use super::identity::write_private;
use super::net::{self, DeadlineStream};

/// Longest time one agent connection may take, whatever its transfer rate.
pub const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("certificate generation failed: {0}")]
    Generate(String),
    #[error("certificate material {0} could not be read: {1}")]
    Read(PathBuf, std::io::Error),
    #[error("certificate material {0} could not be written: {1}")]
    Write(PathBuf, std::io::Error),
    #[error("certificate or key is invalid: {0}")]
    Invalid(String),
    #[error("server name {0:?} is invalid")]
    InvalidServerName(String),
    #[error("connection to {0} failed: {1}")]
    Connect(String, std::io::Error),
    #[error("TLS handshake failed: {0}")]
    Handshake(String),
}

/// Paths of the collector's local PKI material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkiPaths {
    pub ca_certificate: PathBuf,
    pub server_certificate: PathBuf,
    pub server_key: PathBuf,
}

impl PkiPaths {
    /// Conventional layout below a data directory.
    pub fn under(directory: &Path) -> Self {
        Self {
            ca_certificate: directory.join("ca.pem"),
            server_certificate: directory.join("collector.pem"),
            server_key: directory.join("collector-key.pem"),
        }
    }

    fn any_existing(&self) -> Option<&Path> {
        [
            &self.ca_certificate,
            &self.server_certificate,
            &self.server_key,
        ]
        .into_iter()
        .find(|path| path.exists())
        .map(PathBuf::as_path)
    }

    pub fn all_exist(&self) -> bool {
        self.ca_certificate.exists() && self.server_certificate.exists() && self.server_key.exists()
    }
}

/// Generate a collector CA and a server certificate if they do not exist.
///
/// Existing material is never overwritten, so enrolled agents keep trusting
/// the same CA across collector restarts. An incomplete set is an error: the
/// CA key is not stored, so replacing one file means replacing the CA.
pub fn ensure_pki(paths: &PkiPaths, server_name: &str) -> Result<(), TransportError> {
    if paths.all_exist() {
        return Ok(());
    }
    if let Some(existing) = paths.any_existing() {
        return Err(TransportError::Generate(format!(
            "{} exists but other TLS files are missing; restore them, or move it away to create \
             a new CA and distribute it to every agent",
            existing.display()
        )));
    }
    let directory = paths
        .ca_certificate
        .parent()
        .ok_or_else(|| TransportError::Generate("CA path has no parent directory".into()))?;
    fs::create_dir_all(directory)
        .map_err(|error| TransportError::Write(directory.into(), error))?;

    let ca_key =
        rcgen::KeyPair::generate().map_err(|error| TransportError::Generate(error.to_string()))?;
    let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new())
        .map_err(|error| TransportError::Generate(error.to_string()))?;
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "HardwareScope Collector CA");
    let ca_certificate = ca_params
        .self_signed(&ca_key)
        .map_err(|error| TransportError::Generate(error.to_string()))?;

    let server_key =
        rcgen::KeyPair::generate().map_err(|error| TransportError::Generate(error.to_string()))?;
    let mut server_params = rcgen::CertificateParams::new(vec![server_name.to_string()])
        .map_err(|error| TransportError::Generate(error.to_string()))?;
    server_params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "HardwareScope Collector");
    let server_certificate = server_params
        .signed_by(
            &server_key,
            &rcgen::Issuer::from_params(&ca_params, &ca_key),
        )
        .map_err(|error| TransportError::Generate(error.to_string()))?;

    write_private(&paths.server_key, server_key.serialize_pem().as_bytes())
        .map_err(|error| TransportError::Generate(error.to_string()))?;
    fs::write(&paths.ca_certificate, ca_certificate.pem())
        .map_err(|error| TransportError::Write(paths.ca_certificate.clone(), error))?;
    fs::write(&paths.server_certificate, server_certificate.pem())
        .map_err(|error| TransportError::Write(paths.server_certificate.clone(), error))?;
    Ok(())
}

fn load_certificates(
    path: &Path,
) -> Result<Vec<rustls::pki_types::CertificateDer<'static>>, TransportError> {
    let file = fs::File::open(path).map_err(|error| TransportError::Read(path.into(), error))?;
    let mut reader = BufReader::new(file);
    let certificates: Vec<_> = rustls_pemfile::certs(&mut reader)
        .collect::<Result<_, _>>()
        .map_err(|error| TransportError::Invalid(error.to_string()))?;
    if certificates.is_empty() {
        return Err(TransportError::Invalid(format!(
            "{} contains no certificates",
            path.display()
        )));
    }
    Ok(certificates)
}

/// Build the collector's TLS server configuration.
#[allow(deprecated)] // rustls deprecates the ring provider without post-quantum support; ring is the only provider this build enables.
pub fn server_config(paths: &PkiPaths) -> Result<Arc<ServerConfig>, TransportError> {
    let certificates = load_certificates(&paths.server_certificate)?;
    let key_file = fs::File::open(&paths.server_key)
        .map_err(|error| TransportError::Read(paths.server_key.clone(), error))?;
    let mut reader = BufReader::new(key_file);
    let key = rustls_pemfile::private_key(&mut reader)
        .map_err(|error| TransportError::Invalid(error.to_string()))?
        .ok_or_else(|| TransportError::Invalid("server key file contains no key".into()))?;
    let config = ServerConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|error| TransportError::Invalid(error.to_string()))?
    .with_no_client_auth()
    .with_single_cert(certificates, key)
    .map_err(|error| TransportError::Invalid(error.to_string()))?;
    Ok(Arc::new(config))
}

/// Build an agent TLS client configuration that trusts only the collector CA.
#[allow(deprecated)] // See server_config.
pub fn client_config(ca_certificate: &Path) -> Result<Arc<ClientConfig>, TransportError> {
    let certificates = load_certificates(ca_certificate)?;
    let mut roots = RootCertStore::empty();
    let (added, ignored) = roots.add_parsable_certificates(certificates);
    if added == 0 || ignored > 0 {
        return Err(TransportError::Invalid(
            "collector CA certificate could not be trusted".into(),
        ));
    }
    let config = ClientConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|error| TransportError::Invalid(error.to_string()))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(Arc::new(config))
}

fn parse_server_name(name: &str) -> Result<ServerName<'static>, TransportError> {
    ServerName::try_from(name.to_string())
        .map_err(|_| TransportError::InvalidServerName(name.to_string()))
}

/// Connect to the collector and complete the TLS handshake.
pub fn connect(
    address: &str,
    config: Arc<ClientConfig>,
    server_name: &str,
    timeout: Duration,
) -> Result<StreamOwned<ClientConnection, DeadlineStream>, TransportError> {
    let stream = net::connect(address, timeout)
        .map_err(|error| TransportError::Connect(address.to_string(), error))?;
    stream
        .set_nodelay(true)
        .map_err(|error| TransportError::Connect(address.to_string(), error))?;
    let stream = DeadlineStream::new(stream, timeout, timeout.max(EXCHANGE_TIMEOUT));
    let connection = ClientConnection::new(config, parse_server_name(server_name)?)
        .map_err(|error| TransportError::Handshake(error.to_string()))?;
    Ok(StreamOwned::new(connection, stream))
}

/// Accept a TLS connection on an already-connected socket. The handshake runs
/// on first use, so the stream's deadline covers it as well.
pub fn accept(
    stream: DeadlineStream,
    config: Arc<ServerConfig>,
) -> Result<StreamOwned<ServerConnection, DeadlineStream>, TransportError> {
    let connection = ServerConnection::new(config)
        .map_err(|error| TransportError::Handshake(error.to_string()))?;
    Ok(StreamOwned::new(connection, stream))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn pki_is_generated_once_and_reused() {
        let directory = TempDir::new().unwrap();
        let paths = PkiPaths::under(directory.path());
        ensure_pki(&paths, "localhost").unwrap();
        assert!(paths.all_exist());
        let first = fs::read(&paths.ca_certificate).unwrap();
        ensure_pki(&paths, "localhost").unwrap();
        assert_eq!(first, fs::read(&paths.ca_certificate).unwrap());
        // Both configurations build from the generated material.
        server_config(&paths).unwrap();
        client_config(&paths.ca_certificate).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&paths.server_key)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn an_incomplete_pki_is_never_replaced() {
        let directory = TempDir::new().unwrap();
        let paths = PkiPaths::under(directory.path());
        ensure_pki(&paths, "localhost").unwrap();
        let ca = fs::read(&paths.ca_certificate).unwrap();
        fs::remove_file(&paths.server_certificate).unwrap();
        assert!(ensure_pki(&paths, "localhost").is_err());
        assert_eq!(ca, fs::read(&paths.ca_certificate).unwrap());
        assert!(!paths.server_certificate.exists());
    }

    #[test]
    fn missing_ca_is_an_error_not_a_plaintext_fallback() {
        let directory = TempDir::new().unwrap();
        let paths = PkiPaths::under(directory.path());
        assert!(server_config(&paths).is_err());
        assert!(client_config(&paths.ca_certificate).is_err());
    }

    #[test]
    fn tls_round_trip_on_loopback() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let directory = TempDir::new().unwrap();
        let paths = PkiPaths::under(directory.path());
        ensure_pki(&paths, "localhost").unwrap();
        let server = server_config(&paths).unwrap();
        let client = client_config(&paths.ca_certificate).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();

        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let stream =
                DeadlineStream::new(stream, Duration::from_secs(5), Duration::from_secs(5));
            let mut tls = accept(stream, server).unwrap();
            let mut buffer = [0u8; 5];
            tls.read_exact(&mut buffer).unwrap();
            tls.write_all(&buffer).unwrap();
            tls.flush().unwrap();
        });

        let mut tls = connect(&address, client, "localhost", Duration::from_secs(5)).unwrap();
        tls.write_all(b"hello").unwrap();
        tls.flush().unwrap();
        let mut response = [0u8; 5];
        tls.read_exact(&mut response).unwrap();
        assert_eq!(&response, b"hello");
        handle.join().unwrap();
    }

    #[test]
    fn wrong_server_name_fails_verification() {
        use std::net::TcpListener;

        let directory = TempDir::new().unwrap();
        let paths = PkiPaths::under(directory.path());
        ensure_pki(&paths, "localhost").unwrap();
        let server = server_config(&paths).unwrap();
        let client = client_config(&paths.ca_certificate).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let stream =
                DeadlineStream::new(stream, Duration::from_secs(5), Duration::from_secs(5));
            // Drive the handshake so the client really sees the certificate.
            use std::io::Read;
            let _ = accept(stream, server).unwrap().read(&mut [0u8; 1]);
        });
        let mut stream = connect(
            &address,
            client,
            "not-the-collector",
            Duration::from_secs(5),
        )
        .unwrap();
        use std::io::Write;
        let error = stream.write_all(b"x").unwrap_err().to_string();
        assert!(error.contains("invalid peer certificate"), "{error}");
        drop(stream);
        handle.join().unwrap();
    }
}
