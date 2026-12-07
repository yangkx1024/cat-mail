//! Shared transport helpers for IMAP and SMTP: TCP connection setup, TLS and `STARTTLS`
//! upgrades, and I/O timeouts.

use std::io;
use std::time::Duration;

use catmail_types::{Security, ServerConfig};
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;

use crate::TlsConfig;

/// Async read/write stream trait for TCP, TLS, and in-memory test pipes.
pub(crate) trait Stream:
    tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send
{
}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Stream for T {}

/// Transport-level error mapped into protocol error types.
#[derive(Debug)]
pub(crate) enum NetError {
    Io(io::Error),
    Timeout,
    InvalidServerName(String),
    /// Implicit TLS failed because the server on `port` answered in plaintext (typical on
    /// `STARTTLS` ports 587/143 or non-mail servers).
    NotTls {
        port: u16,
    },
}

impl From<io::Error> for NetError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Opens a TCP connection to `server` with TCP keepalive enabled, upgrading immediately to TLS
/// for [`Security::Tls`] or leaving plaintext for [`start_tls`].
pub(crate) async fn connect(
    server: &ServerConfig,
    tls: &TlsConfig,
    timeout: Duration,
) -> Result<(Box<dyn Stream>, ServerName<'static>), NetError> {
    let tcp = with_timeout(
        timeout,
        TcpStream::connect((server.host.as_str(), server.port)),
    )
    .await?;
    configure(&tcp)?;
    let name = ServerName::try_from(server.host.clone())
        .map_err(|_| NetError::InvalidServerName(server.host.clone()))?;
    let stream: Box<dyn Stream> = match server.security {
        Security::Tls => {
            let stream = start_tls(tcp, &name, tls, timeout)
                .await
                .map_err(|e| match e {
                    NetError::Io(e) if answered_in_plaintext(&e) => {
                        NetError::NotTls { port: server.port }
                    }
                    e => e,
                })?;
            Box::new(stream)
        }
        Security::StartTls | Security::Plain => Box::new(tcp),
    };
    Ok((stream, name))
}

/// Returns `true` if a TLS handshake failed because the server sent plaintext (such as `220 …`
/// or `* OK …`), enabling actionable settings advice instead of `rustls`'s `InvalidContentType`
/// error.
fn answered_in_plaintext(e: &io::Error) -> bool {
    e.get_ref()
        .and_then(|e| e.downcast_ref::<rustls::Error>())
        .is_some_and(|e| {
            matches!(
                e,
                rustls::Error::InvalidMessage(rustls::InvalidMessage::InvalidContentType)
            )
        })
}

fn configure(tcp: &TcpStream) -> io::Result<()> {
    tcp.set_nodelay(true)?;
    // Enable TCP keepalive so idle connections dropped by NATs fail within minutes instead of
    // hanging a 10-minute IDLE.
    let keepalive = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(60))
        .with_interval(Duration::from_secs(15));
    socket2::SockRef::from(tcp).set_tcp_keepalive(&keepalive)
}

pub(crate) async fn start_tls<S: Stream>(
    stream: S,
    name: &ServerName<'static>,
    tls: &TlsConfig,
    timeout: Duration,
) -> Result<tokio_rustls::client::TlsStream<S>, NetError> {
    with_timeout(timeout, tls.connector().connect(name.clone(), stream)).await
}

pub(crate) async fn with_timeout<T>(
    timeout: Duration,
    fut: impl Future<Output = io::Result<T>>,
) -> Result<T, NetError> {
    match tokio::time::timeout(timeout, fut).await {
        Ok(result) => Ok(result?),
        Err(_) => Err(NetError::Timeout),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test server that sends a plaintext greeting on accept, like a `STARTTLS` port.
    async fn plaintext_server(greeting: &'static [u8]) -> u16 {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut tcp, _) = listener.accept().await.unwrap();
            tcp.write_all(greeting).await.unwrap();
            // Hold the socket open until the client aborts the handshake.
            let mut buf = [0; 1024];
            while tcp.read(&mut buf).await.is_ok_and(|n| n > 0) {}
        });
        port
    }

    #[tokio::test]
    async fn tls_to_a_plaintext_port_says_so() {
        for greeting in [
            &b"220 smtp.example.com ESMTP\r\n"[..],
            b"* OK IMAP4rev1 ready\r\n",
        ] {
            let port = plaintext_server(greeting).await;
            let server = ServerConfig {
                host: "localhost".into(),
                port,
                security: Security::Tls,
            };
            let tls = TlsConfig::with_roots_only([]).unwrap();
            let Err(e) = connect(&server, &tls, Duration::from_secs(5)).await else {
                panic!("connected to a plaintext server in TLS");
            };
            assert!(
                matches!(e, NetError::NotTls { port: p } if p == port),
                "{e:?}"
            );
        }
    }

    #[tokio::test]
    async fn connections_are_kept_alive() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tcp = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        configure(&tcp).unwrap();
        assert!(socket2::SockRef::from(&tcp).keepalive().unwrap());
    }
}
