//! Signed update feed client for Windows Velopack packages.
//!
//! - Fetches `releases.<channel>.json` and its 64-byte Ed25519 signature (`releases.<channel>.json.sig`)
//!   from [`URL`].
//! - Verifies the feed signature with the embedded release public key because Velopack validates
//!   package SHA-256 hashes from the feed without authenticating the feed itself (and packages are
//!   not Authenticode-signed).
//! - Uses the OS certificate store instead of `webpki` roots. Built on all platforms for unit
//!   tests; used only on Windows. See `docs/architecture/packaging.md`.

use std::io::{self, Read as _, Write as _};
use std::path::Path;
use std::time::Duration;

use ring::signature::{ED25519, UnparsedPublicKey};
use ureq::tls::{RootCerts, TlsConfig};

/// Base URL where installed Windows apps check for updates; package filenames come from the feed.
pub const URL: &str = "https://catmail.yangkx.net/windows/";

/// Environment variable overriding [`URL`] for local feed testing (must still use the release signing key).
pub const URL_VAR: &str = "CATMAIL_UPDATE_FEED";

/// Ed25519 public key matching `WINDOWS_FEED_PRIVATE_KEY` (`wvoKOYjBaXl9ZjbTIorKcOmw0dSvMk0TMMI2/t0lJ/U=`
/// in base64; verified against `packaging/windows/catmail-feed.pem` during packaging).
/// Rotating keys requires shipping a release that trusts both keys first.
const KEY: [u8; 32] = [
    0xc2, 0xfa, 0x0a, 0x39, 0x88, 0xc1, 0x69, 0x79, 0x7d, 0x66, 0x36, 0xd3, 0x22, 0x8a, 0xca, 0x70,
    0xe9, 0xb0, 0xd1, 0xd4, 0xaf, 0x32, 0x4d, 0x13, 0x30, 0xc2, 0x36, 0xfe, 0xdd, 0x25, 0x27, 0xf5,
];

/// Maximum accepted feed size in bytes.
const MAX_FEED_LEN: u64 = 4 * 1024 * 1024;
/// Expected byte length of an Ed25519 signature.
const SIGNATURE_LEN: usize = 64;

#[derive(Debug, thiserror::Error)]
pub enum FeedError {
    #[error(transparent)]
    Http(#[from] ureq::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("the update feed isn't signed with catmail's key")]
    Signature,
    #[error("the update feed names {0:?}, which isn't a file next to it")]
    Name(String),
}

/// Client for reading a signed update feed and downloading its packages.
pub struct Feed {
    /// Base URL ending in `/` so relative filenames append cleanly.
    base: String,
    key: [u8; 32],
    agent: ureq::Agent,
}

impl Feed {
    /// Creates a feed client targeting [`URL`] or the [`URL_VAR`] override.
    pub fn new() -> Self {
        let base = std::env::var(URL_VAR)
            .ok()
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| URL.to_owned());
        Self::at(base, KEY)
    }

    /// Creates a feed client targeting `base` and verifying signatures with `key`.
    pub(super) fn at(base: String, key: [u8; 32]) -> Self {
        let base = if base.ends_with('/') {
            base
        } else {
            base + "/"
        };
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .user_agent(concat!("catmail/", env!("CARGO_PKG_VERSION")))
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            // Keep per-read timeouts bounded so stalled package downloads fail promptly.
            .timeout_per_read(Some(Duration::from_secs(60)))
            .build()
            .into();
        Self { base, key, agent }
    }

    /// Fetches and signature-verifies the release feed for `channel`.
    pub fn releases(&self, channel: &str) -> Result<Vec<u8>, FeedError> {
        let name = format!("releases.{channel}.json");
        let feed = self.get(&name, MAX_FEED_LEN)?;
        // Read one extra byte beyond `SIGNATURE_LEN` so oversized signatures fail verification instead of truncating.
        let signature = self.get(&format!("{name}.sig"), SIGNATURE_LEN as u64 + 1)?;
        verify(&feed, &signature, &self.key)?;
        Ok(feed)
    }

    /// Downloads package `name` to `to`, invoking `progress` with completion percentages when the
    /// server provides `Content-Length`. Callers remain responsible for verifying the package checksum.
    pub fn download(
        &self,
        name: &str,
        to: &Path,
        mut progress: impl FnMut(u8),
    ) -> Result<(), FeedError> {
        let mut response = self.agent.get(self.url(name)?).call()?;
        let len = response.body().content_length().filter(|&len| len > 0);
        let mut body = response.body_mut().with_config().limit(u64::MAX).reader();
        let mut file = std::fs::File::create(to)?;
        let mut buffer = vec![0; 64 * 1024];
        let mut done = 0_u64;
        loop {
            let read = body.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            file.write_all(&buffer[..read])?;
            done += read as u64;
            if let Some(len) = len {
                progress((done.saturating_mul(100) / len).min(100) as u8);
            }
        }
        file.sync_all()?;
        Ok(())
    }

    fn get(&self, name: &str, max_len: u64) -> Result<Vec<u8>, FeedError> {
        let mut response = self.agent.get(self.url(name)?).call()?;
        Ok(response
            .body_mut()
            .with_config()
            .limit(max_len)
            .read_to_vec()?)
    }

    /// Resolves `name` next to the feed base URL, rejecting paths or URLs that could escape the directory.
    fn url(&self, name: &str) -> Result<String, FeedError> {
        let plain = !name.is_empty()
            && !name.starts_with('.')
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
        if !plain {
            return Err(FeedError::Name(name.to_owned()));
        }
        Ok(format!("{}{name}", self.base))
    }
}

/// Verifies that `signature` is a valid Ed25519 signature over `feed` for `key`.
fn verify(feed: &[u8], signature: &[u8], key: &[u8; 32]) -> Result<(), FeedError> {
    UnparsedPublicKey::new(&ED25519, key)
        .verify(feed, signature)
        .map_err(|_| FeedError::Signature)
}

/// Mock HTTP feed server and Ed25519 test key helpers used by `feed` and `windows` tests.
#[cfg(test)]
pub(super) mod testing {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use catmail_testkit::{FakeHttp, Reply, response};
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair as _};

    /// Generates a fresh Ed25519 key pair for tests.
    pub fn key_pair() -> Ed25519KeyPair {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
    }

    pub fn public(pair: &Ed25519KeyPair) -> [u8; 32] {
        pair.public_key().as_ref().try_into().unwrap()
    }

    /// Returns `(sig_name, sig_bytes)` and `(feed_name, feed_bytes)` signed by `pair`.
    pub fn signed(channel: &str, feed: &[u8], pair: &Ed25519KeyPair) -> [(String, Vec<u8>); 2] {
        let name = format!("releases.{channel}.json");
        let signature = pair.sign(feed).as_ref().to_vec();
        [(format!("{name}.sig"), signature), (name, feed.to_vec())]
    }

    type Files = HashMap<String, Vec<u8>>;

    /// In-memory HTTP file server whose served files tests can swap dynamically.
    pub struct Server {
        pub base: String,
        files: Arc<Mutex<Files>>,
    }

    impl Server {
        /// Replaces all served files with `files`.
        pub fn put(&self, files: impl IntoIterator<Item = (String, Vec<u8>)>) {
            *self.files.lock().unwrap() = files.into_iter().collect();
        }
    }

    /// Starts a test HTTP server on a dedicated runtime thread serving `files` (404 for unknown paths).
    pub fn serving(files: impl IntoIterator<Item = (String, Vec<u8>)>) -> Server {
        let files = Arc::new(Mutex::new(files.into_iter().collect::<Files>()));
        let served = files.clone();
        let (sent, base) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let server = FakeHttp::start(move |path| {
                    let files = served.lock().unwrap();
                    Reply::Send(match files.get(path.trim_start_matches('/')) {
                        Some(body) => response("200 OK", &[], body),
                        None => response("404 Not Found", &[], b""),
                    })
                })
                .await;
                sent.send(server.url("/")).unwrap();
                std::future::pending::<()>().await;
            });
        });
        Server {
            base: base.recv().unwrap(),
            files,
        }
    }

    /// Starts a static test HTTP server for `files` and returns its base URL.
    pub fn serve(files: impl IntoIterator<Item = (String, Vec<u8>)>) -> String {
        serving(files).base
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;

    use super::testing::{key_pair, public, serve, signed};
    use super::*;

    const FEED: &[u8] = br#"{"Assets":[]}"#;

    /// Reads a file from `packaging/windows/` with normalized `\n` line endings.
    fn packaging(name: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packaging/windows")
            .join(name);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
            .replace("\r\n", "\n")
    }

    #[test]
    fn the_key_is_the_one_the_release_signs_with() {
        // Verify that `KEY` matches both the doc comment and `packaging/windows/catmail-feed.pem`.
        let base64 = base64::engine::general_purpose::STANDARD.encode(KEY);
        assert_eq!(base64, "wvoKOYjBaXl9ZjbTIorKcOmw0dSvMk0TMMI2/t0lJ/U=");
        // Prepend the 12-byte Ed25519 SPKI DER header (`MCowBQYDK2VwAyEA` in base64) to match the PEM file.
        let pem = format!(
            "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA{base64}\n-----END PUBLIC KEY-----\n"
        );
        assert_eq!(packaging("catmail-feed.pem"), pem);
    }

    #[test]
    fn the_packaging_checks_the_feed_where_apps_read_it() {
        let script = packaging("update-windows-feed.sh");
        assert!(script.contains(&format!("\nurl={URL}\n")));
    }

    #[test]
    fn a_feed_signed_with_the_key_is_read() {
        let pair = key_pair();
        let base = serve(signed("win-x64", FEED, &pair));
        // Omit the trailing slash to verify override normalization.
        let read = Feed::at(base.trim_end_matches('/').to_owned(), public(&pair));
        assert_eq!(read.releases("win-x64").unwrap(), FEED);
    }

    #[test]
    fn a_feed_changed_or_signed_otherwise_is_refused() {
        let (pair, other) = (key_pair(), key_pair());
        let [signature, _] = signed("win-x64", FEED, &pair);
        let changed = (
            "releases.win-x64.json".to_owned(),
            br#"{"Assets":[{}]}"#.to_vec(),
        );
        let base = serve(
            [signature, changed]
                .into_iter()
                .chain(signed("win-arm64", FEED, &other)),
        );
        let read = Feed::at(base, public(&pair));
        assert!(matches!(
            read.releases("win-x64"),
            Err(FeedError::Signature)
        ));
        assert!(matches!(
            read.releases("win-arm64"),
            Err(FeedError::Signature)
        ));
    }

    #[test]
    fn a_feed_without_its_signature_is_refused() {
        let pair = key_pair();
        let [_, feed] = signed("win-x64", FEED, &pair);
        let read = Feed::at(serve([feed]), public(&pair));
        assert!(matches!(read.releases("win-x64"), Err(FeedError::Http(_))));
    }

    #[test]
    fn a_signature_with_more_after_it_is_refused() {
        let pair = key_pair();
        let [(name, mut signature), feed] = signed("win-x64", FEED, &pair);
        signature.push(0);
        let read = Feed::at(serve([(name, signature), feed]), public(&pair));
        assert!(read.releases("win-x64").is_err());
    }

    #[test]
    fn packages_are_downloaded_with_their_progress() {
        let package: Vec<u8> = (0..300_000_u32).map(|i| i as u8).collect();
        let name = "catmail-0.2.0-win-x64-full.nupkg";
        let base = serve([(name.to_owned(), package.clone())]);
        let read = Feed::at(base, public(&key_pair()));
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("catmail-0.2.0-win-x64-full.partial");
        let mut told = Vec::new();
        read.download(name, &to, |p| told.push(p)).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), package);
        assert_eq!(told.last(), Some(&100));
        assert!(told.is_sorted(), "{told:?}");
        assert!(
            read.download("missing.nupkg", &to, |_| {}).is_err(),
            "a 404 fails"
        );
    }

    #[test]
    fn only_files_next_to_the_feed_are_fetched() {
        let read = Feed::at("https://example.invalid/windows/".into(), KEY);
        assert_eq!(
            read.url("catmail-0.2.0-win-x64-delta.nupkg").unwrap(),
            "https://example.invalid/windows/catmail-0.2.0-win-x64-delta.nupkg"
        );
        for name in [
            "",
            "../secret",
            "a/b.nupkg",
            r"a\b.nupkg",
            ".hidden",
            "https://elsewhere/x",
            "a?b",
        ] {
            assert!(
                matches!(read.url(name), Err(FeedError::Name(_))),
                "{name:?}"
            );
        }
    }
}
