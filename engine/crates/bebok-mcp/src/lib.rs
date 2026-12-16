//! MCP bridge crate (SPEC §3.7, milestone M4).

pub mod config;
pub mod manager;
pub mod tool;

pub use config::{McpServerSpec, McpTransport};
pub use manager::{McpManager, McpStatus};
pub use tool::McpTool;
