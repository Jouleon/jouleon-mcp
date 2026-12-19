//! Streamable HTTP transport tests: the server runs in-process on an ephemeral port on
//! 127.0.0.1, a minimal HTTP/1.1 client (hyper) sends MCP requests as a client like Claude Code
//! does (POST /mcp, `Mcp-Session-Id` after initialize, responses as JSON or SSE).
//!
//! The expected tool list comes from `jouleon_ai::tools::specs()` and the expected tool result
//! from `jouleon_ai::tools::call()`: the server must pass them through unchanged.

use std::net::SocketAddr;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};

/// Protocol revision the test client asks for (one with sessions and the handshake).
const CLIENT_PROTOCOL: &str = "2025-06-18";

/// Upper bound for one HTTP exchange; a hanging server fails the test instead of blocking.
const TIMEOUT: Duration = Duration::from_secs(10);

async fn start() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(jouleon_mcp::serve_http_on(listener));
    addr
}

/// Response of one HTTP exchange.
struct Reply {
    status: StatusCode,
    session: Option<String>,
    /// JSON-RPC message from the body (plain JSON or the first SSE `data:` event with JSON).
    message: Option<Value>,
    body: String,
}

/// Extracts the JSON-RPC message with an `id` from a JSON or SSE body.
fn parse_message(content_type: &str, body: &str) -> Option<Value> {
    if content_type.starts_with("application/json") {
        return serde_json::from_str(body).ok();
    }
    body.lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
        .find(|m| m.get("id").is_some())
}

/// Reads the body until it ends or holds a complete JSON-RPC response (SSE streams may stay
/// open after the response event).
async fn read_body(mut body: hyper::body::Incoming, content_type: &str) -> String {
    let mut text = String::new();
    while let Some(frame) = body.frame().await {
        if let Ok(data) = frame.unwrap().into_data() {
            text.push_str(std::str::from_utf8(&data).unwrap());
            if content_type.starts_with("text/event-stream")
                && text.contains("\n\n")
                && parse_message(content_type, &text).is_some()
            {
                break;
            }
        }
    }
    text
}

/// Sends one request on a fresh connection. `headers` are added to the defaults.
async fn exchange(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Reply {
    tokio::time::timeout(TIMEOUT, async {
        let stream = TcpStream::connect(addr).await.unwrap();
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .unwrap();
        tokio::spawn(conn);
        let mut req = Request::builder().method(method).uri(path);
        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
            req = req.header("host", format!("127.0.0.1:{}", addr.port()));
        }
        req = req
            .header("accept", "application/json, text/event-stream")
            .header("content-type", "application/json");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let payload = body.map(|b| b.to_string()).unwrap_or_default();
        let resp = sender
            .send_request(req.body(Full::new(Bytes::from(payload))).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let session = resp
            .headers()
            .get("mcp-session-id")
            .map(|v| v.to_str().unwrap().to_string());
        let content_type = resp
            .headers()
            .get("content-type")
            .map(|v| v.to_str().unwrap().to_string())
            .unwrap_or_default();
        let body = read_body(resp.into_body(), &content_type).await;
        Reply {
            status,
            session,
            message: parse_message(&content_type, &body),
            body,
        }
    })
    .await
    .expect("HTTP exchange timed out")
}

fn initialize_request() -> Value {
    json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": CLIENT_PROTOCOL,
        "capabilities": {},
        "clientInfo": { "name": "jouleon-http-test", "version": "0" }
    }})
}

/// MCP client session over HTTP: initialize handshake done, session id known.
struct Session {
    addr: SocketAddr,
    id: String,
    init: Value,
}

impl Session {
    async fn open(addr: SocketAddr) -> Self {
        let r = exchange(addr, "POST", "/mcp", &[], Some(initialize_request())).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let id = r.session.expect("no Mcp-Session-Id on initialize");
        let init = r
            .message
            .unwrap_or_else(|| panic!("no message: {}", r.body));
        let s = Self { addr, id, init };
        let n = s
            .post(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
        assert_eq!(n.status, StatusCode::ACCEPTED, "{}", n.body);
        s
    }

    async fn post(&self, msg: Value) -> Reply {
        exchange(
            self.addr,
            "POST",
            "/mcp",
            &[
                ("mcp-session-id", &self.id),
                ("mcp-protocol-version", CLIENT_PROTOCOL),
            ],
            Some(msg),
        )
        .await
    }

    async fn request(&self, id: i64, method: &str, params: Value) -> Value {
        let r = self
            .post(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let m = r
            .message
            .unwrap_or_else(|| panic!("no message: {}", r.body));
        assert_eq!(m["id"], id, "{m}");
        m
    }
}

#[tokio::test]
async fn initialize_tools_list_and_call_over_http() {
    let addr = start().await;
    let s = Session::open(addr).await;
    let r = &s.init["result"];
    assert_eq!(r["serverInfo"]["name"], "jouleon", "{}", s.init);
    assert_eq!(r["protocolVersion"], CLIENT_PROTOCOL, "{}", s.init);
    assert!(r["capabilities"]["tools"].is_object(), "{}", s.init);

    // tools/list equals the shared tool definition.
    let list = s.request(2, "tools/list", json!({})).await;
    let tools = list["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("{list}"));
    let specs = jouleon_ai::tools::specs();
    assert_eq!(tools.len(), specs.len(), "{list}");
    for (tool, spec) in tools.iter().zip(&specs) {
        assert_eq!(tool["name"], spec.name);
        assert_eq!(tool["description"], spec.description);
        assert_eq!(tool["inputSchema"], spec.client_input_schema());
    }

    // tools/call buck_losses passes the shared tool result through unchanged.
    let components = jouleon_ai::tools::call("list_components", &json!({})).unwrap();
    let part = components[0]["id"].as_str().unwrap();
    let args = json!({
        "v_in": 48.0, "v_out": 12.0, "i_out": 20.0, "i_ripple": 4.0, "f_sw": 200e3,
        "high_side": part, "low_side": part, "t_ambient": 40.0, "r_th_case_ambient": 2.0
    });
    let expected = jouleon_ai::tools::call("buck_losses", &args).unwrap();
    let call = s
        .request(
            3,
            "tools/call",
            json!({ "name": "buck_losses", "arguments": args }),
        )
        .await;
    let result = &call["result"];
    assert_eq!(result["isError"], false, "{call}");
    assert!(expected.is_object());
    assert_eq!(result["structuredContent"], expected, "{call}");
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, expected);

    // A tool error is a result with isError, as over stdio.
    let bad = s
        .request(
            4,
            "tools/call",
            json!({ "name": "buck_losses", "arguments": { "v_in": 48.0 } }),
        )
        .await;
    assert_eq!(bad["result"]["isError"], true, "{bad}");
}

#[tokio::test]
async fn foreign_origin_is_rejected() {
    let addr = start().await;
    for origin in [
        "http://evil.example",
        "https://attacker.example:8765",
        "null",
    ] {
        let r = exchange(
            addr,
            "POST",
            "/mcp",
            &[("origin", origin)],
            Some(initialize_request()),
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{origin}: {}", r.body);
        assert!(r.session.is_none());
    }
}

#[tokio::test]
async fn loopback_origin_is_accepted() {
    let addr = start().await;
    for origin in ["http://localhost:6274", "http://127.0.0.1:3000"] {
        let r = exchange(
            addr,
            "POST",
            "/mcp",
            &[("origin", origin)],
            Some(initialize_request()),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{origin}: {}", r.body);
    }
}

#[tokio::test]
async fn foreign_host_is_rejected() {
    let addr = start().await;
    // DNS rebinding: a foreign name resolving to 127.0.0.1 arrives with that name as Host.
    let r = exchange(
        addr,
        "POST",
        "/mcp",
        &[("host", "rebind.attacker.example")],
        Some(initialize_request()),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
}

#[tokio::test]
async fn other_paths_are_not_found() {
    let addr = start().await;
    let r = exchange(addr, "POST", "/", &[], Some(initialize_request())).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
}

/// Reads one resource over HTTP and returns its text.
async fn read_resource_text(s: &Session, id: i64, uri: &str) -> String {
    let m = s.request(id, "resources/read", json!({ "uri": uri })).await;
    m["result"]["contents"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{m}"))
        .to_string()
}

#[tokio::test]
async fn background_server_serves_the_app_project_until_stopped() {
    let project = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/shared/jouleon-io/data/v3_buck.jouleon"
    ))
    .unwrap();
    let current = jouleon_mcp::CurrentProject::new();
    let server = jouleon_mcp::JouleonServer::new().with_current_project(current.clone());
    let handle = jouleon_mcp::spawn_http(server, "127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = handle.local_addr();
    assert!(addr.ip().is_loopback());
    assert_eq!(handle.url(), format!("http://{addr}/mcp"));
    let s = Session::open(addr).await;

    // No project open yet: not found (-32002).
    let r = s
        .post(
            json!({ "jsonrpc": "2.0", "id": 2, "method": "resources/read",
                      "params": { "uri": "jouleon://project/current" } }),
        )
        .await;
    let m = r.message.unwrap_or_else(|| panic!("{}", r.body));
    assert_eq!(m["error"]["code"], -32002, "{m}");

    // The app hands over its project; the same session sees it, unchanged.
    current.set(Some(project.clone())).unwrap();
    let text = read_resource_text(&s, 3, "jouleon://project/current").await;
    assert_eq!(text, project);
    let list = s.request(4, "resources/list", json!({})).await;
    assert!(
        list.to_string()
            .contains("jouleon://project/current/result"),
        "{list}"
    );

    // The result resource is the evaluate_project tool result on that project.
    let text = read_resource_text(&s, 5, "jouleon://project/current/result").await;
    let expected = jouleon_ai::tools::call(
        "evaluate_project",
        &json!({ "project": serde_json::from_str::<Value>(&project).unwrap() }),
    )
    .unwrap();
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), expected);

    // After stop the port is closed.
    handle.stop();
    assert!(TcpStream::connect(addr).await.is_err());
}

/// Sends one POST to `/mcp` of `addr` with an optional `Authorization` header and returns the
/// status.
async fn post_status(addr: SocketAddr, authorization: Option<&str>) -> StatusCode {
    let stream = TcpStream::connect(addr).await.unwrap();
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(conn);
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": CLIENT_PROTOCOL, "capabilities": {},
                    "clientInfo": { "name": "test", "version": "0" } } });
    let mut req = Request::post("/mcp")
        .header("host", addr.to_string())
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream");
    if let Some(a) = authorization {
        req = req.header("authorization", a);
    }
    let req = req.body(Full::new(Bytes::from(body.to_string()))).unwrap();
    let resp = tokio::time::timeout(TIMEOUT, sender.send_request(req))
        .await
        .unwrap()
        .unwrap();
    resp.status()
}

#[tokio::test]
async fn token_protected_server_refuses_requests_without_the_token() {
    let token = jouleon_mcp::generate_token().unwrap();
    let handle = jouleon_mcp::spawn_http_auth(
        jouleon_mcp::JouleonServer::new(),
        "127.0.0.1:0".parse().unwrap(),
        Some(token.clone()),
    )
    .unwrap();
    let addr = handle.local_addr();
    assert_eq!(post_status(addr, None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        post_status(addr, Some("Bearer wrong-token-0123456789")).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post_status(addr, Some(&format!("Bearer {token}"))).await,
        StatusCode::OK
    );
    handle.stop();
}
