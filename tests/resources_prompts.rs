//! Protocol tests for resources and prompts: raw newline-delimited JSON-RPC against the server
//! running in-process on an in-memory duplex pipe.
//!
//! Expected resource contents come from `jouleon_ai::tools::call` (`get_component`,
//! `evaluate_project`): the server must pass the tool results through unchanged. The project
//! fixture is a copy of `crates/jouleon-io/tests/data/v3_buck.jouleon` in a fresh temp dir.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use jouleon_mcp::JouleonServer;
use serde_json::{json, Value};
use tokio::io::{
    AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
};

const CLIENT_PROTOCOL: &str = "2025-06-18";
/// JSON-RPC code for invalid params.
const INVALID_PARAMS: i64 = -32602;
/// MCP code for an unknown resource (protocol revisions before 2026-07-28).
const RESOURCE_NOT_FOUND: i64 = -32002;

struct Client {
    rx: Lines<BufReader<ReadHalf<DuplexStream>>>,
    tx: WriteHalf<DuplexStream>,
    pending: HashMap<i64, Value>,
    next_id: i64,
}

impl Client {
    async fn send(&mut self, msg: Value) {
        self.tx
            .write_all(format!("{msg}\n").as_bytes())
            .await
            .unwrap();
        self.tx.flush().await.unwrap();
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await;
        loop {
            if let Some(r) = self.pending.remove(&id) {
                return r;
            }
            let line = self.rx.next_line().await.unwrap().expect("server closed");
            let msg: Value = serde_json::from_str(&line).unwrap();
            let rid = msg["id"]
                .as_i64()
                .unwrap_or_else(|| panic!("unexpected: {msg}"));
            self.pending.insert(rid, msg);
        }
    }

    /// `resources/read` of one URI; returns the single text content parsed as JSON.
    async fn read_json(&mut self, uri: &str) -> Value {
        let r = self.request("resources/read", json!({ "uri": uri })).await;
        let contents = r["result"]["contents"]
            .as_array()
            .unwrap_or_else(|| panic!("{r}"));
        assert_eq!(contents.len(), 1, "{r}");
        assert_eq!(contents[0]["uri"], uri, "{r}");
        assert_eq!(contents[0]["mimeType"], "application/json", "{r}");
        serde_json::from_str(contents[0]["text"].as_str().unwrap()).unwrap()
    }
}

async fn connect(server: JouleonServer) -> (Client, Value) {
    let (client_side, server_side) = tokio::io::duplex(1 << 20);
    let (sr, sw) = tokio::io::split(server_side);
    tokio::spawn(server.run(sr, sw));
    let (cr, cw) = tokio::io::split(client_side);
    let mut c = Client {
        rx: BufReader::new(cr).lines(),
        tx: cw,
        pending: HashMap::new(),
        next_id: 0,
    };
    let init = c
        .request(
            "initialize",
            json!({
                "protocolVersion": CLIENT_PROTOCOL,
                "capabilities": {},
                "clientInfo": { "name": "jouleon-test", "version": "0" }
            }),
        )
        .await;
    c.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .await;
    (c, init)
}

/// A fresh directory below the system temp dir, removed on drop.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A fresh, empty directory below the system temp dir.
fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "jouleon-mcp-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/shared/jouleon-io/data/v3_buck.jouleon")
}

/// Temp layout: `<base>/projects/buck.jouleon` (fixture copy), `<base>/projects/notes.txt`
/// (ignored), `<base>/secret.jouleon` outside the project dir. Returns (base guard, projects).
fn project_layout(tag: &str) -> (TempDir, PathBuf) {
    let base = temp_dir(tag);
    let projects = base.join("projects");
    std::fs::create_dir(&projects).unwrap();
    std::fs::copy(fixture(), projects.join("buck.jouleon")).unwrap();
    std::fs::write(projects.join("notes.txt"), "not a project").unwrap();
    std::fs::write(base.join("secret.jouleon"), "{\"secret\": true}").unwrap();
    (TempDir(base), projects)
}

fn uris(list: &Value) -> Vec<String> {
    list["result"]["resources"]
        .as_array()
        .unwrap_or_else(|| panic!("{list}"))
        .iter()
        .map(|r| r["uri"].as_str().unwrap().to_string())
        .collect()
}

fn component_ids() -> Vec<String> {
    let mut ids: Vec<String> = jouleon_library::builtin()
        .into_iter()
        .map(|s| s.id)
        .collect();
    ids.extend(jouleon_library::builtin_igbts().into_iter().map(|r| r.id));
    ids
}

#[tokio::test]
async fn initialize_reports_resources_and_prompts_capabilities() {
    let (_c, init) = connect(JouleonServer::new()).await;
    let caps = &init["result"]["capabilities"];
    assert!(caps["resources"].is_object(), "{init}");
    assert!(caps["prompts"].is_object(), "{init}");
    assert!(caps["tools"].is_object(), "{init}");
}

#[tokio::test]
async fn without_project_dir_only_components_are_listed() {
    let (mut c, _) = connect(JouleonServer::new()).await;
    let list = c.request("resources/list", json!({})).await;
    let expected: Vec<String> = component_ids()
        .iter()
        .map(|id| format!("jouleon://component/{id}"))
        .collect();
    assert_eq!(uris(&list), expected);

    let t = c.request("resources/templates/list", json!({})).await;
    let templates: Vec<&str> = t["result"]["resourceTemplates"]
        .as_array()
        .unwrap_or_else(|| panic!("{t}"))
        .iter()
        .map(|t| t["uriTemplate"].as_str().unwrap())
        .collect();
    assert_eq!(templates, ["jouleon://component/{id}"]);

    let r = c
        .request("resources/read", json!({ "uri": "jouleon://project/buck" }))
        .await;
    assert_eq!(r["error"]["code"], RESOURCE_NOT_FOUND, "{r}");
    assert!(r["error"]["message"]
        .as_str()
        .unwrap()
        .contains("--project-dir"));
}

#[tokio::test]
async fn component_resource_is_get_component_result() {
    let (mut c, _) = connect(JouleonServer::new()).await;
    for id in component_ids() {
        let expected = jouleon_ai::tools::call("get_component", &json!({ "id": id })).unwrap();
        let got = c.read_json(&format!("jouleon://component/{id}")).await;
        assert_eq!(got, expected, "{id}");
    }
    let r = c
        .request(
            "resources/read",
            json!({ "uri": "jouleon://component/no-such-part" }),
        )
        .await;
    assert_eq!(r["error"]["code"], RESOURCE_NOT_FOUND, "{r}");
}

#[tokio::test]
async fn project_resources_are_listed_and_read() {
    let (_base, projects) = project_layout("read");
    let (mut c, _) = connect(JouleonServer::with_project_dir(&projects).unwrap()).await;

    let list = c.request("resources/list", json!({})).await;
    let all = uris(&list);
    let project_uris: Vec<&String> = all
        .iter()
        .filter(|u| u.starts_with("jouleon://project/"))
        .collect();
    assert_eq!(
        project_uris,
        ["jouleon://project/buck", "jouleon://project/buck/result"],
        "{list}"
    );
    assert_eq!(all.len(), component_ids().len() + 2);

    let t = c.request("resources/templates/list", json!({})).await;
    assert_eq!(
        t["result"]["resourceTemplates"].as_array().unwrap().len(),
        3,
        "{t}"
    );

    // The project resource is the file, unchanged.
    let r = c
        .request("resources/read", json!({ "uri": "jouleon://project/buck" }))
        .await;
    let text = r["result"]["contents"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{r}"));
    assert_eq!(text, std::fs::read_to_string(fixture()).unwrap());

    // The result resource is the evaluate_project tool result on that file.
    let project: Value = serde_json::from_str(text).unwrap();
    let expected =
        jouleon_ai::tools::call("evaluate_project", &json!({ "project": project })).unwrap();
    let got = c.read_json("jouleon://project/buck/result").await;
    assert_eq!(got, expected);
    assert!(got["total_loss_w"].is_number(), "{got}");

    let r = c
        .request(
            "resources/read",
            json!({ "uri": "jouleon://project/missing" }),
        )
        .await;
    assert_eq!(r["error"]["code"], RESOURCE_NOT_FOUND, "{r}");
}

#[tokio::test]
async fn path_traversal_is_rejected() {
    let (base, projects) = project_layout("traversal");
    let escape = format!("{}/secret", base.0.display());
    #[cfg(unix)]
    std::os::unix::fs::symlink(base.0.join("secret.jouleon"), projects.join("link.jouleon"))
        .unwrap();
    let (mut c, _) = connect(JouleonServer::with_project_dir(&projects).unwrap()).await;

    let mut bad = vec![
        "jouleon://project/../secret".to_string(),
        "jouleon://project/..%2Fsecret".to_string(),
        "jouleon://project/..".to_string(),
        "jouleon://project/../secret/result".to_string(),
        format!("jouleon://project/{escape}"),
        format!("jouleon://project/{}", escape.replace('/', "%2F")),
        "jouleon://project/sub%5C..%5Csecret".to_string(),
    ];
    if cfg!(unix) {
        bad.push("jouleon://project/link".to_string());
        bad.push("jouleon://project/link/result".to_string());
    }
    for uri in &bad {
        let r = c.request("resources/read", json!({ "uri": uri })).await;
        assert_eq!(r["error"]["code"], INVALID_PARAMS, "{uri}: {r}");
        assert!(r.get("result").is_none(), "{uri}: {r}");
        assert!(!r.to_string().contains("secret\\\": true"), "{uri}: {r}");
    }

    // The escaping symlink is not listed either.
    let list = c.request("resources/list", json!({})).await;
    assert!(!uris(&list).iter().any(|u| u.contains("link")), "{list}");
}

#[tokio::test]
async fn prompts_are_listed_with_arguments() {
    let (mut c, _) = connect(JouleonServer::new()).await;
    let r = c.request("prompts/list", json!({})).await;
    let prompts = r["result"]["prompts"]
        .as_array()
        .unwrap_or_else(|| panic!("{r}"));
    let got: Vec<(String, Vec<String>)> = prompts
        .iter()
        .map(|p| {
            let args = p["arguments"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| {
                    assert_eq!(a["required"], true, "{p}");
                    a["name"].as_str().unwrap().to_string()
                })
                .collect();
            (p["name"].as_str().unwrap().to_string(), args)
        })
        .collect();
    let expected = [
        ("loss_balance", vec!["project"]),
        ("size_heatsink", vec!["project", "t_j_max_c"]),
        ("compare_parts", vec!["topology", "parts"]),
        ("new_circuit", vec!["description"]),
    ];
    assert_eq!(got.len(), expected.len(), "{r}");
    for ((name, args), (en, ea)) in got.iter().zip(expected) {
        assert_eq!(name, en);
        assert_eq!(args, &ea);
    }
}

/// Text of the first prompt message.
fn first_text(r: &Value) -> &str {
    let m = &r["result"]["messages"][0];
    assert_eq!(m["role"], "user", "{r}");
    assert_eq!(m["content"]["type"], "text", "{r}");
    m["content"]["text"].as_str().unwrap()
}

#[tokio::test]
async fn prompts_get_builds_tool_based_instructions() {
    let (_base, projects) = project_layout("prompts");
    let (mut c, _) = connect(JouleonServer::with_project_dir(&projects).unwrap()).await;

    let r = c
        .request(
            "prompts/get",
            json!({ "name": "loss_balance", "arguments": { "project": "buck" } }),
        )
        .await;
    let text = first_text(&r);
    assert!(text.contains("evaluate_project"), "{text}");
    assert!(
        text.contains(jouleon_mcp::prompts::NO_CALCULATION_RULE),
        "{text}"
    );
    // The project file is attached as an embedded resource.
    let att = &r["result"]["messages"][1]["content"];
    assert_eq!(att["type"], "resource", "{r}");
    assert_eq!(att["resource"]["uri"], "jouleon://project/buck");
    assert_eq!(
        att["resource"]["text"].as_str().unwrap(),
        std::fs::read_to_string(fixture()).unwrap()
    );

    let r = c
        .request(
            "prompts/get",
            json!({ "name": "size_heatsink",
                    "arguments": { "project": "buck", "t_j_max_c": "125" } }),
        )
        .await;
    let text = first_text(&r);
    assert!(text.contains("125 °C"), "{text}");
    assert!(text.contains("r_sink_ambient"), "{text}");
    assert!(
        text.contains(jouleon_mcp::prompts::NO_CALCULATION_RULE),
        "{text}"
    );

    let r = c
        .request(
            "prompts/get",
            json!({ "name": "compare_parts",
                    "arguments": { "topology": "buck",
                                   "parts": "example-si-100v, example-gan-650v" } }),
        )
        .await;
    let text = first_text(&r);
    assert!(text.contains("buck_losses"), "{text}");
    assert!(text.contains("example-gan-650v"), "{text}");
    assert!(
        text.contains(jouleon_mcp::prompts::NO_CALCULATION_RULE),
        "{text}"
    );

    for (name, args) in [
        ("loss_balance", json!({ "project": "missing" })),
        ("loss_balance", json!({ "project": "../secret" })),
        ("size_heatsink", json!({ "project": "buck" })),
        (
            "compare_parts",
            json!({ "topology": "flyback", "parts": "a,b" }),
        ),
        ("no_such_prompt", json!({})),
    ] {
        let r = c
            .request("prompts/get", json!({ "name": name, "arguments": args }))
            .await;
        assert!(r["error"]["code"].is_i64(), "{name}: {r}");
        assert!(r.get("result").is_none(), "{name}: {r}");
    }
}

#[tokio::test]
async fn prompts_without_project_dir_ask_for_the_file() {
    let (mut c, _) = connect(JouleonServer::new()).await;
    let r = c
        .request(
            "prompts/get",
            json!({ "name": "loss_balance", "arguments": { "project": "buck" } }),
        )
        .await;
    assert!(first_text(&r).contains("ask the user"), "{r}");
    assert_eq!(r["result"]["messages"].as_array().unwrap().len(), 1, "{r}");
}
