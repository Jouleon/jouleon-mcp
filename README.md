# jouleon-mcp

MCP server (Model Context Protocol) for Jouleon, built on the official Rust SDK
[`rmcp`](https://github.com/modelcontextprotocol/rust-sdk). Transport: stdio. The server is
started by the `jouleon` binary from `jouleon-cli`:

```bash
jouleon mcp          # reads JSON-RPC from stdin, writes to stdout, ends when stdin closes
```

The tools are the ones from `jouleon_ai::tools::specs()` (today: `list_components`,
`buck_losses`); the server adds no tool logic of its own. All numbers are SI units
(V, A, W, Hz, K/W), temperatures in °C, as stated in each tool description.

Building needs rustc 1.88 or newer (requirement of `rmcp` 3.x).

## Connect Claude Code

Build or install the binary once, then register it:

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

## Behaviour

- `initialize`: server name `jouleon`, `tools` capability, short usage instructions. The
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
- `crates/jouleon-cli/tests/mcp_stdio.rs`: runs `jouleon mcp` as a child process over stdio.
