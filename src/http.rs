//! Streamable HTTP transport (MCP 2025-03-26 and later), started by `jouleon mcp --http`.
//!
//! The MCP endpoint is [`MCP_PATH`] (`/mcp`); every other path answers `404 Not Found`. The
//! protocol work (sessions, SSE streams, JSON-RPC) is done by `rmcp`'s
//! [`StreamableHttpService`] with the same [`JouleonServer`] handler as the stdio transport;
//! this module only accepts TCP connections and serves HTTP/1.1 on them with `hyper`.
//! [`spawn_http`] runs the same server on a background thread for the desktop app.
//!
//! DNS rebinding protection, as the MCP transport specification requires for local servers:
//! the `Host` header must name a loopback host (`localhost`, `127.0.0.1`, `::1`) or the bind
//! address, and a request that carries an `Origin` header must come from a loopback origin or
//! the bind address (any port). Anything else is rejected with `403 Forbidden` by `rmcp`.
//! Requests without `Origin` (command line clients such as Claude Code) pass.
//!
//! Bearer token (since v2.7.0, #214): a server started with a token ([`serve_http_on_auth`],
//! [`serve_http_auth`], [`spawn_http_auth`]) answers every request to `/mcp` that does not
//! carry `Authorization: Bearer <token>` with `401 Unauthorized` (`WWW-Authenticate: Bearer`)
//! before it reaches the MCP handler. Loopback binding alone does not stop other local
//! processes or users; the token does. The desktop app and `jouleon mcp --http` always use one
//! ([`generate_token`]); the functions without a token remain for tests and embedding.
//!
//! Limits: at most 128 open connections (further ones wait until one closes) and 100 sessions
//! (then `503 Service Unavailable` for requests without a session), 30 s for the header of a
//! request, also between two requests on one connection. A session without traffic ends after 5
//! minutes. When the system refuses a new connection, e.g. because the process has no file
//! descriptors left, the server goes on after a short pause.

use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{combinators::BoxBody, BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use tokio::net::TcpListener;
use tokio::sync::{oneshot, Semaphore};

use crate::JouleonServer;

/// Path of the MCP endpoint, e.g. `http://127.0.0.1:8765/mcp`.
pub const MCP_PATH: &str = "/mcp";

/// Default TCP port of `jouleon mcp --http`.
pub const DEFAULT_PORT: u16 = 8765;

/// What one server takes on; keeps a client from using up its memory or file descriptors.
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// Open connections (count). An MCP client holds one or two.
    connections: usize,
    /// Open sessions (count, some 50 KB each). One per client that has not signed off, and
    /// `rmcp` ends a session after [`SESSION_IDLE`] without traffic.
    sessions: usize,
    /// Longest wait for the complete header of a request.
    header: Duration,
}

const LIMITS: Limits = Limits {
    connections: 128,
    sessions: 100,
    header: Duration::from_secs(30),
};

/// A session without traffic ends after this time.
const SESSION_IDLE: Duration = Duration::from_secs(300);

/// Pause after a failed `accept`, so that the loop does not spin while the cause lasts.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

/// Host names that are always accepted in the `Host` header (any port).
const LOOPBACK_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "::1"];

/// Origins that are always accepted in the `Origin` header (any port).
const LOOPBACK_ORIGINS: [&str; 6] = [
    "http://localhost:*",
    "http://127.0.0.1:*",
    "http://[::1]:*",
    "https://localhost:*",
    "https://127.0.0.1:*",
    "https://[::1]:*",
];

/// Builds the `rmcp` HTTP configuration for a server bound to `bind`.
///
/// Host and Origin allowlists: loopback names plus the bind IP when it is a specific address.
/// For an unspecified bind (`0.0.0.0`, `::`) the server cannot know the host names it is
/// reached under, so the `Host` check is switched off; the `Origin` check (which stops browser
/// based DNS rebinding) stays on with loopback origins only.
fn config_for(bind: IpAddr) -> StreamableHttpServerConfig {
    let mut hosts: Vec<String> = LOOPBACK_HOSTS.iter().map(|h| h.to_string()).collect();
    let mut origins: Vec<String> = LOOPBACK_ORIGINS.iter().map(|o| o.to_string()).collect();
    if !bind.is_loopback() && !bind.is_unspecified() {
        hosts.push(bind.to_string());
        let host = match bind {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => format!("[{v6}]"),
        };
        origins.push(format!("http://{host}:*"));
        origins.push(format!("https://{host}:*"));
    }
    let config = StreamableHttpServerConfig::default()
        .with_allowed_origins(origins)
        .enforce_origin_validation();
    if bind.is_unspecified() {
        config.disable_allowed_hosts()
    } else {
        config.with_allowed_hosts(hosts)
    }
}

type HttpResponse = Response<BoxBody<Bytes, Infallible>>;

/// Number of random bytes of a [`generate_token`] token (256 bit).
const TOKEN_BYTES: usize = 32;

/// A new random bearer token: 32 bytes from the operating system's CSPRNG, as 64 lower-case
/// hex characters.
///
/// # Errors
///
/// When the operating system's random source fails.
pub fn generate_token() -> std::io::Result<String> {
    let mut buf = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut buf).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Checks a token chosen by the user: 16 to 256 visible ASCII characters without spaces
/// (it travels in an HTTP header).
///
/// # Errors
///
/// A message saying what is wrong.
pub fn validate_token(token: &str) -> Result<(), String> {
    if !(16..=256).contains(&token.len()) {
        return Err(format!(
            "the MCP token must have 16 to 256 characters, got {}",
            token.len()
        ));
    }
    if !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("the MCP token may only contain visible ASCII characters".into());
    }
    Ok(())
}

/// Compares two byte strings in time that depends only on their lengths, so the reply time
/// does not tell how many leading characters of a guessed token were right.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// `true` when `req` carries `Authorization: Bearer <token>` (scheme case-insensitive).
fn authorized<B>(req: &Request<B>, token: &str) -> bool {
    let Some(value) = req
        .headers()
        .get(hyper::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let mut parts = value.trim().splitn(2, ' ');
    let scheme = parts.next().unwrap_or("");
    let given = parts.next().unwrap_or("").trim();
    scheme.eq_ignore_ascii_case("bearer") && constant_time_eq(given.as_bytes(), token.as_bytes())
}

fn unauthorized() -> HttpResponse {
    let mut r = Response::new(
        Full::new(Bytes::from_static(
            b"Unauthorized: send the Jouleon MCP token as \"Authorization: Bearer <token>\"",
        ))
        .boxed(),
    );
    *r.status_mut() = StatusCode::UNAUTHORIZED;
    r.headers_mut().insert(
        hyper::header::WWW_AUTHENTICATE,
        hyper::header::HeaderValue::from_static("Bearer realm=\"jouleon\""),
    );
    r
}

fn too_many_sessions() -> HttpResponse {
    let mut r = Response::new(
        Full::new(Bytes::from_static(
            b"Service Unavailable: too many open MCP sessions; close one or try again in a few minutes",
        ))
        .boxed(),
    );
    *r.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
    r
}

fn not_found() -> HttpResponse {
    let mut r = Response::new(
        Full::new(Bytes::from_static(b"Not Found: the MCP endpoint is /mcp")).boxed(),
    );
    *r.status_mut() = StatusCode::NOT_FOUND;
    r
}

/// Serves MCP over Streamable HTTP on an already bound listener until the future is dropped; an
/// error only if the listener has no address.
///
/// The endpoint is `http://<listener address>/mcp`. Each connection runs in its own task on
/// the current tokio runtime. Must run inside a tokio runtime. Useful for tests (bind port 0
/// and read the port with [`TcpListener::local_addr`]); the command line uses [`serve_http`].
pub async fn serve_http_on(listener: TcpListener) -> std::io::Result<()> {
    serve_http_on_with(JouleonServer::new(), listener).await
}

/// Like [`serve_http_on`], with the given server (e.g. one with a project directory). Every
/// HTTP session gets a clone of `server`.
pub async fn serve_http_on_with(
    server: JouleonServer,
    listener: TcpListener,
) -> std::io::Result<()> {
    serve_http_on_auth(server, listener, None).await
}

/// Like [`serve_http_on_with`]; with `token`, every request must carry
/// `Authorization: Bearer <token>` (otherwise `401 Unauthorized`).
pub async fn serve_http_on_auth(
    server: JouleonServer,
    listener: TcpListener,
    token: Option<String>,
) -> std::io::Result<()> {
    serve(server, listener, token, LIMITS, |_| ()).await
}

/// The accept loop. `on_accept_error` gets every failed `accept`; the server goes on.
async fn serve(
    server: JouleonServer,
    listener: TcpListener,
    token: Option<String>,
    limits: Limits,
    on_accept_error: impl Fn(&std::io::Error),
) -> std::io::Result<()> {
    let token: Option<Arc<str>> = token.map(Arc::from);
    let bind = listener.local_addr()?.ip();
    let mut sessions = LocalSessionManager::default();
    sessions.session_config.keep_alive = Some(SESSION_IDLE);
    let sessions = Arc::new(sessions);
    let service = StreamableHttpService::new(
        move || Ok(server.clone()),
        sessions.clone(),
        config_for(bind),
    );
    let connections = Arc::new(Semaphore::new(limits.connections));
    loop {
        // Before `accept`: a connection over the limit waits in the backlog of the system.
        let Ok(permit) = connections.clone().acquire_owned().await else {
            return Ok(()); // only if the semaphore were closed, which nobody does
        };
        let stream = match listener.accept().await {
            Ok((stream, _peer)) => stream,
            Err(e) => {
                on_accept_error(&e);
                tokio::time::sleep(ACCEPT_PAUSE).await;
                continue;
            }
        };
        let service = service.clone();
        let sessions = sessions.clone();
        let token = token.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let handler = hyper::service::service_fn(move |req: Request<Incoming>| {
                let mut service = service.clone();
                let sessions = sessions.clone();
                let token = token.clone();
                async move {
                    if req.uri().path() != MCP_PATH {
                        return Ok::<_, Infallible>(not_found());
                    }
                    if let Some(t) = &token {
                        if !authorized(&req, t) {
                            return Ok(unauthorized());
                        }
                    }
                    // Only a request without a session can open one.
                    if !req.headers().contains_key("mcp-session-id")
                        && sessions.sessions.read().await.len() >= limits.sessions
                    {
                        return Ok(too_many_sessions());
                    }
                    tower_service::Service::call(&mut service, req).await
                }
            });
            // A failed connection (client went away, malformed HTTP) only ends that connection.
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(limits.header)
                .serve_connection(TokioIo::new(stream), handler)
                .await;
        });
    }
}

/// Runs the MCP server over Streamable HTTP on `addr` until the process ends. Entry point of
/// `jouleon mcp --http`.
///
/// Binds `addr` (use `127.0.0.1` unless remote access is wanted; without a token the server has no
/// authentication), prints the endpoint URL to stderr and serves on a single-threaded tokio
/// runtime. Returns an error if the address cannot be bound.
pub fn serve_http(addr: SocketAddr) -> std::io::Result<()> {
    serve_http_with(JouleonServer::new(), addr)
}

/// Like [`serve_http`], with the given server (e.g. one with a project directory).
pub fn serve_http_with(server: JouleonServer, addr: SocketAddr) -> std::io::Result<()> {
    serve_http_auth(server, addr, None)
}

/// Like [`serve_http_with`]; with `token`, every request must carry
/// `Authorization: Bearer <token>`. Entry point of `jouleon mcp --http`.
pub fn serve_http_auth(
    server: JouleonServer,
    addr: SocketAddr,
    token: Option<String>,
) -> std::io::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let listener = TcpListener::bind(addr).await?;
            let local = listener.local_addr()?;
            eprintln!("jouleon MCP server listening on http://{local}{MCP_PATH}");
            serve(server, listener, token, LIMITS, |e| {
                eprintln!("jouleon MCP server: cannot accept a connection: {e}");
            })
            .await
        })
}

/// An MCP HTTP server running on its own thread, started by [`spawn_http`]. Used by the
/// desktop app (through `jouleon-ffi`), which must keep running while the server serves.
///
/// [`HttpServer::stop`] (or dropping the value) ends the server: the listener is closed and
/// open connections and sessions are dropped.
#[derive(Debug)]
pub struct HttpServer {
    addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl HttpServer {
    /// The bound address (with the actual port when port 0 was requested).
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// The endpoint URL, e.g. `http://127.0.0.1:8765/mcp`.
    pub fn url(&self) -> String {
        format!("http://{}{MCP_PATH}", self.addr)
    }

    /// Stops the server and waits until its thread has ended.
    pub fn stop(mut self) {
        self.shutdown_and_join();
    }

    fn shutdown_and_join(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        self.shutdown_and_join();
    }
}

/// Binds `addr` and serves MCP over Streamable HTTP with `server` on a new thread (own
/// single-threaded tokio runtime) until the returned [`HttpServer`] is stopped or dropped.
///
/// The address is bound before this function returns, so a port in use is reported here and
/// port 0 gives a free port (see [`HttpServer::local_addr`]). Prints nothing. Use a loopback
/// address: without a token ([`spawn_http_auth`]) the server has no authentication.
pub fn spawn_http(server: JouleonServer, addr: SocketAddr) -> std::io::Result<HttpServer> {
    spawn_http_auth(server, addr, None)
}

/// Like [`spawn_http`]; with `token`, every request must carry
/// `Authorization: Bearer <token>`. Used by the desktop app.
pub fn spawn_http_auth(
    server: JouleonServer,
    addr: SocketAddr,
    token: Option<String>,
) -> std::io::Result<HttpServer> {
    let std_listener = std::net::TcpListener::bind(addr)?;
    std_listener.set_nonblocking(true)?;
    let local = std_listener.local_addr()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (tx, rx) = oneshot::channel::<()>();
    let thread = std::thread::Builder::new()
        .name("jouleon-mcp-http".into())
        .spawn(move || {
            runtime.block_on(async move {
                let listener = match TcpListener::from_std(std_listener) {
                    Ok(l) => l,
                    Err(_) => return,
                };
                tokio::spawn(serve_http_on_auth(server, listener, token));
                // Runs until stop() sends or the HttpServer is dropped (sender dropped).
                let _ = rx.await;
            });
            // Dropping the runtime here cancels the accept loop and every connection task.
            drop(runtime);
        })?;
    Ok(HttpServer {
        addr: local,
        shutdown: Some(tx),
        thread: Some(thread),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    #[test]
    fn loopback_bind_allows_loopback_hosts_only() {
        let c = config_for("127.0.0.1".parse().unwrap());
        assert_eq!(c.allowed_hosts, LOOPBACK_HOSTS);
        assert_eq!(c.allowed_origins, LOOPBACK_ORIGINS);
    }

    #[test]
    fn specific_bind_adds_its_address() {
        let c = config_for("192.168.1.10".parse().unwrap());
        assert!(c.allowed_hosts.contains(&"192.168.1.10".to_string()));
        assert!(c
            .allowed_origins
            .contains(&"http://192.168.1.10:*".to_string()));
        let c = config_for("fd00::1".parse().unwrap());
        assert!(c.allowed_hosts.contains(&"fd00::1".to_string()));
        assert!(c
            .allowed_origins
            .contains(&"http://[fd00::1]:*".to_string()));
    }

    #[test]
    fn generated_tokens_are_random_hex() {
        let a = generate_token().unwrap();
        let b = generate_token().unwrap();
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
        validate_token(&a).unwrap();
    }

    #[test]
    fn token_rules_and_header_check() {
        assert!(validate_token("short").is_err());
        assert!(validate_token("with space inside 1234").is_err());
        assert!(validate_token(&"x".repeat(257)).is_err());
        let token = "0123456789abcdef";
        let req = |v: &str| {
            Request::builder()
                .header(hyper::header::AUTHORIZATION, v)
                .body(())
                .unwrap()
        };
        assert!(authorized(&req("Bearer 0123456789abcdef"), token));
        assert!(authorized(&req("bearer  0123456789abcdef "), token));
        assert!(!authorized(&req("Bearer 0123456789abcdeF"), token));
        assert!(!authorized(&req("Bearer 0123456789abcde"), token));
        assert!(!authorized(&req("Basic 0123456789abcdef"), token));
        assert!(!authorized(&Request::new(()), token));
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
    }

    #[test]
    fn unspecified_bind_keeps_origin_check() {
        let c = config_for("0.0.0.0".parse().unwrap());
        assert!(c.allowed_hosts.is_empty());
        assert_eq!(c.allowed_origins, LOOPBACK_ORIGINS);
    }

    /// A server with `limits` on a free port of 127.0.0.1; counts the failed `accept`s.
    async fn start(limits: Limits) -> (SocketAddr, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let failed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = failed.clone();
        tokio::spawn(serve(
            JouleonServer::new(),
            listener,
            None,
            limits,
            move |_| {
                count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            },
        ));
        (addr, failed)
    }

    /// Status line and headers of the reply to an `initialize` request on a new connection,
    /// `None` if none comes within `wait`.
    async fn initialize(addr: SocketAddr, wait: Duration) -> Option<String> {
        tokio::time::timeout(wait, async {
            let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;
            let request = format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: application/json, text/event-stream\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let mut s = TcpStream::connect(addr).await.unwrap();
            s.write_all(request.as_bytes()).await.unwrap();
            let mut reply = Vec::new();
            while !reply.windows(4).any(|w| w == b"\r\n\r\n") {
                assert_ne!(s.read_buf(&mut reply).await.unwrap(), 0, "no reply");
            }
            String::from_utf8_lossy(&reply).into_owned()
        })
        .await
        .ok()
    }

    const LONG: Duration = Duration::from_secs(10);

    /// Idle and half-sent connections are closed after the header timeout and free their place.
    #[tokio::test]
    async fn idle_connections_make_room_again() {
        let (addr, _) = start(Limits {
            connections: 4,
            header: Duration::from_millis(500),
            ..LIMITS
        })
        .await;
        let mut idle = Vec::new();
        for k in 0..4 {
            let mut s = TcpStream::connect(addr).await.unwrap();
            if k % 2 == 0 {
                s.write_all(b"POST /mcp HTTP/1.1\r\nHost:").await.unwrap();
            }
            idle.push(s);
        }
        // All places are taken: no answer yet, but one as soon as the idle ones are closed.
        assert_eq!(initialize(addr, Duration::from_millis(100)).await, None);
        let reply = initialize(addr, LONG).await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    }

    /// The header timeout does not end a stream on which the client waits for messages.
    #[tokio::test]
    async fn an_open_event_stream_outlives_the_header_timeout() {
        let header = Duration::from_millis(200);
        let (addr, _) = start(Limits { header, ..LIMITS }).await;
        let reply = initialize(addr, LONG).await.unwrap();
        let id = reply
            .lines()
            .find_map(|l| l.strip_prefix("mcp-session-id: "))
            .unwrap();
        let mut s = TcpStream::connect(addr).await.unwrap();
        let get = format!(
            "GET /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: text/event-stream\r\nMcp-Session-Id: {id}\r\n\r\n"
        );
        s.write_all(get.as_bytes()).await.unwrap();
        let mut got = Vec::new();
        let closed = tokio::time::timeout(5 * header, async {
            while s.read_buf(&mut got).await.unwrap() != 0 {}
        })
        .await;
        let got = String::from_utf8_lossy(&got);
        assert!(got.starts_with("HTTP/1.1 200"), "{got}");
        assert!(closed.is_err(), "the server closed the stream: {got}");
    }

    #[tokio::test]
    async fn sessions_over_the_limit_are_refused_until_one_is_closed() {
        let (addr, _) = start(Limits {
            sessions: 3,
            ..LIMITS
        })
        .await;
        let mut last = String::new();
        for _ in 0..3 {
            last = initialize(addr, LONG).await.unwrap();
            assert!(last.starts_with("HTTP/1.1 200"), "{last}");
        }
        let refused = initialize(addr, LONG).await.unwrap();
        assert!(refused.starts_with("HTTP/1.1 503"), "{refused}");

        let id = last
            .lines()
            .find_map(|l| l.strip_prefix("mcp-session-id: "))
            .unwrap();
        let mut s = TcpStream::connect(addr).await.unwrap();
        let delete = format!(
            "DELETE /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nMcp-Session-Id: {id}\r\nConnection: close\r\n\r\n"
        );
        s.write_all(delete.as_bytes()).await.unwrap();
        let mut reply = String::new();
        s.read_to_string(&mut reply).await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 2"), "{reply}");
        let reply = initialize(addr, LONG).await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    }

    /// A process without free file descriptors goes on serving once some are free. The test runs
    /// itself again with a low limit, which applies to the whole process.
    #[cfg(unix)]
    #[test]
    fn the_server_survives_running_out_of_file_descriptors() {
        const CHILD: &str = "JOULEON_MCP_TEST_FEW_DESCRIPTORS";
        if std::env::var_os(CHILD).is_none() {
            let out = std::process::Command::new("sh")
                .args(["-c", r#"ulimit -n 48 && exec "$0" "$@""#])
                .arg(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "http::tests::the_server_survives_running_out_of_file_descriptors",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && text.contains("1 passed"), "{text}");
            return;
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let (addr, failed) = start(LIMITS).await;
                let mut open = Vec::new();
                while let Ok(s) = TcpStream::connect(addr).await {
                    open.push(s);
                }
                tokio::time::sleep(3 * ACCEPT_PAUSE).await;
                assert!(failed.load(std::sync::atomic::Ordering::Relaxed) > 0);
                drop(open);
                let reply = initialize(addr, LONG).await.unwrap();
                assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
            });
    }
}
