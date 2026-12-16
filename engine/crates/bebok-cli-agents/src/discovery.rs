use std::path::{Path, PathBuf};

use crate::backend::CliBackend;

const FALLBACK_EXTS: &[&str] = &[".exe", ".cmd", ".bat"];

/// Resolve one executable name against `PATH`.
pub fn which_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let pathext = std::env::var("PATHEXT").ok();
    let names = candidate_names(name, cfg!(windows), pathext.as_deref());
    for dir in std::env::split_paths(&path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for n in &names {
            let candidate = dir.join(n);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn candidate_names(name: &str, windows: bool, pathext: Option<&str>) -> Vec<String> {
    if !windows || Path::new(name).extension().is_some() {
        return vec![name.to_string()];
    }
    let from_env: Vec<String> = pathext
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|ext| !ext.is_empty())
        .map(|ext| {
            if ext.starts_with('.') {
                ext.to_string()
            } else {
                format!(".{ext}")
            }
        })
        .collect();
    let exts: Vec<String> = if from_env.is_empty() {
        FALLBACK_EXTS.iter().map(|e| e.to_string()).collect()
    } else {
        from_env
    };
    let mut names: Vec<String> = exts.iter().map(|ext| format!("{name}{ext}")).collect();
    names.push(name.to_string());
    names
}

/// Resolve a backend's binary: env override, then `PATH`.
pub fn discover_binary(backend: &dyn CliBackend) -> Option<PathBuf> {
    discover_with(
        backend,
        |key| std::env::var_os(key).map(PathBuf::from),
        Path::is_file,
        which_on_path,
    )
}

fn discover_with<E, X, W>(backend: &dyn CliBackend, env: E, exists: X, which: W) -> Option<PathBuf>
where
    E: Fn(&str) -> Option<PathBuf>,
    X: Fn(&Path) -> bool,
    W: Fn(&str) -> Option<PathBuf>,
{
    if let Some(p) = env(backend.env_override())
        && !p.as_os_str().is_empty()
        && exists(&p)
    {
        return Some(p);
    }
    for name in backend.binary_names() {
        if let Some(p) = which(name) {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{CliCapabilities, CliError, CliEvent, CliRequest, CliStreamState};
    use crate::spec::CliSpec;
    use std::collections::HashMap;

    struct FakeBackend {
        names: &'static [&'static str],
        env: &'static str,
    }

    impl CliBackend for FakeBackend {
        fn id(&self) -> &'static str {
            "fake"
        }
        fn label(&self) -> &'static str {
            "Fake"
        }
        fn capabilities(&self) -> CliCapabilities {
            CliCapabilities::default()
        }
        fn default_models(&self) -> Vec<String> {
            vec!["fake-model".into()]
        }
        fn binary_names(&self) -> &'static [&'static str] {
            self.names
        }
        fn env_override(&self) -> &'static str {
            self.env
        }
        fn build_command(
            &self,
            _spec: &CliSpec,
            _req: &CliRequest,
            _probe: &crate::backend::CliProbe,
            _scratch: &mut crate::backend::TurnScratch,
        ) -> Result<(String, Vec<String>), CliError> {
            Ok((String::from("fake"), Vec::new()))
        }
        fn parse_line(
            &self,
            _line: &str,
            _st: &mut CliStreamState,
        ) -> Result<Option<CliEvent>, CliError> {
            Ok(None)
        }
    }

    fn env_from<'a>(map: &'a HashMap<&'a str, &'a str>) -> impl Fn(&str) -> Option<PathBuf> + 'a {
        move |k| map.get(k).map(PathBuf::from)
    }

    #[test]
    fn env_override_wins_when_the_file_exists() {
        let backend = FakeBackend {
            names: &["claude", "claude-code"],
            env: "BEBOK_CLAUDE_BIN",
        };
        let mut env = HashMap::new();
        env.insert("BEBOK_CLAUDE_BIN", "/opt/claude/bin/claude");
        let found = discover_with(
            &backend,
            env_from(&env),
            |p| p == Path::new("/opt/claude/bin/claude"),
            |_| Some(PathBuf::from("/usr/bin/claude")),
        );
        assert_eq!(found, Some(PathBuf::from("/opt/claude/bin/claude")));
    }

    #[test]
    fn env_override_pointing_nowhere_is_skipped() {
        let backend = FakeBackend {
            names: &["claude"],
            env: "BEBOK_CLAUDE_BIN",
        };
        let mut env = HashMap::new();
        env.insert("BEBOK_CLAUDE_BIN", "/nope/claude");
        let found = discover_with(&backend, env_from(&env), |_| false, |_| None);
        assert_eq!(found, None);
    }

    #[test]
    fn falls_through_to_the_first_binary_name_that_resolves() {
        let backend = FakeBackend {
            names: &["claude", "claude-code"],
            env: "BEBOK_CLAUDE_BIN",
        };
        let found = discover_with(
            &backend,
            |_| None,
            |_| false,
            |name| (name == "claude-code").then(|| PathBuf::from("/usr/local/bin/claude-code")),
        );
        assert_eq!(found, Some(PathBuf::from("/usr/local/bin/claude-code")));
    }

    #[test]
    fn windows_candidates_prefer_cmd_before_bare_name() {
        let names = candidate_names("claude", true, None);
        assert_eq!(
            names,
            vec!["claude.exe", "claude.cmd", "claude.bat", "claude"]
        );
        let cmd = names.iter().position(|n| n == "claude.cmd").unwrap();
        let bare = names.iter().position(|n| n == "claude").unwrap();
        assert!(cmd < bare);
    }

    #[test]
    fn windows_candidates_honour_pathext_when_set() {
        let names = candidate_names("claude", true, Some(".CMD;.EXE"));
        assert_eq!(names, vec!["claude.CMD", "claude.EXE", "claude"]);

        let names = candidate_names("claude", true, Some("EXE;;  "));
        assert_eq!(names, vec!["claude.EXE", "claude"]);

        let names = candidate_names("claude", true, Some(""));
        assert_eq!(
            names,
            vec!["claude.exe", "claude.cmd", "claude.bat", "claude"]
        );
    }
}
