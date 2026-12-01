//! Signing in against a fake token endpoint: the browser's side played by hand.

use catmail_proto::TlsConfig;
use catmail_proto::oauth::{Authorization, Error, Loopback, Registration, TokenClient};
use catmail_testkit::{FakeTokenEndpoint, form_value};
use catmail_types::ErrorKind;
use secrecy::{ExposeSecret, SecretString};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

fn registration(endpoint: &FakeTokenEndpoint, secret: Option<&str>) -> Registration {
    Registration {
        authorize_url: "https://login.example.com/authorize".into(),
        token_url: endpoint.url().into(),
        client_id: "client".into(),
        client_secret: secret.map(str::to_owned),
    }
}

fn client() -> TokenClient {
    TokenClient::new(&TlsConfig::with_roots_only([]).unwrap()).unwrap()
}

/// What the browser gets for a GET of `target` from the listener.
async fn browse(port: u16, target: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

fn port_and_target(url: &str) -> (u16, String) {
    let url = reqwest::Url::parse(url).unwrap();
    let target = format!("{}?{}", url.path(), url.query().unwrap_or_default());
    (url.port().unwrap(), target)
}

#[tokio::test]
async fn signs_in_through_the_browser() {
    let endpoint = FakeTokenEndpoint::start("client", None).await;
    let loopback = Loopback::bind().await.unwrap();
    let redirect = loopback.redirect_uri();
    assert!(redirect.starts_with("http://127.0.0.1:"), "{redirect}");
    let sign_in =
        Authorization::new(&registration(&endpoint, None), redirect, "mail openid", &[]).unwrap();
    let back = endpoint.approve(sign_in.url());
    let (port, target) = port_and_target(&back);

    let browser = async {
        // A connection opened ahead of need that never sends anything mustn't hold up
        // the rest.
        let _idle = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let favicon = browse(port, "/favicon.ico").await;
        assert!(favicon.starts_with("HTTP/1.1 400"), "{favicon}");
        let forged = browse(port, "/?code=stolen&state=forged").await;
        assert!(forged.starts_with("HTTP/1.1 400"), "{forged}");
        let page = browse(port, &target).await;
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        assert!(page.contains("Signed in"), "{page}");
    };
    let (code, ()) = tokio::join!(loopback.code(&sign_in), browser);
    let code = code.unwrap();

    let tokens = sign_in
        .exchange(&client(), &code, Some("mail"))
        .await
        .unwrap();
    assert!(tokens.access_token.expose_secret().starts_with("access-"));
    assert!(tokens.refresh_token.is_some());
    assert_eq!(tokens.expires_in.unwrap().as_secs(), 3599);
    let id = tokens.id_token.unwrap();
    assert_eq!(id.claim("email"), Some("alice@example.com"));
    assert_eq!(id.claim("name"), Some("Alice"));

    let state = endpoint.state();
    let form = state.requests.last().unwrap();
    assert_eq!(form_value(form, "scope"), Some("mail"));
    assert_eq!(form_value(form, "client_secret"), None, "a public client");
}

#[tokio::test]
async fn the_browser_comes_back_without_a_code() {
    let endpoint = FakeTokenEndpoint::start("client", None).await;
    let loopback = Loopback::bind().await.unwrap();
    let redirect = loopback.redirect_uri();
    let sign_in =
        Authorization::new(&registration(&endpoint, None), redirect, "mail", &[]).unwrap();
    let (port, target) = port_and_target(&endpoint.decline(sign_in.url(), "access_denied"));
    let (code, page) = tokio::join!(loopback.code(&sign_in), browse(port, &target));
    assert!(page.contains("didn't finish"), "{page}");
    let err = code.unwrap_err();
    assert!(
        matches!(&err, Error::Declined { error, .. } if error == "access_denied"),
        "{err:?}"
    );
}

#[tokio::test]
async fn pasted_back_with_a_client_secret_and_refreshed() {
    // Google's way: a secret with every request, and a refresh token that stays.
    let endpoint = FakeTokenEndpoint::start("client", Some("not-so-secret")).await;
    let registration = registration(&endpoint, Some("not-so-secret"));
    let sign_in = Authorization::new(
        &registration,
        "http://127.0.0.1:9/",
        "mail",
        &[("access_type", "offline")],
    )
    .unwrap();
    let code = sign_in.code_from(&endpoint.approve(sign_in.url())).unwrap();
    let tokens = sign_in.exchange(&client(), &code, None).await.unwrap();
    let refresh_token = tokens.refresh_token.unwrap();

    for _ in 0..2 {
        let again = client()
            .refresh(&registration, &refresh_token, None)
            .await
            .unwrap();
        assert_ne!(
            again.access_token.expose_secret(),
            tokens.access_token.expose_secret()
        );
        assert!(again.refresh_token.is_none(), "kept, not replaced");
    }
    let state = endpoint.state();
    assert!(
        state
            .requests
            .iter()
            .all(|form| form_value(form, "client_secret") == Some("not-so-secret"))
    );
}

#[tokio::test]
async fn a_replaced_refresh_token_needs_signing_in_again() {
    // Microsoft's way: each refresh hands out a new refresh token, and the old one is
    // done with.
    let endpoint = FakeTokenEndpoint::start("client", None).await;
    endpoint.state().rotate = true;
    let registration = registration(&endpoint, None);
    let sign_in = Authorization::new(&registration, "http://127.0.0.1:9/", "mail", &[]).unwrap();
    let code = sign_in.code_from(&endpoint.approve(sign_in.url())).unwrap();
    let first = sign_in
        .exchange(&client(), &code, None)
        .await
        .unwrap()
        .refresh_token
        .unwrap();

    let second = client()
        .refresh(&registration, &first, Some("mail"))
        .await
        .unwrap()
        .refresh_token
        .unwrap();
    assert_ne!(second.expose_secret(), first.expose_secret());
    client()
        .refresh(&registration, &second, None)
        .await
        .unwrap();

    let err = client()
        .refresh(&registration, &first, None)
        .await
        .unwrap_err();
    assert!(err.needs_sign_in(), "{err:?}");
    assert_eq!(err.kind(), ErrorKind::Auth);
}

#[tokio::test]
async fn a_code_only_works_for_the_sign_in_it_was_for() {
    let endpoint = FakeTokenEndpoint::start("client", None).await;
    let registration = registration(&endpoint, None);
    let ours = Authorization::new(&registration, "http://127.0.0.1:9/", "mail", &[]).unwrap();
    let other = Authorization::new(&registration, "http://127.0.0.1:9/", "mail", &[]).unwrap();
    let code = ours.code_from(&endpoint.approve(ours.url())).unwrap();
    // Another verifier: PKCE turns the code down.
    let err = other.exchange(&client(), &code, None).await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { error, .. } if error == "invalid_grant"),
        "{err:?}"
    );
    // A code is good once, and that one is spent.
    let err = ours.exchange(&client(), &code, None).await.unwrap_err();
    assert!(err.needs_sign_in(), "{err:?}");
}

#[tokio::test]
async fn token_endpoint_failures() {
    let endpoint = FakeTokenEndpoint::start("client", None).await;
    let registration = registration(&endpoint, None);
    let refresh = SecretString::from("refresh-1");
    let cases = [
        (503, "<html>down</html>", ErrorKind::Network),
        (200, "not json", ErrorKind::Refused),
        (200, r#"{"token_type":"Bearer"}"#, ErrorKind::Refused),
        (
            401,
            r#"{"error":"invalid_client","error_description":"AADSTS7000215"}"#,
            ErrorKind::Internal,
        ),
        (
            400,
            r#"{"error":"temporarily_unavailable"}"#,
            ErrorKind::Network,
        ),
        // Down, though saying so in OAuth's words.
        (503, r#"{"error":"server_error"}"#, ErrorKind::Network),
        (500, r#"{"error":"invalid_grant"}"#, ErrorKind::Network),
    ];
    for (status, body, kind) in cases {
        endpoint.state().fail = Some((status, body.into()));
        let err = client()
            .refresh(&registration, &refresh, None)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), kind, "{status} {body}: {err:?}");
        if status == 500 {
            assert!(!err.needs_sign_in(), "a server error isn't a verdict");
        }
    }
    endpoint.state().fail = Some((503, r#"{"error":"server_error"}"#.into()));
    let err = client()
        .refresh(&registration, &refresh, None)
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "the token endpoint refused: server_error");
}

#[tokio::test]
async fn the_wrong_secret_is_the_registrations_fault() {
    let endpoint = FakeTokenEndpoint::start("client", Some("right")).await;
    let err = client()
        .refresh(
            &registration(&endpoint, Some("wrong")),
            &"refresh-1".into(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Internal, "{err:?}");
}
