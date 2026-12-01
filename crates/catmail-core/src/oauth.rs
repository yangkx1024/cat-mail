//! Signing in to Microsoft and Google accounts with OAuth (docs/architecture/oauth.md).
//! So far, the clients this build is registered as; the sign-in itself, on
//! `catmail_proto::oauth`, comes with the providers' endpoints (#433).

use catmail_types::OAuthProvider;

/// Registered with Microsoft Entra: a public client, for work, school and personal
/// accounts, sent back to `http://127.0.0.1`.
const MICROSOFT_CLIENT_ID: &str = "98bc9f6f-9b7b-4e23-945b-fdaaa627f80b";
/// Registered with Google Cloud as a desktop client.
const GOOGLE_CLIENT_ID: &str =
    "884589850390-rbvf9amqrgnehpius9coq16nsbpfpias.apps.googleusercontent.com";

/// This build's client at `provider`, if it has one: its id, and the secret Google gives
/// desktop clients. The build environment can name another (`CATMAIL_MICROSOFT_CLIENT_ID`,
/// `CATMAIL_GOOGLE_CLIENT_ID`), for whoever builds catmail with a registration of their
/// own; set empty, it turns the provider off. Google's secret comes only from there
/// (`CATMAIL_GOOGLE_CLIENT_SECRET`), so Google is offered only by builds that set it:
/// until Google has reviewed the client, it signs in only the test users it lists.
pub(crate) fn client(provider: OAuthProvider) -> Option<(&'static str, Option<&'static str>)> {
    let configured = |set: Option<&'static str>, built_in| match set {
        Some("") => None,
        Some(id) => Some(id),
        None => built_in,
    };
    match provider {
        OAuthProvider::Microsoft => {
            let id = option_env!("CATMAIL_MICROSOFT_CLIENT_ID");
            Some((configured(id, Some(MICROSOFT_CLIENT_ID))?, None))
        }
        OAuthProvider::Google => {
            let id = option_env!("CATMAIL_GOOGLE_CLIENT_ID");
            let secret = option_env!("CATMAIL_GOOGLE_CLIENT_SECRET");
            Some((
                configured(id, Some(GOOGLE_CLIENT_ID))?,
                Some(configured(secret, None)?),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registered_clients() {
        // As built without the environment naming others, as CI does.
        if option_env!("CATMAIL_MICROSOFT_CLIENT_ID").is_none() {
            assert_eq!(
                client(OAuthProvider::Microsoft),
                Some((MICROSOFT_CLIENT_ID, None))
            );
        }
        if option_env!("CATMAIL_GOOGLE_CLIENT_SECRET").is_none() {
            assert_eq!(client(OAuthProvider::Google), None, "no secret, no Google");
        }
    }
}
