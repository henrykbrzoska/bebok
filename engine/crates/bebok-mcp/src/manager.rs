use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use http::{HeaderName, HeaderValue};
use rmcp::model::Tool as McpToolInfo;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::child_process::TokioChildProcess;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{RoleClient, serve_client};
use serde::Serialize;

use bebok_tools::{Runtimes, Tool};

use crate::config::{McpServerSpec, McpTransport};
use crate::tool::McpTool;

type Running = rmcp::service::RunningService<RoleClient, ()>;

/// Public status of one configured MCP server.
#[derive(Debug, Clone, Serialize)]
pub struct McpStatus {
    pub name: String,
    pub enabled: bool,
    pub connected: bool,
    pub tool_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub has_secrets: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
}

struct ServerConn {
    #[allow(dead_code)]
    running: Running,
    tools: Vec<Arc<dyn Tool>>,
}

struct ServerEntry {
    spec: McpServerSpec,
    conn: Option<ServerConn>,
    error: Option<String>,
}

/// Runtime MCP state for one instance (all configured servers).
#[derive(Default)]
pub struct McpManager {
    servers: RwLock<HashMap<String, ServerEntry>>,
}

impl McpManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn sync(&self, specs: &[McpServerSpec], runtimes: &Runtimes) -> Vec<Arc<dyn Tool>> {
        let to_connect: Vec<McpServerSpec> = {
            let map = self.servers.read().unwrap();
            specs
                .iter()
                .filter(|spec| {
                    spec.enabled
                        && match map.get(&spec.name) {
                            Some(entry) => entry.spec != **spec || entry.conn.is_none(),
                            None => true,
                        }
                })
                .cloned()
                .collect()
        };

        let mut connected: HashMap<String, Result<ServerConn, String>> = HashMap::new();
        for spec in &to_connect {
            let result = connect(spec, runtimes).await;
            connected.insert(spec.name.clone(), result);
        }

        let mut tools = Vec::new();
        {
            let mut map = self.servers.write().unwrap();

            map.retain(|name, _| specs.iter().any(|s| &s.name == name));

            for spec in specs {
                let entry = map.entry(spec.name.clone()).or_insert_with(|| ServerEntry {
                    spec: spec.clone(),
                    conn: None,
                    error: None,
                });

                if entry.spec != *spec {
                    entry.conn = None;
                    entry.error = None;
                    entry.spec = spec.clone();
                }

                if spec.enabled {
                    if entry.conn.is_none() {
                        match connected.remove(&spec.name) {
                            Some(Ok(conn)) => entry.conn = Some(conn),
                            Some(Err(e)) => {
                                entry.conn = None;
                                entry.error = Some(e);
                            }
                            None => {}
                        }
                    }
                } else {
                    entry.conn = None;
                    entry.error = None;
                }
            }

            for entry in map.values() {
                if let Some(conn) = &entry.conn {
                    tools.extend(conn.tools.clone());
                }
            }
        }

        tools
    }

    pub fn status(&self) -> Vec<McpStatus> {
        let map = self.servers.read().unwrap();
        let mut out: Vec<McpStatus> = map
            .values()
            .map(|e| {
                let (transport, command, url, has_secrets) = match &e.spec.transport {
                    McpTransport::Stdio { command, env, .. } => (
                        Some("stdio".to_string()),
                        Some(command.clone()),
                        None,
                        !env.is_empty(),
                    ),
                    McpTransport::Http { url, headers } => (
                        Some("http".to_string()),
                        None,
                        Some(url.clone()),
                        !headers.is_empty(),
                    ),
                };
                McpStatus {
                    name: e.spec.name.clone(),
                    enabled: e.spec.enabled,
                    connected: e.conn.is_some(),
                    tool_count: e.conn.as_ref().map(|c| c.tools.len()).unwrap_or(0),
                    error: e.error.clone(),
                    transport,
                    command,
                    url,
                    has_secrets,
                    tools: e
                        .conn
                        .as_ref()
                        .map(|c| c.tools.iter().map(|t| t.name().to_string()).collect())
                        .unwrap_or_default(),
                }
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

async fn connect(spec: &McpServerSpec, runtimes: &Runtimes) -> Result<ServerConn, String> {
    match &spec.transport {
        McpTransport::Stdio { command, args, env } => {
            let command = runtimes.resolve(command).unwrap_or(command).to_string();
            let mut cmd = tokio::process::Command::new(&command);
            cmd.args(args);
            for (k, v) in env {
                cmd.env(k, v);
            }
            let proc = TokioChildProcess::new(cmd).map_err(|e| format!("spawn {command}: {e}"))?;
            let running = serve_client((), proc).await.map_err(|e| format!("{e}"))?;
            let listed = running
                .peer()
                .list_tools(None)
                .await
                .map_err(|e| format!("tools/list: {e}"))?;
            Ok(wrap(spec, running, &listed.tools))
        }
        McpTransport::Http { url, headers } => {
            let config = http_config(url, headers);
            let transport = StreamableHttpClientTransport::from_config(config);
            let running = serve_client((), transport)
                .await
                .map_err(|e| format!("{e}"))?;
            let listed = running
                .peer()
                .list_tools(None)
                .await
                .map_err(|e| format!("tools/list: {e}"))?;
            Ok(wrap(spec, running, &listed.tools))
        }
    }
}

fn http_config(
    url: &str,
    headers: &HashMap<String, String>,
) -> StreamableHttpClientTransportConfig {
    let mut map = HashMap::new();
    for (k, v) in headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            map.insert(name, value);
        }
    }
    StreamableHttpClientTransportConfig::with_uri(url).custom_headers(map)
}

fn wrap(spec: &McpServerSpec, running: Running, tools: &[McpToolInfo]) -> ServerConn {
    let peer = running.peer().clone();
    let mut wrapped: Vec<Arc<dyn Tool>> = Vec::new();
    for t in tools {
        let raw_name = t.name.clone().into_owned();
        let description = t
            .description
            .clone()
            .map(|d| d.into_owned())
            .unwrap_or_default();
        let input_schema = serde_json::Value::Object((*t.input_schema).clone());
        let read_only_hint = t.annotations.as_ref().and_then(|a| a.read_only_hint);
        let destructive_hint = t.annotations.as_ref().and_then(|a| a.destructive_hint);
        let read_only = read_only_hint.unwrap_or(false);
        wrapped.push(McpTool::with_hints(
            &spec.name,
            raw_name,
            description,
            input_schema,
            read_only,
            read_only_hint,
            destructive_hint,
            peer.clone(),
        ));
    }
    ServerConn {
        running,
        tools: wrapped,
    }
}
