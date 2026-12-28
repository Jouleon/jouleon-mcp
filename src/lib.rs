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
//! logic and no physics here. A calculation ends when the client cancels its request or closes
//! the connection.
//!
//! Resources ([`resources`]): `jouleon://component/{id}` (the `get_component` result) and, when
//! the server has a project directory, `jouleon://project/{name}` (a `.jouleon` file, read-only)
//! and `jouleon://project/{name}/result` (its `evaluate_project` result); when the desktop app
//! hosts the server ([`JouleonServer::with_current_project`], [`http::spawn_http`]),
//! `jouleon://project/current` is the project open in the app. Prompts
//! ([`prompts`]): `loss_balance`, `size_heatsink`, `compare_parts`, `new_circuit`.
//!
//! The async runtime (tokio, current-thread) lives only in this crate; `jouleon-core` stays
//! synchronous and free of threads.
//!
//! Connecting a client is described in the README of this crate.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub mod http;
pub mod prompts;
pub mod resources;
pub use http::{
    generate_token, serve_http, serve_http_auth, serve_http_on, serve_http_on_auth,
    serve_http_on_with, serve_http_with, spawn_http, spawn_http_auth, validate_token, HttpServer,
};
pub use resources::{CurrentProject, ProjectDir, ProjectSources};

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, GetPromptRequestParams,
    GetPromptResponse, Implementation, ListPromptsResult, ListResourceTemplatesResult,
    ListResourcesResult, ListToolsResult, PaginatedRequestParams, ReadResourceRequestParams,
    ReadResourceResponse, ReadResourceResult, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};

/// Instructions sent to the client in the `initialize` response.
pub const INSTRUCTIONS: &str = "Jouleon calculates power losses and junction temperatures in \
power electronics and simulates circuits. Converter from a template: list_components shows the \
parts, then a loss tool such as buck_losses. New circuit of any topology: simulate it with \
transient_simulate, then schematic_create turns the same circuit into a schematic (*.jsch.json) \
for the Jouleon app and schematic_simulate runs it. The server saves nothing. \
Resources: jouleon://component/{id} and, with a project directory, jouleon://project/{name} \
and jouleon://project/{name}/result; when the Jouleon app hosts the server, \
jouleon://project/current is the project open in the app. Take every number from a tool or resource; never \
calculate values yourself. All numbers are SI units (V, A, W, Hz, K/W); temperatures in °C.";

/// The Jouleon MCP server handler. Every request goes to [`jouleon_ai::tools`]; the only state
/// is the optional, read-only project directory and the optional handle to the app's open
/// project for `jouleon://project/...` resources.
#[derive(Debug, Clone, Default)]
pub struct JouleonServer {
    project_dir: Option<Arc<ProjectDir>>,
    current: Option<CurrentProject>,
}

impl JouleonServer {
    /// A server without project directory: tools, component resources and prompts only.
    pub fn new() -> Self {
        Self::default()
    }

    /// A server that serves the `*.jouleon` files directly inside `dir` as read-only
    /// resources. Fails if `dir` does not exist or is not a directory.
    pub fn with_project_dir(dir: &Path) -> std::io::Result<Self> {
        Ok(Self {
            project_dir: Some(Arc::new(ProjectDir::open(dir)?)),
            current: None,
        })
    }

    /// Serves the project held by `current` as `jouleon://project/current` (and its result),
    /// read-only. The app updates `current` while the server runs.
    pub fn with_current_project(mut self, current: CurrentProject) -> Self {
        self.current = Some(current);
        self
    }

    /// The project directory, if any.
    pub fn project_dir(&self) -> Option<&ProjectDir> {
        self.project_dir.as_deref()
    }

    /// The handle to the app's open project, if any.
    pub fn current_project(&self) -> Option<&CurrentProject> {
        self.current.as_ref()
    }

    /// The sources of project resources (directory and app project).
    pub fn project_sources(&self) -> ProjectSources<'_> {
        ProjectSources {
            dir: self.project_dir(),
            current: self.current_project(),
        }
    }

    /// Runs this server on the given async streams until the client closes the connection
    /// (newline-delimited JSON-RPC). Must run inside a tokio runtime.
    pub async fn run<R, W>(self, reader: R, writer: W) -> std::io::Result<()>
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let running = self
            .serve((reader, writer))
            .await
            .map_err(std::io::Error::other)?;
        running.waiting().await.map_err(std::io::Error::other)?;
        Ok(())
    }

    /// Runs this server on stdin/stdout until the client closes stdin, on a single-threaded
    /// tokio runtime. Entry point of `jouleon mcp`. Calculations that still run then are not
    /// waited for.
    pub fn run_stdio(self) -> std::io::Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let result = runtime.block_on(async {
            let (stdin, stdout) = rmcp::transport::stdio();
            self.run(stdin, stdout).await
        });
        // Dropping the runtime would wait for a calculation that does not look at its flag.
        runtime.shutdown_background();
        result
    }
}

/// Sets the cancel flag of a calculation when the request that started it ends in any way:
/// answered, cancelled by the client or dropped with the connection.
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Runs `f`, which calls tools, for one request. It can compute for minutes (field tools,
/// sweeps), so it runs on tokio's blocking pool, and the server's single runtime thread keeps
/// serving other requests and sessions meanwhile. When the client cancels the request or the
/// connection ends, the calculation stops too ([`jouleon_ai::tools::cancellable`]). A panic in
/// `f` becomes an internal error; `what` names the work in it.
async fn calculate<T: Send + 'static>(
    what: &str,
    context: &RequestContext<RoleServer>,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ErrorData> {
    let cancel = CancelOnDrop(Arc::new(AtomicBool::new(false)));
    let flag = cancel.0.clone();
    let task = tokio::task::spawn_blocking(move || jouleon_ai::tools::cancellable(&flag, f));
    match context.ct.run_until_cancelled(task).await {
        Some(r) => r.map_err(|e| ErrorData::internal_error(format!("{what} failed: {e}"), None)),
        // The client gets no answer to a request that it cancelled.
        None => Err(ErrorData::internal_error(
            format!("{what} was cancelled"),
            None,
        )),
    }
}

/// Converts one shared tool spec into the MCP tool description.
///
/// Fails if the spec's input schema is not a JSON object (MCP requires an object schema).
/// The schema is [`jouleon_ai::tools::ToolSpec::client_input_schema`] (no top-level
/// combinators, which some MCP clients' model APIs reject).
fn to_mcp_tool(spec: jouleon_ai::tools::ToolSpec) -> Result<Tool, ErrorData> {
    match spec.client_input_schema() {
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
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_prompts()
                .enable_resources()
                .enable_tools()
                .build(),
        )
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
        context: RequestContext<RoleServer>,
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
        let tool = name.to_string();
        let outcome = calculate(&format!("tool {name}"), &context, move || {
            jouleon_ai::tools::call(&tool, &args)
        })
        .await?;
        // Tool errors are results with isError, so the model can read and correct them.
        let result = match outcome {
            // MCP requires `structuredContent` to be a JSON object; other results (e.g. the
            // array from `list_components`) go out as JSON text only.
            Ok(v) if v.is_object() => CallToolResult::structured(v),
            Ok(v) => CallToolResult::success(vec![ContentBlock::text(v.to_string())]),
            Err(e) => CallToolResult::error(vec![ContentBlock::text(e)]),
        };
        Ok(result.into())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(ListResourcesResult::with_all_items(resources::list(
            self.project_sources(),
        )))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        Ok(ListResourceTemplatesResult::with_all_items(
            resources::templates(self.project_sources()),
        ))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        // The result of a project is calculated when it is read.
        let server = self.clone();
        let uri = request.uri;
        let what = format!("resource {uri}");
        let contents = calculate(&what, &context, move || {
            resources::read(&uri, server.project_sources())
        })
        .await??;
        Ok(ReadResourceResult::new(vec![contents]).into())
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        Ok(ListPromptsResult::with_all_items(prompts::list()))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        let args = request.arguments.unwrap_or_default();
        Ok(prompts::get_prompt(&request.name, &args, self.project_sources())?.into())
    }
}

/// Runs a server without project directory on the given async streams until the client
/// closes the connection. See [`JouleonServer::run`].
///
/// `reader` receives client messages, `writer` gets server messages (newline-delimited
/// JSON-RPC, as in the MCP stdio transport). Must run inside a tokio runtime.
pub async fn serve<R, W>(reader: R, writer: W) -> std::io::Result<()>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    JouleonServer::new().run(reader, writer).await
}

/// Runs a server without project directory on stdin/stdout until the client closes stdin.
/// See [`JouleonServer::run_stdio`].
pub fn serve_stdio() -> std::io::Result<()> {
    JouleonServer::new().run_stdio()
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
                spec.client_input_schema()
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
        assert!(JouleonServer::new().get_tool("buck_losses").is_some());
        assert!(JouleonServer::new().get_tool("nope").is_none());
    }
}
