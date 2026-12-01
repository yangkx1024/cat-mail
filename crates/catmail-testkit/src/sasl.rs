//! The SASL responses the fake IMAP and SMTP servers check, written out here rather than
//! taken from the client's encoder, so that a test checks the encoder too.

use base64::Engine;
use base64::prelude::BASE64_STANDARD;

/// A base64 line as the client sent it, decoded; nothing for one that isn't base64.
pub(crate) fn decode(line: &str) -> Vec<u8> {
    BASE64_STANDARD.decode(line.trim()).unwrap_or_default()
}

/// Whether `response` (decoded) logs `user` in with `password`: by PLAIN, or by XOAUTH2,
/// which takes the password as the one valid access token.
pub(crate) fn accepts(mechanism: &str, response: &[u8], user: &str, password: &str) -> bool {
    match mechanism {
        "PLAIN" => {
            let parts: Vec<&[u8]> = response.split(|&b| b == 0).collect();
            parts.len() == 3 && parts[1] == user.as_bytes() && parts[2] == password.as_bytes()
        }
        "XOAUTH2" => {
            response == format!("user={user}\x01auth=Bearer {password}\x01\x01").as_bytes()
        }
        _ => false,
    }
}

/// The challenge a refused XOAUTH2 token gets from Gmail, base64-encoded: the reason, as
/// JSON.
pub(crate) fn xoauth2_refusal() -> String {
    BASE64_STANDARD
        .encode(r#"{"status":"401","schemes":"Bearer","scope":"https://mail.google.com/"}"#)
}
