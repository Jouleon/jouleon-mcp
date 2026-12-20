# jouleon-mcp – agent notes

Owner role: `interfaces` · Full instructions: [docs/agents/implementation/interfaces.md](https://github.com/jouleon/jouleon/blob/main/docs/agents/implementation/interfaces.md)

- Maps MCP requests to `jouleon-ai::tools`. No tool logic here.
- Built on `rmcp`: stdio (P3-MCP-01) and Streamable HTTP on 127.0.0.1 by default (P3-MCP-02, `src/http.rs`). Resources (`src/resources.rs`) and prompts (`src/prompts.rs`), P3-MCP-03; project files only read, never written.
- Client setup and behaviour: [README.md](README.md).

Repository-wide rules: [AGENTS.md](https://github.com/jouleon/jouleon/blob/main/AGENTS.md).
