//! # jouleon-mcp
//!
//! MCP server for Jouleon (Model Context Protocol), built on the official Rust SDK
//! [`rmcp`]. Transports: stdio (newline-delimited JSON-RPC 2.0), started by `jouleon mcp`, and
//! Streamable HTTP on `http://127.0.0.1:8765/mcp` by default, started by `jouleon mcp --http`
//! (see [`http`]). Both use the same [`JouleonServer`] handler.
//!
//! The server only maps MCP requests to [`jouleon_ai::tools`]: `tools/list` is derived from
//! [`jouleon_ai::tools::specs`] and `tools/call` forwards to [`jouleon_ai::tools::call`], so
//! every tool has exactly one definition, shared with the built-in assistant. There is no tool
//! logic and no physics here.
//!
//! The async runtime (tokio, current-thread) lives only in this crate; `jouleon-core` stays
//! synchronous and free of threads.
//!
//! Connecting a client is described in `crates/jouleon-mcp/README.md`.

use std::sync::Arc;

pub mod http;
pub use http::{serve_http, serve_http_on};

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};

/// Instructions sent to the client in the `initialize` response.
pub const INSTRUCTIONS: &str = "Jouleon calculates power losses and junction temperatures in \
power electronics. Use list_components to see available parts, then a calculation tool. \
All numbers are SI units (V, A, W, Hz, K/W); temperatures in °C.";

/// The Jouleon MCP server handler. Stateless; every request goes to [`jouleon_ai::tools`].
#[derive(Debug, Clone, Copy, Default)]
pub struct JouleonServer;

/// Converts one shared tool spec into the MCP tool description.
///
/// Fails if the spec's input schema is not a JSON object (MCP requires an object schema).
fn to_mcp_tool(spec: jouleon_ai::tools::ToolSpec) -> Result<Tool, ErrorData> {
    match spec.input_schema {
        Value::Object(schema) => Ok(Tool::new(spec.name, spec.description, Arc::new(schema))),
        _ => Err(ErrorData::internal_error(
            format!("input schema of tool {} is not a JSON object", spec.name),
            None,
        )),
    }
}

/// All tools as MCP tool descriptions, in the order of [`jouleon_ai::tools::specs`].
pub fn tools() -> Result<Vec<Tool>, ErrorData> {
    jouleon_ai::tools::specs()
        .into_iter()
        .map(to_mcp_tool)
        .collect()
}

impl ServerHandler for JouleonServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("jouleon", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools()?))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        jouleon_ai::tools::specs()
            .into_iter()
            .find(|t| t.name == name)
            .and_then(|t| to_mcp_tool(t).ok())
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.as_ref();
        if !jouleon_ai::tools::specs().iter().any(|t| t.name == name) {
            // Unknown tool is a protocol error (JSON-RPC -32602), as the MCP spec says.
            return Err(ErrorData::invalid_params(
                format!("unknown tool: {name}"),
                None,
            ));
        }
        let args = Value::Object(request.arguments.unwrap_or_default());
        // Tool errors are results with isError, so the model can read and correct them.
        let result = match jouleon_ai::tools::call(name, &args) {
            // MCP requires `structuredContent` to be a JSON object; other results (e.g. the
            // array from `list_components`) go out as JSON text only.
            Ok(v) if v.is_object() => CallToolResult::structured(v),
            Ok(v) => CallToolResult::success(vec![ContentBlock::text(v.to_string())]),
            Err(e) => CallToolResult::error(vec![ContentBlock::text(e)]),
        };
        Ok(result.into())
    }
}

/// Runs the server on the given async streams until the client closes the connection.
///
/// `reader` receives client messages, `writer` gets server messages (newline-delimited
/// JSON-RPC, as in the MCP stdio transport). Must run inside a tokio runtime.
pub async fn serve<R, W>(reader: R, writer: W) -> std::io::Result<()>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let running = JouleonServer
        .serve((reader, writer))
        .await
        .map_err(std::io::Error::other)?;
    running.waiting().await.map_err(std::io::Error::other)?;
    Ok(())
}

/// Runs the server on stdin/stdout until the client closes stdin. Entry point of `jouleon mcp`.
///
/// Builds a single-threaded tokio runtime for the duration of the call.
pub fn serve_stdio() -> std::io::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let (stdin, stdout) = rmcp::transport::stdio();
            serve(stdin, stdout).await
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tool_list_matches_shared_specs() {
        let specs = jouleon_ai::tools::specs();
        let tools = tools().unwrap();
        assert_eq!(tools.len(), specs.len());
        for (tool, spec) in tools.iter().zip(&specs) {
            assert_eq!(tool.name, spec.name);
            assert_eq!(tool.description.as_deref(), Some(spec.description));
            assert_eq!(
                Value::Object((*tool.input_schema).clone()),
                spec.input_schema
            );
        }
    }

    #[test]
    fn non_object_schema_is_rejected() {
        let spec = jouleon_ai::tools::ToolSpec {
            name: "bad",
            description: "bad",
            input_schema: json!(true),
        };
        assert!(to_mcp_tool(spec).is_err());
    }

    #[test]
    fn get_tool_finds_known_tools_only() {
        assert!(JouleonServer.get_tool("buck_losses").is_some());
        assert!(JouleonServer.get_tool("nope").is_none());
    }
}
