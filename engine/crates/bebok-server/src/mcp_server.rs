use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bebok_core::{Instance, InstanceStore};
use bebok_tools::{Tool, ToolCtx, ToolSource};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{OnceCell, mpsc};
use tokio_util::sync::CancellationToken;

const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Bebok engine tools for this project. Paths are relative to the \
project root and confined to it. For finding code prefer code_index_search (full-text index) \
and code_ast (structural queries) over grep when they are listed. bash with background:true \
plus ready_port/ready_text starts dev servers; stop them with bash_kill.";

/// `bebok-server mcp` flags.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpSpec {
    pub project: Option<PathBuf>,
    pub read_only: bool,
    pub exclude: Vec<String>,
}

pub fn parse_mcp_cli(args: &[String]) -> anyhow::Result<McpSpec> {
    let mut spec = McpSpec::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--project" | "-C" => {
                let v = it
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--project requires a value"))?;
                spec.project = Some(PathBuf::from(v));
            }
            "--read-only" => spec.read_only = true,
            "--exclude" => {
                let v = it
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--exclude requires a value"))?;
                spec.exclude.extend(
                    v.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from),
                );
            }
            "--help" | "-h" => {
                eprintln!(
                    "usage: bebok-server mcp [--project DIR] [--read-only] [--exclude tool1,tool2]\n\
                     Serves Bebok's tools over MCP (stdio). Register with Claude Code:\n  \
                     claude mcp add bebok -- bebok-server mcp --project /path/to/project"
                );
                std::process::exit(0);
            }
            other => anyhow::bail!("unknown argument '{other}' (see bebok-server mcp --help)"),
        }
    }
    Ok(spec)
}

struct McpState {
    store: Arc<InstanceStore>,
    directory: String,
    instance: OnceCell<Arc<Instance>>,
    read_only: bool,
    exclude: HashSet<String>,
    session_id: String,
    bridge_delegation: bool,
    inflight: Mutex<HashMap<String, CancellationToken>>,
    shutdown: CancellationToken,
}

impl McpState {
    async fn instance(&self) -> Result<Arc<Instance>, String> {
        self.instance
            .get_or_try_init(|| async {
                self.store
                    .get_or_create_instance(&self.directory)
                    .await
                    .map_err(|e| format!("cannot open project {}: {e}", self.directory))
            })
            .await
            .cloned()
    }

    fn exposes(&self, source: ToolSource, tool: &dyn Tool) -> bool {
        let name = tool.name();
        if source == ToolSource::Mcp || self.exclude.contains(name) {
            return false;
        }
        if bebok_core::agent::request::is_delegation_tool(name) && !self.bridge_delegation {
            return false;
        }
        !self.read_only || tool.is_read_only()
    }

    async fn exposed_tools(&self) -> Result<Vec<Arc<dyn Tool>>, String> {
        let inst = self.instance().await?;
        let mut tools: Vec<Arc<dyn Tool>> = inst
            .tools
            .list_with_source()
            .into_iter()
            .filter(|(src, t)| {
                self.exposes(*src, t.as_ref()) && inst.tools.source_of(t.name()) == Some(*src)
            })
            .map(|(_, t)| t)
            .collect();
        tools.sort_by(|a, b| a.name().cmp(b.name()));
        Ok(tools)
    }
}

/// Run the MCP server on the process's stdin/stdout until stdin closes.
pub async fn run(spec: McpSpec) -> anyhow::Result<()> {
    bebok_core::config::ensure_global_runtimes();
    let store = InstanceStore::new();
    bebok_core::PluginHost::global().attach(&store.bus()).await;
    bebok_core::PluginHost::global()
        .register(Arc::new(
            bebok_core::plugin::index_rescan::IndexRescanPlugin::new(),
        ))
        .await;
    let project = match spec.project.clone() {
        Some(p) => p,
        None => std::env::current_dir()?,
    };
    let project = std::path::absolute(&project)?;
    tracing::info!("bebok MCP server for {}", project.display());
    serve_io(
        store,
        project,
        spec,
        tokio::io::stdin(),
        tokio::io::stdout(),
        HookEndpoint::from_env().is_some(),
    )
    .await;
    let killed = bebok_tools::processes::ProcessRegistry::global()
        .kill_all()
        .await;
    if !killed.is_empty() {
        tracing::info!("stopped {} background process(es)", killed.len());
    }
    Ok(())
}

/// Serve MCP over any line-oriented reader/writer pair until EOF.
pub async fn serve_io<R, W>(
    store: Arc<InstanceStore>,
    project: PathBuf,
    spec: McpSpec,
    reader: R,
    mut writer: W,
    bridge_delegation: bool,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let state = Arc::new(McpState {
        store,
        directory: project.to_string_lossy().into_owned(),
        instance: OnceCell::new(),
        read_only: spec.read_only,
        exclude: spec.exclude.into_iter().collect(),
        session_id: format!("mcp-{}", uuid::Uuid::new_v4()),
        bridge_delegation,
        inflight: Mutex::new(HashMap::new()),
        shutdown: CancellationToken::new(),
    });

    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let mut line = serde_json::to_vec(&msg).unwrap_or_default();
            line.push(b'\n');
            if writer.write_all(&line).await.is_err() || writer.flush().await.is_err() {
                break;
            }
        }
    });

    {
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(e) = state.instance().await {
                tracing::warn!("{e}");
            }
        });
    }

    let mut lines = BufReader::new(reader).lines();
    let mut handlers = tokio::task::JoinSet::new();
    while let Ok(Some(line)) = lines.next_line().await {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                let _ = tx.send(error_response(
                    Value::Null,
                    -32700,
                    &format!("parse error: {e}"),
                ));
                continue;
            }
        };
        let state = state.clone();
        let tx = tx.clone();
        handlers.spawn(async move {
            if let Some(resp) = handle_message(&state, msg).await {
                let _ = tx.send(resp);
            }
        });
        while handlers.try_join_next().is_some() {}
    }

    while handlers.join_next().await.is_some() {}
    state.shutdown.cancel();
    drop(tx);
    let _ = writer_task.await;
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn ok_response(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

async fn handle_message(state: &McpState, msg: Value) -> Option<Value> {
    let method = msg.get("method").and_then(Value::as_str)?.to_string();
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let Some(id) = msg.get("id").cloned() else {
        if method == "notifications/cancelled"
            && let Some(req) = params.get("requestId")
            && let Some(token) = state.inflight.lock().unwrap().get(&req.to_string())
        {
            token.cancel();
        }
        return None;
    };

    let result = match method.as_str() {
        "initialize" => Ok(initialize_result(&params)),
        "ping" => Ok(json!({})),
        "tools/list" => list_tools(state).await,
        "tools/call" => return Some(call_tool(state, id, params).await),
        _ => {
            return Some(error_response(
                id,
                -32601,
                &format!("method not found: {method}"),
            ));
        }
    };
    Some(match result {
        Ok(v) => ok_response(id, v),
        Err(e) => error_response(id, -32603, &e),
    })
}

struct HookEndpoint {
    url: String,
}

impl HookEndpoint {
    fn from_env() -> Option<Self> {
        let get = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        crate::cli::hook_token_from_env()?;
        Some(Self {
            url: get("BEBOK_HOOK_URL")?,
        })
    }

    async fn ask(&self, args: &Value) -> Result<String, String> {
        let budget =
            bebok_core::agent::question_tool::QUESTION_TIMEOUT + std::time::Duration::from_secs(60);
        let client = reqwest::Client::builder()
            .timeout(budget)
            .build()
            .map_err(|e| format!("cannot build an HTTP client: {e}"))?;
        let response = client
            .post(format!("{}/ask", self.url.trim_end_matches('/')))
            .bearer_auth(crate::cli::hook_token_from_env().unwrap_or_default())
            .json(args)
            .send()
            .await
            .map_err(|e| format!("cannot reach the engine: {e}"))?;
        let status = response.status();
        let body: Value = response
            .json()
            .await
            .map_err(|e| format!("bad answer from the engine: {e}"))?;
        if !status.is_success() {
            let detail = body.get("error").and_then(Value::as_str).unwrap_or("");
            return Err(format!(
                "the engine refused the question ({status}) {detail}"
            ));
        }
        body.get("text")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "the engine answered without text".to_string())
    }

    async fn delegate(&self, name: &str, args: &Value) -> Result<String, String> {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(60 * 60))
            .build()
            .map_err(|e| format!("cannot build an HTTP client: {e}"))?;
        let response = client
            .post(format!("{}/delegate", self.url.trim_end_matches('/')))
            .bearer_auth(crate::cli::hook_token_from_env().unwrap_or_default())
            .json(&json!({"name": name, "arguments": args}))
            .send()
            .await
            .map_err(|e| format!("cannot reach the engine: {e}"))?;
        let status = response.status();
        let body: Value = response
            .json()
            .await
            .map_err(|e| format!("bad answer from the engine: {e}"))?;
        if !status.is_success() {
            let detail = body.get("error").and_then(Value::as_str).unwrap_or("");
            return Err(format!("the engine refused {name} ({status}) {detail}"));
        }
        body.get("text")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "the engine answered without text".to_string())
    }

    /// Run an engine-hosted tool (`POST {hook}/tool`) and return the full
    /// answer: `{"text", "title", "structured"?, "image"?}`.
    async fn tool(&self, name: &str, args: &Value) -> Result<Value, String> {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(60 * 60))
            .build()
            .map_err(|e| format!("cannot build an HTTP client: {e}"))?;
        let response = client
            .post(format!("{}/tool", self.url.trim_end_matches('/')))
            .bearer_auth(crate::cli::hook_token_from_env().unwrap_or_default())
            .json(&json!({"name": name, "arguments": args}))
            .send()
            .await
            .map_err(|e| format!("cannot reach the engine: {e}"))?;
        let status = response.status();
        let body: Value = response
            .json()
            .await
            .map_err(|e| format!("bad answer from the engine: {e}"))?;
        if !status.is_success() {
            let detail = body.get("error").and_then(Value::as_str).unwrap_or("");
            return Err(format!("the engine refused {name} ({status}) {detail}"));
        }
        if !body.get("text").is_some_and(Value::is_string) {
            return Err("the engine answered without text".to_string());
        }
        Ok(body)
    }
}

/// Tools that only work inside the engine process (they need its registries
/// and UI popups); the MCP server forwards them through the CLI hook.
const ENGINE_HOSTED_TOOLS: &[&str] = &["ssh"];

/// Forward an engine-hosted tool call through the hook, honouring
/// `notifications/cancelled`. Without a hook the call fails immediately.
async fn forward_engine_tool(
    state: &McpState,
    hook: Option<HookEndpoint>,
    id: Value,
    name: &str,
    args: &Value,
) -> Value {
    let Some(hook) = hook else {
        return ok_response(
            id,
            tool_error(&format!(
                "{name} is unavailable: this Bebok MCP server is not attached to a Bebok \
                 engine turn (no BEBOK_HOOK_URL / hook token), so it cannot reach the \
                 engine's {name} sessions or password prompt"
            )),
        );
    };
    let abort = state.shutdown.child_token();
    let key = id.to_string();
    state
        .inflight
        .lock()
        .unwrap()
        .insert(key.clone(), abort.clone());
    let forwarded = tokio::select! {
        out = hook.tool(name, args) => Some(out),
        _ = abort.cancelled() => None,
    };
    state.inflight.lock().unwrap().remove(&key);
    let Some(forwarded) = forwarded else {
        return ok_response(id, tool_error(&format!("{name}: cancelled")));
    };
    let body = match forwarded {
        Ok(body) => body,
        Err(e) => return ok_response(id, tool_error(&format!("{name}: {e}"))),
    };
    let text = body.get("text").and_then(Value::as_str).unwrap_or_default();
    if let Some(err) = body.get("error").and_then(Value::as_str) {
        return ok_response(id, tool_error(&format!("{name}: {err}")));
    }
    if text.trim_start().to_ascii_lowercase().starts_with("error:") {
        return ok_response(id, tool_error(text));
    }
    let mut content = vec![json!({"type": "text", "text": text})];
    if let Some(img) = body.get("image")
        && let (Some(data), Some(mime)) = (
            img.get("data").and_then(Value::as_str),
            img.get("mediaType").and_then(Value::as_str),
        )
    {
        content.push(json!({"type": "image", "data": data, "mimeType": mime}));
    }
    tool_success(id, content)
}

/// Successful tool result. `structuredContent` is left out on purpose: clients
/// such as Claude Code show the model that object *instead of* `content`, and
/// Bebok's structured payloads are UI metadata without the actual output.
fn tool_success(id: Value, content: Vec<Value>) -> Value {
    ok_response(id, json!({"content": content, "isError": false}))
}

fn initialize_result(params: &Value) -> Value {
    let requested = params.get("protocolVersion").and_then(Value::as_str);
    let version = requested
        .filter(|v| PROTOCOL_VERSIONS.contains(v))
        .unwrap_or(PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": "bebok", "version": env!("CARGO_PKG_VERSION")},
        "instructions": INSTRUCTIONS,
    })
}

async fn list_tools(state: &McpState) -> Result<Value, String> {
    let tools: Vec<Value> = state
        .exposed_tools()
        .await?
        .iter()
        .map(|t| {
            let mut schema = t.parameters_schema();
            if !schema.is_object() {
                schema = json!({"type": "object", "properties": {}});
            } else if schema.get("type").is_none() {
                schema["type"] = json!("object");
            }
            let mut annotations = json!({"readOnlyHint": t.is_read_only()});
            if let Some(d) = t.destructive_hint() {
                annotations["destructiveHint"] = json!(d);
            }
            json!({
                "name": t.name(),
                "description": t.description(),
                "inputSchema": schema,
                "annotations": annotations,
            })
        })
        .collect();
    Ok(json!({"tools": tools}))
}

async fn call_tool(state: &McpState, id: Value, params: Value) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return error_response(id, -32602, "tools/call: missing 'name'");
    };
    let args = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(a) => a.clone(),
    };
    let inst = match state.instance().await {
        Ok(i) => i,
        Err(e) => return error_response(id, -32603, &e),
    };
    let tool = match inst.tools.get(name) {
        Some(t)
            if inst
                .tools
                .source_of(name)
                .is_some_and(|src| state.exposes(src, t.as_ref())) =>
        {
            t
        }
        _ => return error_response(id, -32602, &format!("unknown tool: {name}")),
    };
    if state.read_only && !tool.is_read_only_for(&args) {
        return ok_response(
            id,
            tool_error(&format!("{name}: refused, server is read-only")),
        );
    }

    if ENGINE_HOSTED_TOOLS.contains(&name) {
        return forward_engine_tool(state, HookEndpoint::from_env(), id, name, &args).await;
    }

    if name == bebok_core::agent::question_tool::QUESTION_TOOL {
        let Some(hook) = HookEndpoint::from_env() else {
            let text = "ask_user is unavailable here: this Bebok MCP server has no \
                        attached engine UI to ask the question in. Ask the user in \
                        the chat message instead of calling this tool.";
            return ok_response(
                id,
                json!({"content": [{"type": "text", "text": text}], "isError": false}),
            );
        };
        let text = match hook.ask(&args).await {
            Ok(text) => text,
            Err(e) => format!("ask_user: {e}"),
        };
        return ok_response(
            id,
            json!({"content": [{"type": "text", "text": text}], "isError": false}),
        );
    }

    if bebok_core::agent::request::is_delegation_tool(name) {
        let Some(hook) = HookEndpoint::from_env() else {
            return ok_response(
                id,
                tool_error(&format!(
                    "{name} is unavailable: this Bebok MCP server is not attached to a CLI turn"
                )),
            );
        };
        let abort = state.shutdown.child_token();
        let key = id.to_string();
        state
            .inflight
            .lock()
            .unwrap()
            .insert(key.clone(), abort.clone());
        let forwarded = tokio::select! {
            out = hook.delegate(name, &args) => Some(out),
            _ = abort.cancelled() => None,
        };
        state.inflight.lock().unwrap().remove(&key);
        let Some(forwarded) = forwarded else {
            return ok_response(id, tool_error(&format!("{name}: cancelled")));
        };
        return match forwarded {
            Ok(text) => ok_response(
                id,
                json!({"content": [{"type": "text", "text": text}], "isError": false}),
            ),
            Err(e) => ok_response(id, tool_error(&format!("{name}: {e}"))),
        };
    }

    let abort = state.shutdown.child_token();
    let key = id.to_string();
    state
        .inflight
        .lock()
        .unwrap()
        .insert(key.clone(), abort.clone());
    let ctx = ToolCtx {
        root: inst.root.clone(),
        session_id: state.session_id.clone(),
        abort: abort.clone(),
    };
    let out = tokio::select! {
        out = tool.execute(ctx, args) => Some(out),
        _ = abort.cancelled() => None,
    };
    state.inflight.lock().unwrap().remove(&key);

    let Some(out) = out else {
        return ok_response(id, tool_error(&format!("{name}: cancelled")));
    };
    let mut content = vec![json!({"type": "text", "text": out.text})];
    if let Some(img) = out.image {
        content.push(json!({"type": "image", "data": img.data, "mimeType": img.media_type}));
    }
    tool_success(id, content)
}

fn tool_error(text: &str) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": true})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_base(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("bebok-mcp-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    async fn roundtrip(project: &std::path::Path, spec: McpSpec, requests: &[Value]) -> Vec<Value> {
        let base = project.parent().unwrap().to_path_buf();
        let store = InstanceStore::with_data_dir(base.join("data"));
        let mut input = String::new();
        for r in requests {
            input.push_str(&r.to_string());
            input.push('\n');
        }
        let (client, server_out) = tokio::io::duplex(1 << 20);
        serve_io(
            store,
            project.to_path_buf(),
            spec,
            input.as_bytes(),
            server_out,
            false,
        )
        .await;
        let mut buf = String::new();
        let mut client = client;
        tokio::io::AsyncReadExt::read_to_string(&mut client, &mut buf)
            .await
            .unwrap();
        let mut out: Vec<Value> = buf
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        out.sort_by_key(|v| v["id"].as_i64().unwrap_or(-1));
        out
    }

    fn tool_names(resp: &Value) -> Vec<String> {
        resp["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }

    #[tokio::test]
    async fn initialize_list_and_call() {
        let base = temp_base("basic");
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("hello.txt"), "hi from bebok\n").unwrap();

        let resp = roundtrip(
            &project,
            McpSpec::default(),
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
                json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"read_file","arguments":{"path":"hello.txt"}}}),
                json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"task","arguments":{}}}),
                json!({"jsonrpc":"2.0","id":5,"method":"nope"}),
            ],
        )
        .await;
        assert_eq!(resp.len(), 5, "{resp:#?}");
        assert_eq!(resp[0]["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(resp[0]["result"]["serverInfo"]["name"], "bebok");

        let names = tool_names(&resp[1]);
        assert!(names.contains(&"read_file".to_string()), "{names:?}");
        assert!(names.contains(&"bash".to_string()));
        assert!(
            !names
                .iter()
                .any(|n| bebok_core::agent::request::is_delegation_tool(n))
        );
        for t in resp[1]["result"]["tools"].as_array().unwrap() {
            assert_eq!(t["inputSchema"]["type"], "object", "{t}");
        }

        assert_eq!(resp[2]["result"]["isError"], false);
        let text = resp[2]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("hi from bebok"), "{text}");

        assert_eq!(resp[3]["error"]["code"], -32602);
        assert_eq!(resp[4]["error"]["code"], -32601);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn read_only_and_exclude_filter() {
        let base = temp_base("ro");
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let spec = McpSpec {
            project: None,
            read_only: true,
            exclude: vec!["grep".into()],
        };
        let resp = roundtrip(
            &project,
            spec,
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"write_file","arguments":{"path":"x.txt","content":"x"}}}),
            ],
        )
        .await;
        let names = tool_names(&resp[0]);
        assert!(names.contains(&"read_file".to_string()));
        assert!(!names.contains(&"write_file".to_string()));
        assert!(!names.contains(&"bash".to_string()));
        assert!(!names.contains(&"grep".to_string()));
        assert_eq!(resp[1]["error"]["code"], -32602);
        assert!(!project.join("x.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    fn bare_state(base: &std::path::Path) -> McpState {
        McpState {
            store: InstanceStore::with_data_dir(base.join("data")),
            directory: base.to_string_lossy().into_owned(),
            instance: OnceCell::new(),
            read_only: false,
            exclude: HashSet::new(),
            session_id: "mcp-test".into(),
            bridge_delegation: false,
            inflight: Mutex::new(HashMap::new()),
            shutdown: CancellationToken::new(),
        }
    }

    #[tokio::test]
    async fn ssh_without_a_hook_fails_immediately() {
        let base = temp_base("ssh-nohook");
        let state = bare_state(&base);
        let resp = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            forward_engine_tool(&state, None, json!(7), "ssh", &json!({"action": "list"})),
        )
        .await
        .expect("must answer without waiting");
        assert_eq!(resp["result"]["isError"], true, "{resp}");
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("not attached"), "{text}");
        assert!(state.inflight.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn ssh_is_forwarded_with_text_and_image_only() {
        use axum::routing::post;
        let app = axum::Router::new().route(
            "/tool",
            post(|axum::Json(body): axum::Json<Value>| async move {
                assert_eq!(body["name"], "ssh");
                assert_eq!(body["arguments"]["action"], "list");
                axum::Json(json!({
                    "text": "no connections",
                    "title": "ssh",
                    "structured": {"connections": []},
                    "image": {"mediaType": "image/png", "data": "AAAA"},
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let base = temp_base("ssh-fwd");
        let state = bare_state(&base);
        let hook = HookEndpoint {
            url: format!("http://{addr}"),
        };
        let resp = forward_engine_tool(
            &state,
            Some(hook),
            json!(8),
            "ssh",
            &json!({"action": "list"}),
        )
        .await;
        let result = &resp["result"];
        assert_eq!(result["isError"], false, "{resp}");
        assert_eq!(result["content"][0]["text"], "no connections");
        assert_eq!(result["content"][1]["type"], "image");
        assert_eq!(result["content"][1]["mimeType"], "image/png");
        // Clients prefer structuredContent over content, hiding the output.
        assert!(result.get("structuredContent").is_none(), "{resp}");
        assert!(state.inflight.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn read_only_tools_list_hides_ssh() {
        let base = temp_base("ro-ssh");
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let spec = McpSpec {
            project: None,
            read_only: true,
            exclude: vec![],
        };
        let resp = roundtrip(
            &project,
            spec,
            &[json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})],
        )
        .await;
        assert!(!tool_names(&resp[0]).contains(&"ssh".to_string()));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn ssh_error_text_or_field_sets_is_error() {
        use axum::routing::post;
        let app = axum::Router::new().route(
            "/tool",
            post(|| async { axum::Json(json!({"text": "error: connection refused"})) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let base = temp_base("ssh-errtext");
        let state = bare_state(&base);
        let hook = HookEndpoint {
            url: format!("http://{addr}"),
        };
        let resp = forward_engine_tool(&state, Some(hook), json!(11), "ssh", &json!({})).await;
        assert_eq!(resp["result"]["isError"], true, "{resp}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn ssh_forward_is_cancellable_and_cleans_inflight() {
        use axum::routing::post;
        let app = axum::Router::new().route(
            "/tool",
            post(|| async {
                std::future::pending::<()>().await;
                axum::Json(json!({}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let base = temp_base("ssh-cancel");
        let state = Arc::new(bare_state(&base));
        let hook = HookEndpoint {
            url: format!("http://{addr}"),
        };
        let task = {
            let state = state.clone();
            tokio::spawn(async move {
                forward_engine_tool(&state, Some(hook), json!(12), "ssh", &json!({})).await
            })
        };
        let token = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(t) = state.inflight.lock().unwrap().get("12").cloned() {
                    break t;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("call must register as in flight");
        token.cancel();
        let resp = tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("must return promptly after cancel")
            .unwrap();
        assert_eq!(resp["result"]["isError"], true, "{resp}");
        assert!(
            resp["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("cancelled")
        );
        assert!(state.inflight.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn ssh_forward_reports_engine_refusal() {
        use axum::http::StatusCode;
        use axum::routing::post;
        let app = axum::Router::new().route(
            "/tool",
            post(|| async {
                (
                    StatusCode::BAD_REQUEST,
                    axum::Json(json!({"error": "ssh is disabled"})),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let base = temp_base("ssh-refused");
        let state = bare_state(&base);
        let hook = HookEndpoint {
            url: format!("http://{addr}"),
        };
        let resp = forward_engine_tool(&state, Some(hook), json!(9), "ssh", &json!({})).await;
        assert_eq!(resp["result"]["isError"], true, "{resp}");
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("ssh is disabled"), "{text}");
        let _ = std::fs::remove_dir_all(&base);
    }
}
