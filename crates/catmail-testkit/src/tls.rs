use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncRead, AsyncWrite};

/// A self-signed TLS certificate for `localhost` and `127.0.0.1`, generated per test.
#[derive(Clone)]
pub struct TestCert {
    cert: CertificateDer<'static>,
    server_config: Arc<rustls::ServerConfig>,
}

impl TestCert {
    pub fn generate() -> Self {
        let key = rcgen::generate_simple_self_signed(vec!["localhost".into(), "127.0.0.1".into()])
            .expect("generate test certificate");
        let cert = CertificateDer::from(key.cert.der().to_vec());
        let private_key =
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.signing_key.serialize_der()));
        // Match the ring crypto provider used by catmail-proto; rustls 0.23.48 deprecates
        // it because it lacks post-quantum key exchange, which tests do not need.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let server_config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], private_key)
            .expect("server certificate");
        Self {
            cert,
            server_config: Arc::new(server_config),
        }
    }

    /// Returns the DER-encoded certificate that clients must trust to connect.
    pub fn cert_der(&self) -> &[u8] {
        &self.cert
    }

    pub(crate) fn acceptor(&self) -> tokio_rustls::TlsAcceptor {
        tokio_rustls::TlsAcceptor::from(self.server_config.clone())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TlsMode {
    None,
    Implicit,
    StartTls,
}

/// A plaintext or TLS byte stream used by a fake server session.
pub(crate) trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// Locks a fake server's mutex, recovering the inner state if a test panicked while holding it.
pub(crate) fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}
