//! Protocol tests: raw newline-delimited JSON-RPC messages, as an MCP client sends them over
//! stdio, against the server running in-process on an in-memory duplex pipe.
//!
//! The expected tool list comes from `jouleon_ai::tools::specs()` (the single definition), and
//! the expected tool results from `jouleon_ai::tools::call()`: the server must pass them through
//! unchanged.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};

/// Protocol revision the test client asks for (one with the `initialize` handshake).
const CLIENT_PROTOCOL: &str = "2025-06-18";

/// Simple line client on the two halves of a duplex pipe.
struct LineClient<R, W> {
    rx: Lines<BufReader<R>>,
    tx: W,
    pending: HashMap<i64, Value>,
}

impl<R, W> LineClient<R, W>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    async fn send(&mut self, msg: Value) {
        let line = format!("{msg}\n");
        self.tx.write_all(line.as_bytes()).await.unwrap();
        self.tx.flush().await.unwrap();
    }

    /// Sends a request and waits for the response with the same id.
    async fn request(&mut self, id: i64, method: &str, params: Value) -> Value {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await;
        loop {
            if let Some(r) = self.pending.remove(&id) {
                return r;
            }
            let line = self
                .rx
                .next_line()
                .await
                .unwrap()
                .expect("server closed the stream before answering");
            let msg: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(msg["jsonrpc"], "2.0", "not JSON-RPC 2.0: {msg}");
            // Server requests or notifications (no numeric id) are not expected here.
            let rid = msg["id"]
                .as_i64()
                .unwrap_or_else(|| panic!("unexpected: {msg}"));
            self.pending.insert(rid, msg);
        }
    }
}

async fn start() -> (
    LineClient<tokio::io::ReadHalf<DuplexStream>, tokio::io::WriteHalf<DuplexStream>>,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let (client_side, server_side) = tokio::io::duplex(1 << 16);
    let (server_read, server_write) = tokio::io::split(server_side);
    let server = tokio::spawn(jouleon_mcp::serve(server_read, server_write));
    let (client_read, client_write) = tokio::io::split(client_side);
    let client = LineClient {
        rx: BufReader::new(client_read).lines(),
        tx: client_write,
        pending: HashMap::new(),
    };
    (client, server)
}

/// Starts the server and runs the initialize handshake. Returns the initialize response.
async fn initialized() -> (
    LineClient<tokio::io::ReadHalf<DuplexStream>, tokio::io::WriteHalf<DuplexStream>>,
    tokio::task::JoinHandle<std::io::Result<()>>,
    Value,
) {
    let (mut c, server) = start().await;
    let init = c
        .request(
            1,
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
    (c, server, init)
}

#[tokio::test]
async fn initialize_reports_server_info_and_tools_capability() {
    let (_c, _server, init) = initialized().await;
    let r = &init["result"];
    assert_eq!(r["serverInfo"]["name"], "jouleon", "{init}");
    assert_eq!(r["protocolVersion"], CLIENT_PROTOCOL, "{init}");
    assert!(r["capabilities"]["tools"].is_object(), "{init}");
    assert!(r["instructions"]
        .as_str()
        .unwrap()
        .contains("list_components"));
}

#[tokio::test]
async fn tools_list_is_the_shared_tool_list() {
    let (mut c, _server, _) = initialized().await;
    let r = c.request(2, "tools/list", json!({})).await;
    let tools = r["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("{r}"));
    let specs = jouleon_ai::tools::specs();
    assert_eq!(tools.len(), specs.len(), "{r}");
    for (tool, spec) in tools.iter().zip(&specs) {
        assert_eq!(tool["name"], spec.name);
        assert_eq!(tool["description"], spec.description);
        assert_eq!(tool["inputSchema"], spec.client_input_schema());
    }
}

#[tokio::test]
async fn tools_list_has_the_circuit_tools() {
    let (mut c, _server, _) = initialized().await;
    let r = c.request(2, "tools/list", json!({})).await;
    let tools = r["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("{r}"));
    for name in ["transient_simulate", "periodic_steady_state"] {
        let tool = tools
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("{name} missing in tools/list: {r}"));
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        assert!(tool["inputSchema"]["required"]
            .as_array()
            .unwrap()
            .contains(&json!("dt_max")));
    }
}

#[tokio::test]
async fn tools_call_transient_simulate_matches_direct_call() {
    let (mut c, _server, _) = initialized().await;
    let args = json!({
        "circuit": { "elements": [
            { "kind": "voltage_source", "name": "V1", "nodes": ["in", "0"], "v": 10.0 },
            { "kind": "resistor", "name": "R1", "nodes": ["in", "out"], "r": 1000.0 },
            { "kind": "capacitor", "name": "C1", "nodes": ["out", "0"], "c": 1e-6 }
        ]},
        "t_stop": 1e-3, "dt_max": 1e-5,
        "probes": [{ "name": "v_c", "kind": "voltage", "nodes": ["out", "0"] }],
        "sample_times": [5e-4]
    });
    let expected = jouleon_ai::tools::call("transient_simulate", &args).unwrap();
    let r = c
        .request(
            3,
            "tools/call",
            json!({ "name": "transient_simulate", "arguments": args }),
        )
        .await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert_eq!(r["result"]["structuredContent"], expected, "{r}");
}

#[tokio::test]
async fn tools_call_magnetics_tools_match_direct_calls() {
    let (mut c, _server, _) = initialized().await;
    let r = c.request(2, "tools/list", json!({})).await;
    let tools = r["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("{r}"));
    for name in [
        "magnetics_losses",
        "field2d_rac_sweep",
        "field2d_field_map",
        "field2d_thermal",
        "field2d_transient",
        "propose_schematic",
    ] {
        assert!(
            tools.iter().any(|t| t["name"] == name),
            "{name} missing in tools/list"
        );
    }
    let args = json!({
        "core": {
            "steinmetz": { "k": 3.0, "alpha": 1.45, "beta": 2.6 },
            "v_e": 5e-6,
            "flux": { "kind": "triangle", "f": 2e5, "delta_b": 0.1, "duty": 0.25 }
        },
        "winding": {
            "r_dc_20": 0.01, "conductor": "copper", "t_winding": 100.0,
            "current": { "kind": "triangle", "i_dc": 10.0, "delta_i": 4.0, "duty": 0.25, "f": 2e5, "harmonics": 16 }
        }
    });
    let expected = jouleon_ai::tools::call("magnetics_losses", &args).unwrap();
    let r = c
        .request(
            3,
            "tools/call",
            json!({ "name": "magnetics_losses", "arguments": args }),
        )
        .await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert_eq!(r["result"]["structuredContent"], expected, "{r}");
    let r = c
        .request(
            4,
            "tools/call",
            json!({ "name": "magnetics_losses", "arguments": {} }),
        )
        .await;
    assert_eq!(r["result"]["isError"], true, "{r}");
}

#[tokio::test]
async fn tools_call_passes_result_through_unchanged() {
    let (mut c, _server, _) = initialized().await;
    let r = c
        .request(
            3,
            "tools/call",
            json!({ "name": "list_components", "arguments": {} }),
        )
        .await;
    let expected = jouleon_ai::tools::call("list_components", &json!({})).unwrap();
    let result = &r["result"];
    assert_eq!(result["isError"], false, "{r}");
    // `list_components` returns an array; MCP only allows an object as `structuredContent`,
    // so the array travels as JSON text.
    assert!(expected.is_array());
    assert!(result.get("structuredContent").is_none(), "{r}");
    assert_eq!(result["content"][0]["type"], "text");
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, expected);
}

#[tokio::test]
async fn tools_call_buck_losses_matches_direct_call() {
    let (mut c, _server, _) = initialized().await;
    let components = jouleon_ai::tools::call("list_components", &json!({})).unwrap();
    let part = components[0]["id"].as_str().unwrap();
    let args = json!({
        "v_in": 48.0, "v_out": 12.0, "i_out": 20.0, "i_ripple": 4.0, "f_sw": 200e3,
        "high_side": part, "low_side": part, "t_ambient": 40.0, "r_th_case_ambient": 2.0
    });
    let expected = jouleon_ai::tools::call("buck_losses", &args).unwrap();
    let r = c
        .request(
            4,
            "tools/call",
            json!({ "name": "buck_losses", "arguments": args }),
        )
        .await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert!(expected.is_object());
    assert_eq!(r["result"]["structuredContent"], expected, "{r}");
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(text).unwrap(), expected);
}

#[tokio::test]
async fn tools_call_invalid_arguments_is_a_tool_error() {
    let (mut c, _server, _) = initialized().await;
    let args = json!({ "v_in": 48 });
    let expected = jouleon_ai::tools::call("buck_losses", &args).unwrap_err();
    let r = c
        .request(
            5,
            "tools/call",
            json!({ "name": "buck_losses", "arguments": args }),
        )
        .await;
    // A tool error is a result with isError, so the model can read and correct it.
    assert!(r.get("error").is_none(), "{r}");
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert_eq!(r["result"]["content"][0]["text"], expected, "{r}");
}

#[tokio::test]
async fn tools_call_unknown_tool_is_invalid_params() {
    let (mut c, _server, _) = initialized().await;
    let r = c
        .request(
            6,
            "tools/call",
            json!({ "name": "no_such_tool", "arguments": {} }),
        )
        .await;
    assert_eq!(r["error"]["code"], -32602, "{r}");
    assert!(r["error"]["message"]
        .as_str()
        .unwrap()
        .contains("no_such_tool"));
}

#[tokio::test]
async fn unknown_method_is_method_not_found() {
    let (mut c, _server, _) = initialized().await;
    let r = c.request(7, "nope/nothing", json!({})).await;
    assert_eq!(r["error"]["code"], -32601, "{r}");
}

#[tokio::test]
async fn ping_answers_and_server_ends_when_client_closes() {
    let (mut c, server, _) = initialized().await;
    let r = c.request(8, "ping", json!({})).await;
    assert!(r["result"].is_object(), "{r}");
    drop(c);
    let ended = tokio::time::timeout(Duration::from_secs(5), server).await;
    ended
        .expect("server did not stop after the client closed the stream")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn tools_call_field2d_thermal_matches_direct_call() {
    let (mut c, _server, _) = initialized().await;
    let args = json!({
        "template": "insulated_round_wire",
        "geometry": { "r_wire": 1e-3, "r_insulation": 2e-3 },
        "materials": { "lambda_wire": 400.0, "lambda_insulation": 0.2 },
        "boundary": { "h": 10.0, "t_amb": 25.0 },
        "q": 1e7, "fineness": 0.25, "points": [[0.0, 0.0]]
    });
    let expected = jouleon_ai::tools::call("field2d_thermal", &args).unwrap();
    let r = c
        .request(
            3,
            "tools/call",
            json!({ "name": "field2d_thermal", "arguments": args }),
        )
        .await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert_eq!(r["result"]["structuredContent"], expected, "{r}");
    let r = c
        .request(
            4,
            "tools/call",
            json!({ "name": "field2d_transient", "arguments": { "template": "custom" } }),
        )
        .await;
    assert_eq!(r["result"]["isError"], true, "{r}");
}

/// A project of `examples/projects` as JSON.
fn example(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/shared/examples/projects")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[tokio::test]
async fn tools_call_v2_tools_match_direct_calls() {
    let (mut c, _server, _) = initialized().await;
    let schematic: Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/shared/jouleon-io/data/schematic_buck.jsch.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let cases = [
        (
            "load_profile_simulate",
            json!({ "project": example("buck-drive-cycle.jouleon"), "max_points": 40,
                    "load_profile": { "channels": ["load_current"], "time": [0.0, 10.0, 20.0],
                                      "values": [[10.0], [25.0], [10.0]], "h_max": 0.5 } }),
        ),
        (
            "magnetics_design",
            json!({ "project": example("buck-inductor-design.jouleon") }),
        ),
        (
            "optimize_design",
            json!({ "project": example("buck-optimizer.jouleon"), "mode": "sweep", "points": 4 }),
        ),
        (
            "schematic_create",
            json!({ "title": "RC", "probes": ["out"], "circuit": { "elements": [
                { "kind": "voltage_source", "name": "V1", "nodes": ["in", "0"], "v": 10.0 },
                { "kind": "resistor", "name": "R1", "nodes": ["in", "out"], "r": 1000.0 },
                { "kind": "capacitor", "name": "C1", "nodes": ["out", "0"], "c": 1e-6 }
            ]} }),
        ),
        ("schematic_to_netlist", json!({ "schematic": schematic })),
        (
            "schematic_simulate",
            json!({ "schematic": schematic, "t_stop": 2e-5, "dt_max": 1e-7, "sample_times": [2e-5] }),
        ),
        (
            "simulate_mission",
            json!({ "foster": [{ "r_th": 0.5, "tau": 2.0 }], "h_max": 0.5,
                    "profile": { "channels": ["p_w"], "time": [0.0, 5.0, 10.0],
                                 "values": [[40.0], [0.0], [0.0]] } }),
        ),
        (
            "rainflow",
            json!({ "series": [-2.0, 1.0, -3.0, 5.0, -1.0, 3.0, -4.0, 4.0, -2.0] }),
        ),
        (
            "lifetime_estimate",
            json!({ "model": { "model": "lesit" }, "series": [40.0, 100.0, 40.0], "duration_s": 10.0 }),
        ),
        ("transformer_design", json!({ "example": true })),
        (
            "measurement_chain",
            json!({ "signal": { "h": 1e-5, "x": [0.0, 0.5, 1.0, 0.5, 0.0, -0.5, -1.0, -0.5, 0.0] },
                    "sensor": { "sensitivity": 0.1, "f_bw": 1e4 },
                    "converter": { "f_data": 2e4, "sinc_order": 1, "v_min": -1.0, "v_max": 1.0, "bits": 12 } }),
        ),
        (
            "lc_from_parameters",
            json!({ "model": "inductance_factor", "a_l": 1e-7, "turns": 20 }),
        ),
        (
            "converter_filter_design",
            json!({ "topology": "buck", "v_in": 48.0, "v_out": 12.0, "i_out": 20.0, "f_sw": 2e5,
                    "i_ripple": 4.0, "delta_v": 0.05 }),
        ),
        (
            "controller_design",
            json!({ "topology": "buck", "v_in": 48.0, "v_out": 12.0, "i_out": 20.0, "l": 4.7e-6,
                    "c_out": 2e-4, "f_sw": 2e5 }),
        ),
        (
            "import_plecs_model",
            json!({ "xml": include_str!("shared/jouleon-io/data/plecs_example.xml"),
                    "i": 50.0, "v": 800.0, "t_j": 125.0 }),
        ),
        (
            "double_pulse_test",
            json!({ "device": "example-detailed-sic-1200v", "v_bus": 800.0, "i_load": 30.0,
                    "drive": { "v_on": 15, "v_off": -4, "r_g_on": 10, "r_g_off": 5 },
                    "l_loop": 2e-8 }),
        ),
        (
            "propose_schematic",
            json!({ "image_width": 400, "image_height": 300,
                    "parts": [
                        { "name": "V1", "kind": "voltage_source", "box": [50, 100, 90, 200],
                          "first_pin": "top", "text": "10V" },
                        { "name": "R1", "kind": "resistor", "box": [300, 100, 330, 200],
                          "text": "1k" }],
                    "nets": [["V1.plus", "R1.a"], ["V1.minus", "R1.b"]] }),
        ),
    ];
    for (k, (name, args)) in cases.into_iter().enumerate() {
        let expected = jouleon_ai::tools::call(name, &args).unwrap();
        let r = c
            .request(
                20 + k as i64,
                "tools/call",
                json!({ "name": name, "arguments": args }),
            )
            .await;
        assert_eq!(r["result"]["isError"], false, "{name}: {r}");
        assert_eq!(r["result"]["structuredContent"], expected, "{name}");
    }
    // Tool errors (no project) come back as MCP tool errors.
    for (k, name) in [
        "load_profile_simulate",
        "optimize_design",
        "magnetics_design",
    ]
    .into_iter()
    .enumerate()
    {
        let r = c
            .request(
                40 + k as i64,
                "tools/call",
                json!({ "name": name, "arguments": {} }),
            )
            .await;
        assert_eq!(r["result"]["isError"], true, "{name}: {r}");
    }
}

/// V23-AI-01: the topology loss tools are listed and a call returns the shared tool's result.
#[tokio::test]
async fn tools_call_topology_tools_match_direct_calls() {
    let (mut c, _server, _) = initialized().await;
    let r = c.request(2, "tools/list", json!({})).await;
    let tools = r["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("{r}"));
    for name in [
        "boost_losses",
        "dab_losses",
        "full_bridge_losses",
        "flyback_losses",
        "push_pull_losses",
        "cllc_losses",
        "bidirectional_cll_losses",
    ] {
        assert!(tools.iter().any(|t| t["name"] == name), "{name} missing");
    }
    let fet = json!({ "r_ds_on_25": 0.004, "e_on_ref": 6e-5, "e_off_ref": 4e-5,
                      "i_ref": 50.0, "v_ref": 50.0 });
    let args = json!({ "v_in": 12.0, "v_out": 48.0, "i_out": 5.0, "i_ripple": 4.0, "f_sw": 2e5,
                       "high_side_device": fet, "low_side_device": fet });
    let expected = jouleon_ai::tools::call("boost_losses", &args).unwrap();
    let r = c
        .request(
            3,
            "tools/call",
            json!({ "name": "boost_losses", "arguments": args }),
        )
        .await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert_eq!(r["result"]["structuredContent"], expected, "{r}");
    // Reference value (tests/reference/topology/boost-ccm-sync): D = 1 - 12/48.
    assert!((expected["duty"].as_f64().unwrap() - 0.75).abs() < 1e-12);
}

/// V23-AI-03: `cllc_losses` is listed with its schema and a call returns the shared tool's
/// result (case `topology/cllc-fha`: FHA power 2986.38 W of the template tank).
#[tokio::test]
async fn tools_call_cllc_losses_matches_the_direct_call() {
    let (mut c, _server, _) = initialized().await;
    let r = c.request(2, "tools/list", json!({})).await;
    let tool = r["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("{r}"))
        .iter()
        .find(|t| t["name"] == "cllc_losses")
        .unwrap_or_else(|| panic!("cllc_losses missing: {r}"))
        .clone();
    assert!(tool["inputSchema"]["properties"]["direction"]["enum"]
        .as_array()
        .unwrap()
        .contains(&json!("reverse")));
    let fet = json!({ "r_ds_on_25": 0.05, "e_on_ref": 1.5e-5, "e_off_ref": 5e-6,
                      "i_ref": 15.0, "v_ref": 400.0 });
    let args = json!({ "v_in": 400.0, "v_out": 380.0, "n": 1.0, "l_r1": 3e-5, "c_r1": 3.75e-8,
                       "l_r2": 3e-5, "c_r2": 3.75e-8, "l_m": 1.5e-4, "f_sw": 162e3,
                       "method": "fha", "primary_device": fet, "secondary_device": fet });
    let expected = jouleon_ai::tools::call("cllc_losses", &args).unwrap();
    let r = c
        .request(
            3,
            "tools/call",
            json!({ "name": "cllc_losses", "arguments": args }),
        )
        .await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert_eq!(r["result"]["structuredContent"], expected, "{r}");
    let p = expected["p_out_w"].as_f64().unwrap();
    assert!((p - 2986.3785076217).abs() < 1e-2, "{p}");
}

/// v2.13.0: `optimize_design` lists the surrogate inputs, and a call with `surrogate: true`
/// returns the shared tool's result (kernel proposal plus the surrogate section with the
/// checked points and their estimates); an invalid surrogate input is a tool error.
#[tokio::test]
async fn tools_call_optimize_design_with_the_surrogate_matches_the_direct_call() {
    let (mut c, _server, _) = initialized().await;
    let r = c.request(2, "tools/list", json!({})).await;
    let tool = r["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("{r}"))
        .iter()
        .find(|t| t["name"] == "optimize_design")
        .unwrap_or_else(|| panic!("optimize_design missing: {r}"))
        .clone();
    let props = &tool["inputSchema"]["properties"];
    assert_eq!(props["surrogate"]["type"], "boolean", "{tool}");
    assert_eq!(
        props["surrogate_model"]["enum"],
        json!(["rbf", "mlp"]),
        "{tool}"
    );
    assert_eq!(props["max_rounds"]["type"], "integer", "{tool}");
    let args = json!({ "project": example("buck-optimizer.jouleon"), "surrogate": true,
                       "surrogate_model": "rbf", "max_rounds": 3 });
    let expected = jouleon_ai::tools::call("optimize_design", &args).unwrap();
    let r = c
        .request(
            3,
            "tools/call",
            json!({ "name": "optimize_design", "arguments": args }),
        )
        .await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert_eq!(r["result"]["structuredContent"], expected, "{r}");
    let s = &expected["surrogate"];
    assert_eq!(s["model"], "rbf");
    assert_eq!(s["max_rounds"], 3);
    assert!(!s["checked"].as_array().unwrap().is_empty(), "{s}");
    let r = c
        .request(
            4,
            "tools/call",
            json!({ "name": "optimize_design",
                    "arguments": { "project": example("buck-optimizer.jouleon"),
                                   "surrogate": true, "surrogate_model": "kriging" } }),
        )
        .await;
    assert_eq!(r["result"]["isError"], true, "{r}");
}

/// Starts a simulation that takes [`LONG_ENOUGH`] at least, ends it with `end` and returns how long
/// the server's runtime still needed to end. Dropping a runtime waits for the calculations on its
/// blocking pool, so this is the time until the calculation has stopped.
fn time_to_stop(end: &'static str) -> Duration {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = runtime.block_on(async {
        let (mut c, _server, _) = initialized().await;
        // 19 million steps, just below the limit of the solver.
        let args = json!({
            "circuit": { "elements": [
                { "kind": "voltage_source", "name": "V1", "nodes": ["in", "0"], "v": 10.0 },
                { "kind": "resistor", "name": "R1", "nodes": ["in", "out"], "r": 1000.0 },
                { "kind": "capacitor", "name": "C1", "nodes": ["out", "0"], "c": 1e-6 }
            ]},
            "t_stop": 19.0, "dt_max": 1e-6, "max_points": 100,
            "probes": [{ "name": "v_c", "kind": "voltage", "nodes": ["out", "0"] }]
        });
        c.send(json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": { "name": "transient_simulate", "arguments": args } }))
            .await;
        if end == "nothing" {
            tokio::time::sleep(LONG_ENOUGH).await;
        } else {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        // The server still answers while it calculates, and has not refused the simulation.
        let r = c.request(6, "ping", json!({})).await;
        assert!(r["result"].is_object(), "{r}");
        assert!(!c.pending.contains_key(&5), "{:?}", c.pending[&5]);
        if end == "cancel" {
            c.send(
                json!({ "jsonrpc": "2.0", "method": "notifications/cancelled",
                "params": { "requestId": 5 } }),
            )
            .await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let r = c.request(7, "ping", json!({})).await;
            assert!(r["result"].is_object(), "{r}");
            // No answer to a cancelled request.
            assert!(!c.pending.contains_key(&5), "{:?}", c.pending[&5]);
        }
        c
    });
    let t = Instant::now();
    drop(runtime);
    drop(client);
    t.elapsed()
}

/// The simulation of [`time_to_stop`] still runs after this time if nothing ends it.
const LONG_ENOUGH: Duration = Duration::from_secs(3);

#[test]
fn a_cancelled_request_stops_its_calculation() {
    let t = time_to_stop("cancel");
    assert!(t < LONG_ENOUGH / 2, "{t:?}");
}

#[test]
fn a_calculation_stops_with_its_connection() {
    let t = time_to_stop("drop");
    assert!(t < LONG_ENOUGH / 2, "{t:?}");
}

/// Shows that the two tests above measure something.
#[test]
fn a_calculation_runs_on_when_nothing_ends_it() {
    time_to_stop("nothing");
}
