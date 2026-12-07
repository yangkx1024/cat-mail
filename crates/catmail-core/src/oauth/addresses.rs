//! Best-effort discovery of sendable addresses for Microsoft accounts
//! (`docs/architecture/oauth.md`).
//!
//! Microsoft login usernames can belong to third-party domains (which Exchange accepts on
//! submission but recipients mark as spam). When adding an account, this module queries
//! Microsoft Graph and recent `Sent` messages concurrently, keeping valid candidates.

use std::cmp::Reverse;
use std::fmt::Display;
use std::sync::Arc;
use std::time::Duration;

use catmail_proto::Credentials;
use catmail_proto::graph::{Graph, Me};
use catmail_proto::oauth::IdToken;
use catmail_types::ServerConfig;
use secrecy::SecretString;

use super::OAuthGrant;
use crate::Result;
use crate::drafts::addresses::check_address;
use crate::engine::Engine;
use crate::engine::connection::login;
use crate::engine::oauth::{GRAPH_SCOPE, PERSONAL_TENANT};
use crate::send::find_sent;

/// Timeout for each address-lookup source.
const LOOKUP: Duration = Duration::from_secs(20);
/// Number of recent messages inspected in `Sent`.
const RECENT: u32 = 50;

/// Sendable addresses reported by Microsoft Graph.
#[derive(Debug, Default, PartialEq, Eq)]
struct Graphed {
    /// Candidate addresses, with the primary address first when known.
    addresses: Vec<String>,
    /// True when Graph returns Exchange proxy addresses, restricting candidates to them.
    exclusive: bool,
}

/// Populates `grant.addresses` (with the recommended default first) from Microsoft Graph
/// and recent `Sent` messages when `OAuthSetup::graph` is configured.
///
/// Uses `id`'s `tid` claim to distinguish personal Microsoft accounts from work/school
/// accounts.
pub(super) async fn find(engine: &Arc<Engine>, grant: &mut OAuthGrant, id: &IdToken) {
    let Ok(setup) = engine.oauth_setup(grant.provider) else {
        return;
    };
    let Some(base) = &setup.graph else {
        return;
    };
    let personal = id.claim("tid") == Some(PERSONAL_TENANT);
    let (username, access) = (grant.username.clone(), grant.access_token.clone());
    let (graphed, sent) = tokio::join!(
        from_graph(engine, grant, base, personal),
        within("Sent", from_sent(engine, &setup.imap, &username, &access)),
    );
    let (graphed, sent) = (graphed.unwrap_or_default(), sent.unwrap_or_default());
    grant.addresses = candidates(&username, personal, &sent, &graphed);
    tracing::info!(
        provider = grant.provider.as_str(),
        candidates = grant.addresses.len(),
        "found the addresses the account sends as"
    );
}

/// Orders and filters candidate sending addresses (recent `Sent` first, then `username`,
/// then Graph addresses).
///
/// Personal accounts keep only Microsoft-owned domains so third-party login emails (which
/// fail SPF/DMARC via Exchange) are excluded; work accounts keep only Exchange proxy
/// addresses when present. Drops any address invalid for SMTP sending.
fn candidates(username: &str, personal: bool, sent: &[String], graphed: &Graphed) -> Vec<String> {
    let sends = |address: &str| {
        check_address(address).is_ok()
            && if personal {
                microsofts(address)
            } else {
                !graphed.exclusive
                    || graphed
                        .addresses
                        .iter()
                        .any(|a| a.eq_ignore_ascii_case(address))
            }
    };
    let mut candidates: Vec<String> = Vec::new();
    let graph = graphed.addresses.iter().map(String::as_str);
    for address in sent
        .iter()
        .map(String::as_str)
        .chain([username])
        .chain(graph)
    {
        if sends(address) && !candidates.iter().any(|c| c.eq_ignore_ascii_case(address)) {
            candidates.push(address.to_owned());
        }
    }
    candidates
}

/// Returns `true` if `address` uses a personal Microsoft domain (`outlook.*`,
/// `hotmail.*`, `live.*`, `windowslive.*`, `msn.*`).
fn microsofts(address: &str) -> bool {
    let Some((_, domain)) = address.rsplit_once('@') else {
        return false;
    };
    let domain = domain.to_ascii_lowercase();
    domain.split_once('.').is_some_and(|(name, rest)| {
        matches!(name, "outlook" | "hotmail" | "live" | "windowslive" | "msn") && !rest.is_empty()
    })
}

/// Fetches sendable addresses from Microsoft Graph at `base` using an exchanged Graph
/// token.
async fn from_graph(
    engine: &Engine,
    grant: &mut OAuthGrant,
    base: &str,
    personal: bool,
) -> Option<Graphed> {
    // Run `trade_for` outside `LOOKUP` so a rotated Microsoft refresh token cannot be
    // discarded on timeout.
    let token = logged("Graph", grant.trade_for(engine, GRAPH_SCOPE).await)?;
    let read = async {
        let graph = Graph::new(&engine.tls()?, base)?;
        let graphed = if personal {
            Graphed {
                addresses: graph.profile_emails(&token).await?,
                exclusive: false,
            }
        } else {
            exchanges(graph.me(&token).await?)
        };
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(graphed)
    };
    within("Graph", read).await
}

/// Extracts work-account Exchange addresses from `/me` (`SMTP:` primary first, then
/// `smtp:` aliases), falling back to `me.mail`.
fn exchanges(me: Me) -> Graphed {
    let mut proxies: Vec<(bool, String)> = me
        .proxy_addresses
        .into_iter()
        .filter_map(|proxy| {
            let (kind, address) = proxy.split_once(':')?;
            kind.eq_ignore_ascii_case("smtp")
                .then(|| (kind == "SMTP", address.to_owned()))
        })
        .collect();
    proxies.sort_by_key(|(primary, _)| Reverse(*primary));
    let exclusive = !proxies.is_empty();
    let mut addresses: Vec<String> = proxies.into_iter().map(|(_, a)| a).collect();
    if let Some(mail) = me.mail
        && !addresses.iter().any(|a| a.eq_ignore_ascii_case(&mail))
    {
        // Keep `SMTP:` primary first even when `me.mail` is also present.
        addresses.insert(usize::from(exclusive), mail);
    }
    Graphed {
        addresses,
        exclusive,
    }
}

/// Returns sender addresses from the latest messages in `Sent`, most recent first.
async fn from_sent(
    engine: &Engine,
    imap: &ServerConfig,
    username: &str,
    access: &SecretString,
) -> Result<Vec<String>> {
    let credentials = Credentials::bearer(username.to_owned(), access.clone());
    let mut session = login(engine, imap, &credentials).await?;
    let read = async {
        let Some(sent) = find_sent(&mut session).await? else {
            return Ok(Vec::new());
        };
        let examined = session.examine(&sent).await?;
        let senders = session.latest_senders(examined.exists, RECENT).await?;
        Ok(senders.into_iter().map(|address| address.email).collect())
    };
    let read: Result<Vec<String>> = read.await;
    // Log out in the background without delaying address discovery.
    tokio::spawn(session.logout());
    read
}

/// Awaits `lookup` up to [`LOOKUP`], logging errors or timeouts and returning `None`.
async fn within<T, E: Display>(
    place: &str,
    lookup: impl Future<Output = std::result::Result<T, E>>,
) -> Option<T> {
    match tokio::time::timeout(LOOKUP, lookup).await {
        Ok(found) => logged(place, found),
        Err(_) => {
            tracing::info!(place, "gave up reading the addresses the account sends as");
            None
        }
    }
}

fn logged<T, E: Display>(place: &str, found: std::result::Result<T, E>) -> Option<T> {
    found
        .inspect_err(|e| {
            tracing::info!(place, error = %e, "couldn't read the addresses the account sends as");
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(addresses: &[&str]) -> Vec<String> {
        addresses.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn a_personal_account_keeps_microsofts_addresses_the_latest_sent_first() {
        let graphed = Graphed {
            addresses: strings(&["alice@gmail.com", "alice@outlook.com", "al@hotmail.co.uk"]),
            exclusive: false,
        };
        let sent = strings(&["Al@Hotmail.co.uk", "alice@gmail.com", "x@outlook.com"]);
        assert_eq!(
            candidates("alice@gmail.com", true, &sent, &graphed),
            ["Al@Hotmail.co.uk", "x@outlook.com", "alice@outlook.com"]
        );
        assert_eq!(
            candidates("alice@gmail.com", true, &[], &graphed),
            ["alice@outlook.com", "al@hotmail.co.uk"],
            "nothing sent: Graph's"
        );
        assert_eq!(
            candidates("alice@live.com", true, &[], &Graphed::default()),
            ["alice@live.com"],
            "the login name, of Microsoft's"
        );
        assert!(
            candidates("alice@gmail.com", true, &[], &Graphed::default()).is_empty(),
            "the user's to say"
        );
    }

    #[test]
    fn a_work_account_keeps_its_exchange_addresses() {
        let graphed = exchanges(Me {
            mail: Some("alice@contoso.com".into()),
            proxy_addresses: strings(&[
                "smtp:a@contoso.com",
                "SMTP:alice@contoso.com",
                "SIP:alice@contoso.com",
                "x500:/o=Contoso",
            ]),
        });
        assert_eq!(
            graphed,
            Graphed {
                addresses: strings(&["alice@contoso.com", "a@contoso.com"]),
                exclusive: true,
            }
        );
        let sent = strings(&["old@elsewhere.com", "a@contoso.com"]);
        assert_eq!(
            candidates("alice@contoso.onmicrosoft.com", false, &sent, &graphed),
            ["a@contoso.com", "alice@contoso.com"],
            "neither the login name nor another's"
        );
        assert_eq!(
            candidates("alice@contoso.com", false, &[], &graphed),
            ["alice@contoso.com", "a@contoso.com"]
        );
    }

    #[test]
    fn without_exchanges_addresses_a_work_account_keeps_all() {
        let graphed = exchanges(Me {
            mail: Some("alice@contoso.com".into()),
            proxy_addresses: Vec::new(),
        });
        assert!(!graphed.exclusive);
        let sent = strings(&["alias@contoso.com"]);
        assert_eq!(
            candidates("alice@contoso.onmicrosoft.com", false, &sent, &graphed),
            [
                "alias@contoso.com",
                "alice@contoso.onmicrosoft.com",
                "alice@contoso.com"
            ]
        );
    }

    #[test]
    fn microsofts_domains() {
        for address in ["a@outlook.com", "a@HOTMAIL.fr", "a@live.co.uk", "a@msn.com"] {
            assert!(microsofts(address), "{address}");
        }
        for address in ["a@gmail.com", "a@outlook", "a@myoutlook.com", "outlook.com"] {
            assert!(!microsofts(address), "{address}");
        }
    }
}
