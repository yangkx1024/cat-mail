//! SASL response decoding and verification for the fake IMAP and SMTP servers.
//!
//! This module implements server-side checks independently of the client's encoder so
//! tests verify the encoder output too.

use base64::Engine;
use base64::prelude::BASE64_STANDARD;

/// Decodes a base64 line from the client, returning an empty vector on invalid base64.
pub(crate) fn decode(line: &str) -> Vec<u8> {
    BASE64_STANDARD.decode(line.trim()).unwrap_or_default()
}

/// Returns `true` if `response` authenticates `user` with `password`.
///
/// Supports `PLAIN` and `XOAUTH2`; `XOAUTH2` treats `password` as the valid access token.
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

/// Returns Gmail's base64-encoded JSON error challenge for a rejected XOAUTH2 token.
pub(crate) fn xoauth2_refusal() -> String {
    BASE64_STANDARD
        .encode(r#"{"status":"401","schemes":"Bearer","scope":"https://mail.google.com/"}"#)
}
