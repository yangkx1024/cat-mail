use std::sync::Arc;

use rustls::ClientConfig;
use rustls::pki_types::CertificateDer;
use rustls_platform_verifier::Verifier;

/// Builds a `rustls` `CryptoProvider` backed by `ring` instead of `aws-lc-rs` (which needs CMake
/// and NASM on Windows). `rustls` 0.23.48 deprecates `ring` because it lacks post-quantum key
/// exchange, so suppress the warning.
#[allow(deprecated)]
fn ring_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// Shared TLS configuration for server certificate verification. Cheap to clone.
#[derive(Clone)]
pub struct TlsConfig(Arc<ClientConfig>);

impl TlsConfig {
    /// Uses the OS trust store and verifier so enterprise CAs are honored like the browser.
    pub fn platform() -> Result<Self, rustls::Error> {
        let provider = Arc::new(ring_provider());
        let verifier = Verifier::new(provider.clone())?;
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .dangerous() // Safe: installs the platform certificate verifier, not a permissive stub.
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        Ok(Self(Arc::new(config)))
    }

    /// Trusts only the given DER-encoded `roots` (for example, a self-signed test server).
    pub fn with_roots_only<'a>(
        roots: impl IntoIterator<Item = &'a [u8]>,
    ) -> Result<Self, rustls::Error> {
        let mut store = rustls::RootCertStore::empty();
        for root in roots {
            store.add(CertificateDer::from(root.to_vec()))?;
        }
        let config = ClientConfig::builder_with_provider(Arc::new(ring_provider()))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(store)
            .with_no_client_auth();
        Ok(Self(Arc::new(config)))
    }

    pub(crate) fn connector(&self) -> tokio_rustls::TlsConnector {
        tokio_rustls::TlsConnector::from(self.0.clone())
    }

    /// Returns a cloned `ClientConfig` by value for `reqwest`.
    pub(crate) fn client_config(&self) -> ClientConfig {
        (*self.0).clone()
    }
}

impl std::fmt::Debug for TlsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsConfig").finish_non_exhaustive()
    }
}
