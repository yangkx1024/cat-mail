use secrecy::zeroize::Zeroizing;
use secrecy::{ExposeSecret, SecretString};

/// Credentials shared by IMAP and SMTP: a username and its [`Secret`].
///
/// Secrets use [`SecretString`] so they are zeroed on drop and omitted from `Debug` output;
/// bytes already written to the socket are out of reach.
#[derive(Clone, Debug)]
pub struct Credentials {
    pub username: String,
    pub secret: Secret,
}

/// Authentication secret determining which protocol mechanism is used.
#[derive(Clone, Debug)]
pub enum Secret {
    /// Password sent via SASL `PLAIN` if advertised, or IMAP `LOGIN` / SMTP `AUTH LOGIN`.
    Password(SecretString),
    /// OAuth 2.0 access token sent via SASL `XOAUTH2`.
    Bearer(SecretString),
}

/// Compares secrets of the same variant by exposed value.
impl PartialEq for Secret {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Password(a), Self::Password(b)) | (Self::Bearer(a), Self::Bearer(b)) => {
                a.expose_secret() == b.expose_secret()
            }
            _ => false,
        }
    }
}

impl Credentials {
    pub fn password(username: impl Into<String>, password: SecretString) -> Self {
        Self {
            username: username.into(),
            secret: Secret::Password(password),
        }
    }

    pub fn bearer(username: impl Into<String>, token: SecretString) -> Self {
        Self {
            username: username.into(),
            secret: Secret::Bearer(token),
        }
    }

    /// Selects the authentication mechanism using `offers` to check server SASL capabilities.
    ///
    /// Bearer tokens require `XOAUTH2` and never fall back; passwords prefer `PLAIN` and
    /// otherwise fall back to protocol-native login commands. Returns the missing mechanism name
    /// on error.
    pub(crate) fn login(&self, offers: impl Fn(&str) -> bool) -> Result<Login<'_>, &'static str> {
        let username = self.username.as_str();
        match &self.secret {
            Secret::Bearer(token) if offers("XOAUTH2") => Ok(Login::Sasl(Sasl {
                mechanism: "XOAUTH2",
                initial: sasl_xoauth2(username, token),
            })),
            Secret::Bearer(_) => Err("XOAUTH2"),
            Secret::Password(password) if offers("PLAIN") => Ok(Login::Sasl(Sasl {
                mechanism: "PLAIN",
                initial: sasl_plain(username, password),
            })),
            Secret::Password(password) => Ok(Login::Password(username, password)),
        }
    }
}

/// Authentication method chosen by [`Credentials::login`].
pub(crate) enum Login<'a> {
    Sasl(Sasl),
    /// Username and password for protocol-native login (IMAP `LOGIN` or SMTP `AUTH LOGIN`) when
    /// SASL `PLAIN` is unavailable.
    Password(&'a str, &'a SecretString),
}

/// SASL mechanism (RFC 4422) and its unencoded initial response for IMAP `AUTHENTICATE` and SMTP
/// `AUTH`.
pub(crate) struct Sasl {
    pub mechanism: &'static str,
    /// Raw initial response before base64 encoding.
    pub initial: Zeroizing<Vec<u8>>,
}

impl Sasl {
    /// Returns the cancellation or error-acknowledgment response after a server rejects the
    /// initial SASL exchange.
    ///
    /// For `XOAUTH2`, the server sends a JSON error challenge and expects an empty line before
    /// rejecting; all other mechanisms send `*` (causing IMAP `BAD` or SMTP `501`).
    pub fn after_refusal(&self) -> &'static str {
        match self.mechanism {
            "XOAUTH2" => "",
            _ => "*",
        }
    }
}

/// Builds the SASL `PLAIN` initial response (RFC 4616): `\0<username>\0<password>` (empty
/// authorization identity).
fn sasl_plain(username: &str, password: &SecretString) -> Zeroizing<Vec<u8>> {
    let password = password.expose_secret();
    let mut out = Zeroizing::new(Vec::with_capacity(username.len() + password.len() + 2));
    out.push(0);
    out.extend_from_slice(username.as_bytes());
    out.push(0);
    out.extend_from_slice(password.as_bytes());
    out
}

/// Builds the SASL `XOAUTH2` initial response (`user=<username>\x01auth=Bearer <token>\x01\x01`).
fn sasl_xoauth2(username: &str, token: &SecretString) -> Zeroizing<Vec<u8>> {
    let token = token.expose_secret();
    let mut out = Zeroizing::new(Vec::with_capacity(username.len() + token.len() + 20));
    out.extend_from_slice(b"user=");
    out.extend_from_slice(username.as_bytes());
    out.extend_from_slice(b"\x01auth=Bearer ");
    out.extend_from_slice(token.as_bytes());
    out.extend_from_slice(b"\x01\x01");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xoauth2_response() {
        let response = sasl_xoauth2(
            "someuser@example.com",
            &"ya29.vF9dft4qmTc2Nvb3RlckBhdHRhdmlzdGEuY29tCg".into(),
        );
        // Test vector from Google's XOAUTH2 documentation.
        assert_eq!(
            &response[..],
            b"user=someuser@example.com\x01auth=Bearer ya29.vF9dft4qmTc2Nvb3RlckBhdHRhdmlzdGEuY29tCg\x01\x01"
        );
    }

    #[test]
    fn plain_response() {
        assert_eq!(&sasl_plain("alice", &"pw".into())[..], b"\0alice\0pw");
    }

    #[test]
    fn secrets_are_equal_only_of_the_same_kind() {
        let password = Secret::Password("x".into());
        assert_eq!(password, Secret::Password("x".into()));
        assert_ne!(password, Secret::Password("y".into()));
        assert_ne!(password, Secret::Bearer("x".into()));
    }
}
