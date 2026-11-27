//! # jouleon-mcp
//!
//! MCP server for Jouleon (Model Context Protocol, JSON-RPC 2.0 over stdio).
//!
//! Phase 0 implements the small subset of MCP that tool-calling clients need
//! (`initialize`, `tools/list`, `tools/call`, `ping`) without extra dependencies.
//! Phase 3 moves to the official Rust SDK (`rmcp`) and adds the localhost HTTP transport,
//! resources and prompts. The tools themselves come from [`jouleon_ai::tools`].

use std::io::{BufRead, Write};

use serde_json::{json, Value};

/// MCP protocol revision this server implements.
pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// Handles one JSON-RPC message. Returns `None` for notifications (no response).
pub fn handle_message(msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);

    // Notifications (no id) never get a response.
    let id = id?;

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "jouleon", "version": env!("CARGO_PKG_VERSION") },
            "instructions": "Jouleon calculates power losses and junction temperatures in power electronics. \
                             Use list_components to see available parts, then a calculation tool."
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({
            "tools": jouleon_ai::tools::specs().iter().map(|t| json!({
                "name": t.name,
                "description": t.description,
                "inputSchema": t.input_schema,
            })).collect::<Vec<_>>()
        })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            if !jouleon_ai::tools::specs().iter().any(|t| t.name == name) {
                Err((-32602, format!("unknown tool: {name}")))
            } else {
                // Tool errors are results with isError, so the model can read and correct them.
                Ok(match jouleon_ai::tools::call(name, &args) {
                    Ok(v) => json!({
                        "content": [{ "type": "text", "text": v.to_string() }],
                        "structuredContent": v,
                        "isError": false
                    }),
                    Err(e) => {
                        json!({ "content": [{ "type": "text", "text": e }], "isError": true })
                    }
                })
            }
        }
        other => Err((-32601, format!("method not found: {other}"))),
    };

    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, message)) => {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
        }
    })
}

/// Runs the server on the given streams (newline-delimited JSON-RPC, as in MCP stdio).
pub fn serve(input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle_message(&msg),
            Err(e) => Some(
                json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": e.to_string() } }),
            ),
        };
        if let Some(r) = response {
            writeln!(output, "{r}")?;
            output.flush()?;
        }
    }
    Ok(())
}

/// Runs the server on stdin/stdout.
pub fn serve_stdio() -> std::io::Result<()> {
    serve(std::io::stdin().lock(), std::io::stdout().lock())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(lines: &[Value]) -> Vec<Value> {
        let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let mut out = Vec::new();
        serve(input.as_bytes(), &mut out).unwrap();
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn session() {
        let out = run(&[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":PROTOCOL_VERSION,"capabilities":{},"clientInfo":{"name":"test","version":"0"}}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_components","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"buck_losses","arguments":{"v_in":48}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"nope"}),
        ]);
        assert_eq!(out.len(), 5, "notification must not get a response");
        assert_eq!(out[0]["result"]["serverInfo"]["name"], "jouleon");
        assert!(out[1]["result"]["tools"].as_array().unwrap().len() >= 2);
        assert_eq!(out[2]["result"]["isError"], false);
        assert_eq!(out[3]["result"]["isError"], true);
        assert_eq!(out[4]["error"]["code"], -32601);
    }
}
