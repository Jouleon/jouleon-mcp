# jouleon-mcp

MCP server (Model Context Protocol) for Jouleon: AI clients such as Claude create and simulate
circuits, calculate losses and temperatures and read projects, with Jouleon's own solvers on your
computer.

**You want to use Jouleon in Claude?** Follow the
[step-by-step guide](https://github.com/jouleon/jouleon/wiki/MCP-Server). This repository is the server as
a Rust library; ready to use you get it as

| What | For | Where |
| --- | --- | --- |
| `jouleon-mcp-<version>.mcpb` | Claude Desktop on Windows, one file without a terminal | [releases](https://github.com/jouleon/jouleon/releases) of jouleon/jouleon, from v3.12.0 on |
| `jouleon-cli-<version>-…` | Claude Code and other clients, program `jouleon` for Windows and Linux | the same releases |
| Settings → "Enable MCP server" | clients that work with the project open in the app | the [Jouleon app](https://github.com/jouleon/jouleon-app) |

The server is built on the official Rust SDK
[`rmcp`](https://github.com/modelcontextprotocol/rust-sdk). Transports: stdio and Streamable
HTTP. It is started by the `jouleon` binary from `jouleon-cli`:

```bash
jouleon mcp          # stdio: reads JSON-RPC from stdin, writes to stdout, ends when stdin closes
jouleon mcp --http   # Streamable HTTP on http://127.0.0.1:8765/mcp, runs until stopped (Ctrl+C)
jouleon mcp --http --port 9000 --bind 127.0.0.1
jouleon mcp --project-dir ~/jouleon-projects          # also: project files as resources
jouleon mcp --http --project-dir ~/jouleon-projects
```

Both transports use the same handler, the same tools, resources and prompts.

A calculation ends when the client cancels its request (`notifications/cancelled`) or closes the
connection. After the end of stdin the server still sends answers that are ready, for at most 5 s.

The tools are the ones from `jouleon_ai::tools::specs()` (e.g. `list_components`,
`buck_losses`, `get_component`, `evaluate_project`); the server adds no tool logic of its own. All numbers are SI units
(V, A, W, Hz, K/W), temperatures in °C, as stated in each tool description.

Since 2.0 the list also holds `load_profile_simulate` (mode 4, drive cycles), `magnetics_design`
(inductor designer: evaluate or propose turns and air gap), `optimize_design` (optimizer and
grid sweep; the result is a proposal, no project file is changed), `schematic_to_netlist` and
`schematic_simulate` (schematic editor files). The project tools take the project JSON as
argument `project`; MCP has no open project.

Since 2.13.0 `optimize_design` takes the optional inputs `surrogate` (boolean, default
`false`), `surrogate_model` (`"rbf"`, default, or `"mlp"`) and `max_rounds` (1 to 20, default
5): a surrogate model proposes where the kernel (a project run) evaluates, for 1 to 6
parameters. Every number of the result is a kernel run except the `estimate` objects of the
checked points (`surrogate.checked`), which are the surrogate's predictions before the run.
Inputs and result: [docs/surrogate.md](https://github.com/jouleon/jouleon/blob/main/docs/surrogate.md#interfaces).

Since 3.1.9 `controller_design` gives the gains and stability margins of a digital PI or PID
voltage controller for a buck or boost converter, and `schematic_simulate` with a `controller`
returns overshoot, undershoot and settling time after each load step (`controller.steps`).

Since 3.1.10 `import_plecs_model` gives E_on, E_off, R_DS(on) and R_th,jc from a PLECS thermal
model of a MOSFET, as `file` or as `xml`. With `file` the server reads that local file with your
user rights; it is not limited to a folder. Nothing is saved.

Since 3.1.11 `double_pulse_test` gives E_on, E_off, E_rec, slopes and peaks of a MOSFET in a half
bridge with a real device model, and `switching_edge` calculates one edge of a schematic again
with real MOSFETs. Both take datasheet values or a built-in example device.

Since 3.4.0 `conducted_emission` calculates the disturbance voltage of a drawn converter at an
artificial network (LISN) and its distance to EMC limits. It is no proof that a limit is met.

Since 3.5.0 `emc_filter_design` designs an EMC filter for these limits, draws it into the schematic
and calculates again, `emc_filter_response` gives insertion loss, output impedance and stability
margin of a drawn filter, and `emc_trade_off` compares disturbance and losses over gate resistance
and switching frequency. The designed filter is a starting point: its parasitics are assumed values,
and the allowed leakage current comes from the safety standard of the equipment.

Since 3.6.0 `signal_analysis` gives harmonics, THD, active, apparent and reactive power and power factor
of signals of a circuit, and compares the mains current with the limits of IEC 61000-3-2 and
IEC 61000-3-12. `field2d_stray_field` gives the flux density around conductors and coils over the
distance and the voltage induced in another circuit. `conducted_emission` also calculates sine PWM
inverters and circuits at the mains, with quasi-peak and average readings of a receiver model.

Since 3.7.0 `radiated_emission` estimates the field strength at 1 m, 3 m or 10 m from the common-mode
current of a cable or the current of a small loop, and gives the current that is allowed up to a limit
(30 MHz to 300 MHz). It needs no schematic and is an estimate, not a measurement. Since 3.8.0 the current can also come from the
circuit of a project with an artificial network and real switching edges.

Since 3.9.0 `circuit_losses` gives the losses and junction temperatures of the own circuit of a project, in the
steady state or over time, with the heat sink of the project or a thermal network drawn in the schematic.
`nonlinear_characteristic` prepares an inductor that saturates (from a core, data sheet values or a curve) or a
capacitor whose capacitance depends on the voltage; `transient_simulate` and `schematic_create` take the result.

Since 3.10.0 `circuit_frequency_response` gives Bode data of the own circuit of a project with its real switching:
response of signals to a source, duty cycle, phase shift or switching frequency, input and output impedance, and
the loop gain of the controller with crossover and margins. `transient_simulate`, `schematic_simulate` and `circuit_losses`
take thyristors with a firing angle and give the hold-off time of each; a controller can also set the switching
frequency, a phase shift or firing angle and the switch states, and comparators call it between the samples.

Since 3.2.0 `propose_schematic` turns what the client sees in a picture of a drawn circuit
(parts with boxes, writing, connections) into a schematic. It is unconfirmed: the result lists the
open questions and the converters the circuit matches, and nothing is saved.

Since 3.3.0 `schematic_create` turns a new circuit (the `circuit` object of `transient_simulate`, or
SPICE text) into a placed schematic with voltage probes, and the prompt `new_circuit` leads from a
description to the simulated schematic file. The server saves nothing; the client writes the file.

Building needs rustc 1.95 or newer (`rust-version` in `Cargo.toml`).

## Connect Claude Code

The [guide](https://github.com/jouleon/jouleon/wiki/MCP-Server) shows the way with the ready-made program.
From source: the server binary is the `jouleon` CLI of the umbrella repo
[jouleon/jouleon](https://github.com/jouleon/jouleon). In a checkout of it, build or install the
binary once, then register it:

```bash
# Option A: install `jouleon` into ~/.cargo/bin
cargo install --path crates/jouleon-cli
claude mcp add jouleon -- jouleon mcp

# Option B: use a release build from the checkout (absolute path)
cargo build --release -p jouleon-cli
claude mcp add jouleon -- "$PWD/target/release/jouleon" mcp

# Option C: during development, build on start (slow first start; compiler output goes to stderr)
claude mcp add jouleon -- cargo run -q --release \
    --manifest-path "$PWD/Cargo.toml" -p jouleon-cli -- mcp
```

Add `--scope project` to write the entry into `.mcp.json` of the current project instead of
your local configuration; Claude Code then asks once to approve the project server. Check the
connection with `claude mcp list` (expected: `jouleon: … - √ Connected`) or `/mcp` inside
Claude Code.

### With a project directory

`--project-dir <dir>` makes the `*.jouleon` files directly inside `<dir>` available as
read-only resources (see below). Pass an absolute path; the directory must exist, otherwise
`jouleon mcp` exits with code 2.

```bash
claude mcp add jouleon -- jouleon mcp --project-dir "$HOME/jouleon-projects"
```

or in `.mcp.json` / `claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "jouleon": {
      "command": "jouleon",
      "args": ["mcp", "--project-dir", "/home/me/jouleon-projects"]
    }
  }
}
```

### Over HTTP

Start the server once (it keeps running and can serve several clients), then register the URL:

```bash
export JOULEON_MCP_TOKEN=$(openssl rand -hex 32)   # or let the server print a new one
jouleon mcp --http
claude mcp add --transport http jouleon http://127.0.0.1:8765/mcp \
  --header "Authorization: Bearer $JOULEON_MCP_TOKEN"
```

## HTTP transport and security

- Endpoint: `POST`/`GET`/`DELETE` on `/mcp` (MCP Streamable HTTP, sessions via
  `Mcp-Session-Id`); every other path answers `404`. The startup line on stderr names the URL;
  `--port 0` picks a free port.
- Bearer token (since v2.7.0): every request must carry `Authorization: Bearer <token>`,
  otherwise `401 Unauthorized`. The token comes from the environment variable
  `JOULEON_MCP_TOKEN`, from `--token`, or is generated at start (32 random bytes, 64 hex
  characters) and printed to stderr. Prefer the environment variable: other users of the machine
  can see the arguments of a running program, and so a token given with `--token`. Loopback
  binding alone does not stop other local processes or users on the same machine; the token does.
  `--no-token` switches it off and is only accepted with a loopback `--bind`.
- Binds `127.0.0.1` by default. `--bind` with a non-loopback address (e.g. `0.0.0.0`) exposes
  the server to the network behind the token, over plain HTTP (the token is not encrypted on
  the wire), and prints a warning to stderr.
- DNS rebinding protection (required by the MCP transport specification for local servers):
  the `Host` header must be `localhost`, `127.0.0.1`, `::1` or the bind address, and an
  `Origin` header, if present, must be a loopback origin (`http(s)://localhost`, `127.0.0.1`,
  `[::1]`, any port) or the bind address. Other values get `403 Forbidden`. Clients that send
  no `Origin` (Claude Code, scripts) are not affected. With an unspecified bind (`0.0.0.0`,
  `::`) the `Host` check is off, because the server cannot know its external names; the
  `Origin` check stays on.
- Limits: 128 open connections (further ones wait until one closes) and 100 open sessions (then
  `503 Service Unavailable`; a session without traffic ends after 5 minutes). The header of a
  request must arrive within 30 s, and a connection without a request is closed after 30 s;
  clients open a new one. If the system refuses a new connection, the server goes on.

### From the desktop app

The Jouleon app can host the same HTTP server: *Settings → Enable MCP server* (off by
default; port field, default 8765, 0 picks a free port). The app shows the URL, its bearer
token and the command to paste into Claude Code:

```bash
claude mcp add --transport http jouleon http://127.0.0.1:8765/mcp --header "Authorization: Bearer <token>"
```

The app binds `127.0.0.1` only and requires the token (created at the first start, kept across
app starts in `mcp_server.json`, replaced with *New token*). The project open in the editor is the read-only resource
`jouleon://project/current`; every edit in the app is visible to the next `resources/read`.
Agents cannot change the project. In code: `JouleonServer::with_current_project` with a
`CurrentProject` handle, and `spawn_http_auth` runs the server on its own thread until
`HttpServer::stop` (used by `jouleon-ffi`: `mcp_start`, `mcp_stop`, `mcp_set_current_project`).

Ready-made Claude Code workspace with `.mcp.json` (stdio and HTTP), example projects and three
walkthroughs: [examples/claude-code](https://github.com/jouleon/jouleon/blob/main/examples/claude-code/README.md).

## Connect Claude Desktop or other clients

Any MCP client that starts stdio servers works. Example `claude_desktop_config.json` /
`.mcp.json` entry:

```json
{
  "mcpServers": {
    "jouleon": { "command": "/path/to/target/release/jouleon", "args": ["mcp"] }
  }
}
```

## Resources and prompts

Resources (all `application/json`, read-only):

| URI | Content |
| --- | --- |
| `jouleon://component/{id}` | Result of the tool `get_component` for library id `id` (record plus `units` map) |
| `jouleon://project/{name}` | The file `<project dir>/{name}.jouleon`, unchanged |
| `jouleon://project/{name}/result` | Result of the tool `evaluate_project` on that file (losses in W, `t_j_c` in °C) |
| `jouleon://project/current` | Only when the desktop app hosts the server: the project open in the editor (`.jouleon` JSON, unsaved edits included) |
| `jouleon://project/current/result` | Result of `evaluate_project` on that project |

- `resources/list` lists every library component and, with `--project-dir`, every project
  file and its result. Without `--project-dir` only component resources exist.
- `resources/templates/list` gives the three URI templates (project templates only with
  `--project-dir`).
- `resources/read` calls `jouleon_ai::tools::call` for components and results, so the content
  is exactly the tool result. Errors: unknown component, missing project or no project
  directory → `-32002` (resource not found; `-32602` for protocol 2026-07-28 and newer); a
  project that fails to evaluate → `-32602` with the tool's message.
- Safety: `{name}` must be one file name (percent-encoded in the URI, optional `.jouleon`
  suffix). Names with `/`, `\`, `:`, NUL, a leading `.` (hidden files, `..`) or more than one
  path component are rejected with `-32602`, also when percent-encoded. The resolved path is
  canonicalised and must lie directly in the project directory, so a symlink pointing outside
  is rejected and not listed. Files are never written; files over 16 MiB are refused.

Prompts (`prompts/list`, `prompts/get`; all arguments required, English text). Each prompt
tells the model to take every number from a Jouleon tool or resource and never to calculate,
estimate or interpolate values itself.

| Prompt | Arguments | Task |
| --- | --- | --- |
| `loss_balance` | `project` | validate and evaluate the project, table of per-device losses (W) and `t_j_c` (°C), totals as returned |
| `size_heatsink` | `project`, `t_j_max_c` (°C) | largest heat-sink thermal resistance (K/W) with every `t_j_c` ≤ `t_j_max_c`, by bisection over `evaluate_project` calls |
| `new_circuit` | `description` | design a circuit from the description, simulate it with `transient_simulate`, turn it into a schematic with `schematic_create` and check it with `schematic_simulate` |
| `compare_parts` | `topology` (`buck`, `half_bridge`, `b6`), `parts` (comma-separated ids, ≥ 2) | same operating point through `buck_losses` / `half_bridge_losses` / `b6_losses`, one call per part |

With `--project-dir` the `project` argument must name an existing project; the file is
attached to the prompt as an embedded resource. Without it the prompt asks the model to get
the file content from the user. Unknown part ids, topologies or prompt names and invalid
arguments are `-32602`.

## Behaviour

- `initialize`: server name `jouleon`, `tools`, `resources` and `prompts` capabilities, short
  usage instructions. The
  protocol version is negotiated by `rmcp` (2024-11-05 up to 2025-11-25 with handshake).
- `tools/list`: one entry per `jouleon_ai::tools::specs()` item, same name, description and
  input schema.
- `tools/call`: forwards to `jouleon_ai::tools::call`. A tool that fails (for example a missing
  argument) returns a result with `isError: true` and the error text, so the model can correct
  its call. An unknown tool name is a JSON-RPC error `-32602`. Results that are JSON objects are
  sent as `structuredContent` and as JSON text; other results (the array from
  `list_components`) as JSON text only, because MCP allows only objects as structured content.

## Tests

- `tests/protocol.rs`: raw JSON-RPC lines over an in-memory pipe (initialize, tools/list,
  tools/call success and error cases, unknown method, shutdown on close).
- `tests/resources_prompts.rs`: resources/list, resources/templates/list, resources/read
  (components, a project fixture copied from `jouleon-io/tests/data` into a temp dir, its
  result), path traversal and escaping symlinks rejected, prompts/list and prompts/get.
- `tests/http.rs`: the HTTP server on an ephemeral port with a minimal hyper client
  (initialize, tools/list, tools/call, foreign `Origin`/`Host` rejected with 403, 404 on other
  paths); `spawn_http` with a `CurrentProject`: `jouleon://project/current` and its result
  follow the handle, the port closes on stop.
- `crates/jouleon-ffi/tests/mcp_host.rs` (umbrella repo jouleon/jouleon): the app's bridge functions (`mcp_start`,
  `mcp_set_current_project`, `mcp_stop`) with a std-socket HTTP client.
- `crates/jouleon-cli/tests/mcp_stdio.rs` (umbrella repo): runs `jouleon mcp` as a child process over stdio.
- `crates/jouleon-cli/tests/mcp_http.rs` (umbrella repo): runs `jouleon mcp --http --port 0` as a child process
  (handshake and tool list over HTTP, warning on a non-loopback bind, project resource with
  `--project-dir`).
- `crates/jouleon-cli/tests/mcp_project_dir.rs` (umbrella repo): `jouleon mcp --project-dir` over stdio
  (project resource list and result, traversal rejected, exit code 2 for a missing directory).

## Use

Jouleon's building blocks are obtained as Git dependencies on the tags of their public
repositories (crates.io follows later):

```toml
[dependencies]
jouleon-mcp = { git = "https://github.com/jouleon/jouleon-mcp", tag = "v3.0.0", version = "3.0.0" }
```

Versions follow SemVer; [CHANGELOG.md](CHANGELOG.md) lists the changes, and release-plz sets the
tags. Which crate versions make up a Jouleon release is recorded in the umbrella repo
[jouleon/jouleon](https://github.com/jouleon/jouleon) (`docs/releases/`).

## Development

`scripts/check.sh` runs the same checks as CI. Rules for contributors and coding agents:
[AGENTS.md](AGENTS.md) and the repository-wide
[AGENTS.md](https://github.com/jouleon/jouleon/blob/main/AGENTS.md) of the umbrella repo. To work
across several Jouleon repos at once, use `scripts/workspace.sh` there.

## Licence

AGPL-3.0-or-later, with a commercial licence available; see
[LICENSING.md](LICENSING.md).
