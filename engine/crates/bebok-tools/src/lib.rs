//! Built-in tools for the Bebok engine.

pub mod append_file;
pub mod base64;
pub mod basename;
pub mod bash;
pub mod bash_kill;
pub mod browser;
pub mod chmod;
#[cfg(not(target_os = "android"))]
pub mod computer;
pub mod cp;
pub mod diff;
pub mod dirname;
pub mod doc_extract;
pub mod docker;
pub mod du;
pub mod edit_file;
pub mod explorer;
pub mod fetch;
pub mod find;
pub mod glob_tool;
pub mod grep;
pub mod gzip;
pub mod head;
pub mod list_dir;
pub mod ln;
pub mod mkdir;
pub mod mv;
mod pathguard;
pub mod processes;
pub mod pwd;
pub mod read_file;
pub mod realpath;
pub mod registry;
pub mod rm;
pub mod runtimes;
pub mod sed;
pub mod sha256sum;
pub mod sort;
pub mod ssh;
pub mod stat;
pub mod tail;
pub mod tool;
pub mod touch;
pub mod tree;
pub mod uniq;
pub mod wc;
pub mod which;
pub mod write_file;

#[cfg(not(target_os = "android"))]
pub use computer::{
    ComputerTool, Frame as ComputerFrame, FrameSink as ComputerFrameSink,
    set_frame_sink as set_computer_frame_sink,
};
pub use docker::{DockerStatus, check_docker};
pub use explorer::FsEntry;
pub use pathguard::resolve_in_root;
pub use processes::{ProcessEvent, ProcessExited, ProcessInfo, ProcessOutput, ProcessRegistry};
pub use registry::{ToolRegistry, ToolSource};
pub use runtimes::Runtimes;
pub use ssh::{ConnectOpts, SshInfo, SshPrompt, SshRegistry, SshSession, SshTool};
pub use tool::{Tool, ToolCtx, ToolImage, ToolOutput};

use std::sync::Arc;

/// All built-in tools available to the agent.
pub fn builtin_tools() -> Vec<Arc<dyn Tool>> {
    let mut tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(read_file::ReadFile),
        Arc::new(head::Head),
        Arc::new(tail::Tail),
        Arc::new(wc::Wc),
        Arc::new(list_dir::ListDir),
        Arc::new(tree::Tree),
        Arc::new(pwd::Pwd),
        Arc::new(stat::Stat),
        Arc::new(du::Du),
        Arc::new(glob_tool::Glob),
        Arc::new(grep::Grep),
        Arc::new(find::Find),
        Arc::new(sort::Sort),
        Arc::new(uniq::Uniq),
        Arc::new(diff::Diff),
        Arc::new(which::Which),
        Arc::new(realpath::Realpath),
        Arc::new(basename::Basename),
        Arc::new(dirname::Dirname),
        Arc::new(sha256sum::Sha256Sum),
        Arc::new(base64::Base64),
        Arc::new(fetch::Fetch),
        Arc::new(write_file::WriteFile),
        Arc::new(append_file::AppendFile),
        Arc::new(edit_file::EditFile),
        Arc::new(sed::Sed),
        Arc::new(mkdir::Mkdir),
        Arc::new(touch::Touch),
        Arc::new(cp::Cp),
        Arc::new(mv::Mv),
        Arc::new(rm::Rm),
        Arc::new(chmod::Chmod),
        Arc::new(ln::Ln),
        Arc::new(gzip::Gzip),
        Arc::new(bash::Bash),
        Arc::new(bash_kill::BashKill),
        Arc::new(ssh::SshTool),
    ];
    tools.extend(browser::tools());
    tools
}
