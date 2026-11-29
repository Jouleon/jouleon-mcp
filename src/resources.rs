//! MCP resources: library components and project files, read-only.
//!
//! URIs (all JSON, `application/json`):
//!
//! - `jouleon://component/{id}`: the result of the tool `get_component` for library id `id`.
//! - `jouleon://project/{name}`: the content of `<project dir>/{name}.jouleon`, unchanged.
//! - `jouleon://project/{name}/result`: the result of the tool `evaluate_project` on that file.
//!
//! - `jouleon://project/current` and `jouleon://project/current/result`: the project open in
//!   the desktop app ([`CurrentProject`]), when the app hosts the server.
//!
//! Project resources exist only when the server has a project directory (`jouleon mcp
//! --project-dir <dir>`) or a [`CurrentProject`] handle. With a handle, the name `current`
//! always means the app's project; a file `current.jouleon` in the directory is not served. Names are single file names without extension; separators, `..`,
//! hidden names, absolute paths and symlinks that resolve outside the directory are rejected.
//! Every number comes from [`jouleon_ai::tools::call`]; this module only reads files and maps
//! URIs to tool calls.

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use rmcp::model::{Resource, ResourceContents, ResourceTemplate};
use rmcp::ErrorData;
use serde_json::{json, Value};

/// URI prefix of component resources.
pub const COMPONENT_PREFIX: &str = "jouleon://component/";
/// URI prefix of project resources.
pub const PROJECT_PREFIX: &str = "jouleon://project/";
/// Suffix of the evaluation result of a project resource.
pub const RESULT_SUFFIX: &str = "/result";
/// File extension of project files (without the dot).
pub const PROJECT_EXTENSION: &str = "jouleon";
/// Largest project file the server reads, in bytes (16 MiB).
pub const MAX_PROJECT_BYTES: u64 = 16 * 1024 * 1024;

/// Project name under which the app's open project is served (`jouleon://project/current`).
pub const CURRENT_NAME: &str = "current";

const JSON_MIME: &str = "application/json";

/// The project open in the desktop app, shared between the app (writer) and the MCP server
/// (reader). Cloning gives another handle to the same slot.
///
/// The content is the project as `.jouleon` JSON text (any supported format version), or
/// `None` while no project is open. The server only reads it; agents cannot write it.
#[derive(Debug, Clone, Default)]
pub struct CurrentProject(Arc<RwLock<Option<String>>>);

impl CurrentProject {
    /// An empty slot (no project open).
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the project (`None`: no project open). Fails if `json` is larger than
    /// [`MAX_PROJECT_BYTES`] or not valid JSON; the slot is unchanged then.
    pub fn set(&self, json: Option<String>) -> Result<(), String> {
        if let Some(text) = &json {
            if text.len() as u64 > MAX_PROJECT_BYTES {
                return Err(format!("project is larger than {MAX_PROJECT_BYTES} bytes"));
            }
            serde_json::from_str::<Value>(text)
                .map_err(|e| format!("project is not valid JSON: {e}"))?;
        }
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = json;
        Ok(())
    }

    /// The current project JSON, if a project is open.
    pub fn get(&self) -> Option<String> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Where project resources come from: a project directory and/or the app's open project.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProjectSources<'a> {
    /// Directory of `*.jouleon` files (`jouleon mcp --project-dir`).
    pub dir: Option<&'a ProjectDir>,
    /// The project open in the desktop app, served as `current`.
    pub current: Option<&'a CurrentProject>,
}

impl ProjectSources<'_> {
    /// True if any project resource can exist.
    pub fn any(&self) -> bool {
        self.dir.is_some() || self.current.is_some()
    }

    /// Content of project `name` (a checked name, see [`project_name`]).
    ///
    /// `Ok(None)` if no source can serve the name (no directory, and `name` is not
    /// [`CURRENT_NAME`] or there is no app handle). `current` with an app handle but no open
    /// project is `resource_not_found`.
    pub fn read(&self, name: &str) -> Result<Option<String>, ErrorData> {
        if let (Some(current), CURRENT_NAME) = (self.current, name) {
            return current.get().map(Some).ok_or_else(|| {
                ErrorData::resource_not_found("no project is open in the Jouleon app", None)
            });
        }
        self.dir.map(|d| d.read(name)).transpose()
    }
}

/// A resource URI after parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceUri {
    /// `jouleon://component/{id}`.
    Component(String),
    /// `jouleon://project/{name}`.
    Project(String),
    /// `jouleon://project/{name}/result`.
    ProjectResult(String),
}

/// Percent-encodes everything except RFC 3986 unreserved characters.
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Decodes `%XX` escapes; fails on a malformed escape or invalid UTF-8.
fn decode(s: &str) -> Result<String, ErrorData> {
    let bad = || ErrorData::invalid_params(format!("malformed percent-encoding in {s:?}"), None);
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3).ok_or_else(bad)?;
            out.push(u8::from_str_radix(hex, 16).map_err(|_| bad())?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| bad())
}

/// Checks a decoded project name: one plain file name component, not hidden, no separators,
/// no drive prefix. Strips an optional `.jouleon` extension.
pub fn project_name(raw: &str) -> Result<String, ErrorData> {
    let reject = |why: &str| {
        ErrorData::invalid_params(
            format!("invalid project name {raw:?}: {why}; expected a file name without path"),
            None,
        )
    };
    let name = raw
        .strip_suffix(&format!(".{PROJECT_EXTENSION}"))
        .unwrap_or(raw);
    if name.is_empty() {
        return Err(reject("empty"));
    }
    if name.contains(['/', '\\', ':', '\0']) {
        return Err(reject("contains a path separator or drive prefix"));
    }
    if name.starts_with('.') {
        return Err(reject("starts with '.' (hidden file or parent directory)"));
    }
    let mut parts = Path::new(name).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(_)), None) => Ok(name.to_string()),
        _ => Err(reject("not a single file name")),
    }
}

/// Parses a `jouleon://` resource URI.
///
/// Unknown schemes or kinds are `resource_not_found` (-32002); malformed or unsafe names are
/// `invalid_params` (-32602).
pub fn parse_uri(uri: &str) -> Result<ResourceUri, ErrorData> {
    if let Some(id) = uri.strip_prefix(COMPONENT_PREFIX) {
        let id = decode(id)?;
        if id.is_empty() || id.contains('/') {
            return Err(ErrorData::invalid_params(
                format!("invalid component id in {uri}"),
                None,
            ));
        }
        return Ok(ResourceUri::Component(id));
    }
    if let Some(rest) = uri.strip_prefix(PROJECT_PREFIX) {
        // Split before decoding, so an encoded `%2F` cannot turn into a path segment.
        let (name, result) = match rest.strip_suffix(RESULT_SUFFIX) {
            Some(name) => (name, true),
            None => (rest, false),
        };
        if name.contains('/') {
            return Err(ErrorData::invalid_params(
                format!("invalid project resource {uri}: the name must be one file name"),
                None,
            ));
        }
        let name = project_name(&decode(name)?)?;
        return Ok(if result {
            ResourceUri::ProjectResult(name)
        } else {
            ResourceUri::Project(name)
        });
    }
    Err(ErrorData::resource_not_found(
        format!("unknown resource: {uri}"),
        None,
    ))
}

/// Resource URI of a library component.
pub fn component_uri(id: &str) -> String {
    format!("{COMPONENT_PREFIX}{}", encode(id))
}

/// Resource URI of a project file (`result = true`: of its evaluation result).
pub fn project_uri(name: &str, result: bool) -> String {
    let suffix = if result { RESULT_SUFFIX } else { "" };
    format!("{PROJECT_PREFIX}{}{suffix}", encode(name))
}

/// Read-only access to the `*.jouleon` files directly inside one directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectDir {
    /// Canonical (absolute, symlink-free) path of the directory.
    root: PathBuf,
}

impl ProjectDir {
    /// Opens `dir`; fails if it does not exist or is not a directory.
    pub fn open(dir: &Path) -> std::io::Result<Self> {
        let root = dir.canonicalize()?;
        if !root.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                format!("{} is not a directory", dir.display()),
            ));
        }
        Ok(Self { root })
    }

    /// Canonical path of the directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves a checked project name to a regular file inside the directory.
    ///
    /// The path is canonicalised, so a symlink is followed and must end inside the directory.
    fn resolve(&self, name: &str) -> Result<PathBuf, ErrorData> {
        let name = project_name(name)?;
        let path = self.root.join(format!("{name}.{PROJECT_EXTENSION}"));
        let not_found = || {
            ErrorData::resource_not_found(
                format!("project not found: {name} (no {name}.{PROJECT_EXTENSION} in the project directory)"),
                None,
            )
        };
        let real = path.canonicalize().map_err(|_| not_found())?;
        if real.parent() != Some(self.root.as_path()) {
            return Err(ErrorData::invalid_params(
                format!("project {name} resolves outside the project directory"),
                None,
            ));
        }
        if !real.is_file() {
            return Err(not_found());
        }
        Ok(real)
    }

    /// Names (file stems) of the readable projects, sorted.
    pub fn names(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter_map(|e| {
                let file = e.file_name().into_string().ok()?;
                let stem = file.strip_suffix(&format!(".{PROJECT_EXTENSION}"))?;
                self.resolve(stem).ok().map(|_| stem.to_string())
            })
            .collect();
        names.sort();
        names
    }

    /// Content of project `name`, unchanged.
    pub fn read(&self, name: &str) -> Result<String, ErrorData> {
        let path = self.resolve(name)?;
        let len = std::fs::metadata(&path)
            .map_err(|e| ErrorData::internal_error(format!("cannot read {name}: {e}"), None))?
            .len();
        if len > MAX_PROJECT_BYTES {
            return Err(ErrorData::invalid_params(
                format!("project {name} is larger than {MAX_PROJECT_BYTES} bytes"),
                None,
            ));
        }
        std::fs::read_to_string(&path)
            .map_err(|e| ErrorData::internal_error(format!("cannot read {name}: {e}"), None))
    }
}

/// Calls a shared tool; a tool error becomes `invalid_params` with the tool's message.
fn tool(name: &str, args: &Value) -> Result<Value, ErrorData> {
    jouleon_ai::tools::call(name, args)
        .map_err(|e| ErrorData::invalid_params(format!("{name}: {e}"), None))
}

/// Reads one resource from the server's project sources.
pub fn read(uri: &str, src: ProjectSources<'_>) -> Result<ResourceContents, ErrorData> {
    let text = match parse_uri(uri)? {
        ResourceUri::Component(id) => {
            let v = jouleon_ai::tools::call("get_component", &json!({ "id": id }))
                .map_err(|e| ErrorData::resource_not_found(e, None))?;
            v.to_string()
        }
        ResourceUri::Project(name) => project(src, &name)?,
        ResourceUri::ProjectResult(name) => {
            let content = project(src, &name)?;
            let project: Value = serde_json::from_str(&content).map_err(|e| {
                ErrorData::invalid_params(format!("project {name} is not valid JSON: {e}"), None)
            })?;
            tool("evaluate_project", &json!({ "project": project }))?.to_string()
        }
    };
    Ok(ResourceContents::text(text, uri).with_mime_type(JSON_MIME))
}

fn project(src: ProjectSources<'_>, name: &str) -> Result<String, ErrorData> {
    src.read(name)?.ok_or_else(|| {
        ErrorData::resource_not_found(
            "no project directory configured (start the server with --project-dir <dir>)",
            None,
        )
    })
}

/// The two resources (file and result) of project `name`.
fn project_resources(name: &str, file_description: String) -> [Resource; 2] {
    [
        Resource::new(project_uri(name, false), format!("project {name}"))
            .with_description(file_description)
            .with_mime_type(JSON_MIME),
        Resource::new(project_uri(name, true), format!("project {name} result"))
            .with_description(format!(
                "Result of evaluate_project on project {name}: per-device losses in W, t_j_c \
                 in °C, total_loss_w in W, efficiency, t_sink_c in °C"
            ))
            .with_mime_type(JSON_MIME),
    ]
}

/// Library component ids with descriptions: MOSFET-like switches, then IGBT records.
fn components() -> Vec<(String, String)> {
    let switches = jouleon_library::builtin()
        .into_iter()
        .map(|s| (s.id.to_string(), s.description.to_string()));
    let igbts = jouleon_library::builtin_igbts()
        .into_iter()
        .map(|r| (r.id, r.description));
    switches.chain(igbts).collect()
}

/// All concrete resources: every library component, the app's open project (if there is
/// one) and, with a project directory, each project file, each with its evaluation result.
pub fn list(src: ProjectSources<'_>) -> Vec<Resource> {
    let mut out: Vec<Resource> = components()
        .into_iter()
        .map(|(id, description)| {
            Resource::new(component_uri(&id), format!("component {id}"))
                .with_description(format!(
                    "{description}. Library record as returned by get_component (SI units, \
                         see the units map)"
                ))
                .with_mime_type(JSON_MIME)
        })
        .collect();
    if src.current.is_some_and(|c| c.get().is_some()) {
        out.extend(project_resources(
            CURRENT_NAME,
            "The project open in the Jouleon desktop app, read-only (JSON, SI units: V, A, Hz, \
             °C, K/W, s); changes when the user edits it"
                .to_string(),
        ));
    }
    if let Some(dir) = src.dir {
        for name in dir.names() {
            if src.current.is_some() && name == CURRENT_NAME {
                continue; // shadowed by the app's project
            }
            out.extend(project_resources(
                &name,
                format!(
                    "Project file {name}.{PROJECT_EXTENSION} (JSON, SI units: V, A, Hz, °C, \
                     K/W, s)"
                ),
            ));
        }
    }
    out
}

/// Resource templates: components always, projects only with a project directory.
pub fn templates(src: ProjectSources<'_>) -> Vec<ResourceTemplate> {
    let mut out = vec![ResourceTemplate::new(
            format!("{COMPONENT_PREFIX}{{id}}"),
            "component",
        )
        .with_description(
            "Library component by id (see list_components); same JSON as the tool get_component",
        )
        .with_mime_type(JSON_MIME)
    ];
    if src.dir.is_some() {
        out.push(
            ResourceTemplate::new(format!("{PROJECT_PREFIX}{{name}}"), "project")
                .with_description(
                    "Project file {name}.jouleon in the server's project directory, unchanged \
                     (JSON, SI units)",
                )
                .with_mime_type(JSON_MIME),
        );
        out.push(
            ResourceTemplate::new(
                format!("{PROJECT_PREFIX}{{name}}{RESULT_SUFFIX}"),
                "project result",
            )
            .with_description(
                "Result of the tool evaluate_project on project {name}: losses in W, \
                 temperatures in °C",
            )
            .with_mime_type(JSON_MIME),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_round_trip() {
        for s in ["example-si-100v", "my project", "Büro 1", "a%b"] {
            assert_eq!(decode(&encode(s)).unwrap(), s);
        }
        assert_eq!(encode("a b/c"), "a%20b%2Fc");
        assert!(decode("%zz").is_err());
        assert!(decode("%4").is_err());
    }

    #[test]
    fn parse_known_uris() {
        assert_eq!(
            parse_uri("jouleon://component/example-si-100v").unwrap(),
            ResourceUri::Component("example-si-100v".into())
        );
        assert_eq!(
            parse_uri("jouleon://project/buck").unwrap(),
            ResourceUri::Project("buck".into())
        );
        assert_eq!(
            parse_uri("jouleon://project/buck.jouleon").unwrap(),
            ResourceUri::Project("buck".into())
        );
        assert_eq!(
            parse_uri("jouleon://project/my%20buck/result").unwrap(),
            ResourceUri::ProjectResult("my buck".into())
        );
    }

    #[test]
    fn traversal_and_paths_are_rejected() {
        for uri in [
            "jouleon://project/..",
            "jouleon://project/../etc/passwd",
            "jouleon://project/..%2Fsecret",
            "jouleon://project/%2Fetc%2Fpasswd",
            "jouleon://project/sub/buck",
            "jouleon://project/a%5Cb",
            "jouleon://project/C%3Aevil",
            "jouleon://project/.hidden",
            "jouleon://project/",
            "jouleon://project//result",
            "jouleon://project/x%00y",
        ] {
            let e = parse_uri(uri).unwrap_err();
            assert_eq!(e.code, rmcp::model::ErrorCode::INVALID_PARAMS, "{uri}");
        }
    }

    #[test]
    fn unknown_kind_is_not_found() {
        let e = parse_uri("file:///etc/passwd").unwrap_err();
        assert_eq!(e.code, rmcp::model::ErrorCode::RESOURCE_NOT_FOUND);
    }

    #[test]
    fn component_resource_is_the_tool_result() {
        let uri = component_uri("example-si-100v");
        let ResourceContents::TextResourceContents {
            text, mime_type, ..
        } = read(&uri, ProjectSources::default()).unwrap()
        else {
            panic!("expected text contents");
        };
        assert_eq!(mime_type.as_deref(), Some(JSON_MIME));
        let expected =
            jouleon_ai::tools::call("get_component", &json!({ "id": "example-si-100v" })).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), expected);
    }

    #[test]
    fn project_without_dir_is_not_found() {
        let e = read("jouleon://project/buck", ProjectSources::default()).unwrap_err();
        assert_eq!(e.code, rmcp::model::ErrorCode::RESOURCE_NOT_FOUND);
    }

    #[test]
    fn every_component_is_listed() {
        let list = list(ProjectSources::default());
        let n = jouleon_library::builtin().len() + jouleon_library::builtin_igbts().len();
        assert_eq!(list.len(), n);
        assert!(list.iter().all(|r| r.uri.starts_with(COMPONENT_PREFIX)));
        assert_eq!(templates(ProjectSources::default()).len(), 1);
    }

    fn text(c: ResourceContents) -> String {
        match c {
            ResourceContents::TextResourceContents { text, .. } => text,
            _ => panic!("expected text contents"),
        }
    }

    #[test]
    fn current_project_is_served_when_set() {
        let current = CurrentProject::new();
        let src = ProjectSources {
            dir: None,
            current: Some(&current),
        };
        let uri = project_uri(CURRENT_NAME, false);
        assert_eq!(uri, "jouleon://project/current");
        // No project open: not found, and not listed.
        let e = read(&uri, src).unwrap_err();
        assert_eq!(e.code, rmcp::model::ErrorCode::RESOURCE_NOT_FOUND);
        assert!(!list(src).iter().any(|r| r.uri == uri));

        current.set(Some(r#"{"name":"x"}"#.into())).unwrap();
        assert_eq!(text(read(&uri, src).unwrap()), r#"{"name":"x"}"#);
        assert!(list(src).iter().any(|r| r.uri == uri));
        assert!(list(src)
            .iter()
            .any(|r| r.uri == "jouleon://project/current/result"));

        // Other names are not served without a directory.
        let e = read("jouleon://project/other", src).unwrap_err();
        assert_eq!(e.code, rmcp::model::ErrorCode::RESOURCE_NOT_FOUND);

        current.set(None).unwrap();
        assert!(read(&uri, src).is_err());
    }

    #[test]
    fn current_project_rejects_invalid_json() {
        let current = CurrentProject::new();
        current.set(Some("{}".into())).unwrap();
        assert!(current.set(Some("not json".into())).is_err());
        assert_eq!(current.get().as_deref(), Some("{}"));
    }
}
