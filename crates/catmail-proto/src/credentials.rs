use secrecy::zeroize::Zeroizing;
use secrecy::{ExposeSecret, SecretString};

/// How to log in, to IMAP and SMTP alike: a username and its [`Secret`].
///
/// The secret is a [`SecretString`]: zeroed when dropped and never in `Debug` output.
/// Copies written to the socket are out of reach.
#[derive(Clone, Debug)]
pub struct Credentials {
    pub username: String,
    pub secret: Secret,
}

/// What proves the login, which also picks how it is sent.
#[derive(Clone, Debug)]
pub enum Secret {
    /// A password, sent with SASL PLAIN where the server offers it, else IMAP LOGIN /
    /// SMTP AUTH LOGIN.
    Password(SecretString),
    /// An OAuth 2.0 access token, sent with SASL XOAUTH2.
    Bearer(SecretString),
}

/// The same kind of secret with the same value.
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

    /// How to log in to a server that offers the SASL mechanisms `offers` says it does:
    /// an access token only with XOAUTH2, never any other way; a password with PLAIN,
    /// else the protocol's own command. `Err` names what a token needs and the server
    /// lacks.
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

/// What [`Credentials::login`] picked.
pub(crate) enum Login<'a> {
    Sasl(Sasl),
    /// A username and password the server takes no SASL mechanism for: IMAP LOGIN, SMTP
    /// AUTH LOGIN.
    Password(&'a str, &'a SecretString),
}

/// A SASL mechanism (RFC 4422) with its initial response, for IMAP AUTHENTICATE and SMTP
/// AUTH alike.
pub(crate) struct Sasl {
    pub mechanism: &'static str,
    /// Not yet base64-encoded.
    pub initial: Zeroizing<Vec<u8>>,
}

impl Sasl {
    /// The answer to a challenge after the initial response, which means the server
    /// didn't take it. XOAUTH2's carries the reason, as JSON, and the server refuses once
    /// it gets an empty answer; any other is cancelled (`*`), which IMAP ends with BAD and
    /// SMTP with 501.
    pub fn after_refusal(&self) -> &'static str {
        match self.mechanism {
            "XOAUTH2" => "",
            _ => "*",
        }
    }
}

/// The SASL PLAIN response (RFC 4616): no authorization identity, then the username and
/// password, separated by NUL.
fn sasl_plain(username: &str, password: &SecretString) -> Zeroizing<Vec<u8>> {
    let password = password.expose_secret();
    let mut out = Zeroizing::new(Vec::with_capacity(username.len() + password.len() + 2));
    out.push(0);
    out.extend_from_slice(username.as_bytes());
    out.push(0);
    out.extend_from_slice(password.as_bytes());
    out
}

/// The SASL XOAUTH2 response, as Google and Microsoft define it:
/// `user=<username>^Aauth=Bearer <token>^A^A`, where `^A` is the byte 0x01.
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
        // The example in Google's description of the mechanism.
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
