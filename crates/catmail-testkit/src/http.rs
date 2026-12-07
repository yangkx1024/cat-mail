//! In-process HTTP/1.1 test server that answers or holds requests as configured.
//!
//! Used by remote-image tests and the fake OAuth token endpoint.

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use crate::tls::lock;

pub enum Reply {
    /// Sends this response, then closes the connection.
    Send(Vec<u8>),
    /// Holds the response until [`FakeHttp::release`] is called.
    ///
    /// While held, the request hangs; if the client closes the connection first,
    /// [`FakeHttp::abandoned`] increments.
    Held(Vec<u8>),
}

/// Builds an HTTP/1.1 response with `status`, `headers`, and `body`, and `Connection: close`.
pub fn response(status: &str, headers: &[&str], body: &[u8]) -> Vec<u8> {
    let mut head = format!("HTTP/1.1 {status}\r\nConnection: close\r\n");
    for header in headers {
        head.push_str(header);
        head.push_str("\r\n");
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    let mut out = head.into_bytes();
    out.extend_from_slice(body);
    out
}

/// An incoming HTTP request parsed from the socket.
pub struct Request {
    /// Raw request line and headers up to the blank line.
    pub head: String,
    /// Request target, such as `/path?query`.
    pub path: String,
    /// Request body read up to `Content-Length` bytes, or empty if omitted.
    pub body: Vec<u8>,
}

#[derive(Default)]
struct State {
    heads: Vec<String>,
    abandoned: usize,
}

/// An HTTP/1.1 server on `127.0.0.1` that answers requests using a test-supplied closure.
///
/// Records every request head and runs on the Tokio runtime that starts it.
pub struct FakeHttp {
    base: String,
    state: Arc<Mutex<State>>,
    released: watch::Sender<bool>,
}

impl FakeHttp {
    /// Starts a server that dispatches each request based on its path.
    pub async fn start(answer: impl Fn(&str) -> Reply + Send + Sync + 'static) -> Self {
        Self::serve(move |request| answer(&request.path)).await
    }

    /// Starts a server that dispatches each request based on the full [`Request`].
    pub async fn serve(answer: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Self {
            base: format!("http://{}", listener.local_addr().unwrap()),
            state: Arc::default(),
            released: watch::Sender::new(false),
        };
        let (state, released, answer) = (
            server.state.clone(),
            server.released.subscribe(),
            Arc::new(answer),
        );
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (state, mut released, answer) =
                    (state.clone(), released.clone(), answer.clone());
                tokio::spawn(async move {
                    let mut byte = [0; 1];
                    let Some(request) = read_request(&mut socket).await else {
                        return;
                    };
                    lock(&state).heads.push(request.head.clone());
                    let response = match answer(&request) {
                        Reply::Send(response) => response,
                        Reply::Held(response) => {
                            let gone =
                                async { while socket.read(&mut byte).await.unwrap_or(0) > 0 {} };
                            tokio::select! {
                                _ = released.wait_for(|released| *released) => response,
                                () = gone => {
                                    lock(&state).abandoned += 1;
                                    return;
                                }
                            }
                        }
                    };
                    socket.write_all(&response).await.ok();
                    socket.shutdown().await.ok();
                });
            }
        });
        server
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// Returns the raw heads of all received requests, in arrival order.
    pub fn heads(&self) -> Vec<String> {
        lock(&self.state).heads.clone()
    }

    pub fn requests(&self) -> usize {
        lock(&self.state).heads.len()
    }

    /// Returns the number of held requests whose clients closed the connection before release.
    pub fn abandoned(&self) -> usize {
        lock(&self.state).abandoned
    }

    /// Releases all currently held responses and lets subsequent requests answer immediately.
    pub fn release(&self) {
        self.released.send_replace(true);
    }
}

/// Reads one HTTP request from `socket`.
///
/// Reads the head byte by byte so no body bytes are consumed early, then reads
/// `Content-Length` bytes.
async fn read_request(socket: &mut TcpStream) -> Option<Request> {
    let mut head = Vec::new();
    let mut byte = [0; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if socket.read(&mut byte).await.ok()? == 0 {
            return None;
        }
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
    let length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())?
        })
        .unwrap_or(0);
    let mut body = vec![0; length];
    socket.read_exact(&mut body).await.ok()?;
    Some(Request { head, path, body })
}
