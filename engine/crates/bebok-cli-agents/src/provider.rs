use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bebok_llm::{ChatRequest, LlmError, Provider, StreamEvent, StreamResult, Usage};
use futures::stream::{BoxStream, StreamExt};

use crate::backend::{CliBackend, CliError, CliEvent, CliRequest};
use crate::runner;
use crate::spec::{CliSpec, PersistentOpts};

const RESUME_LOST_MARKER: &str = "No conversation found";

/// Continue a CLI-side conversation from an earlier turn instead of re-sending
/// the whole transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliResume {
    pub key: String,
    pub from_msg: usize,
    pub profile_hash: String,
}

/// What a finished turn tells its caller, so the conversation can be resumed
/// next time. `key: None` means nothing is resumable.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliSessionReport {
    pub key: Option<String>,
    pub profile_hash: Option<String>,
}

/// Where a provider leaves its [`CliSessionReport`] when a turn ends.
pub type CliSessionSink = Arc<Mutex<Option<CliSessionReport>>>;

pub use crate::runner::{CliInputSlot, LiveInput};

fn publish_input(slot: &Option<CliInputSlot>, input: Option<LiveInput>) {
    if let Some(slot) = slot
        && let Ok(mut guard) = slot.lock()
    {
        *guard = input;
    }
}

/// A provider that drives an agentic CLI.
pub struct CliProvider {
    backend: Arc<dyn CliBackend>,
    spec: CliSpec,
    cwd: PathBuf,
    extra_env: Vec<(String, String)>,
    resume: Option<CliResume>,
    sink: Option<CliSessionSink>,
    input_slot: Option<CliInputSlot>,
    persistent: PersistentOpts,
    pool_session: Option<String>,
}

impl CliProvider {
    pub fn new(backend: Arc<dyn CliBackend>, spec: CliSpec, cwd: PathBuf) -> Self {
        Self {
            backend,
            spec,
            cwd,
            extra_env: Vec::new(),
            resume: None,
            sink: None,
            input_slot: None,
            persistent: PersistentOpts::default(),
            pool_session: None,
        }
    }

    pub fn with_persistent(mut self, opts: PersistentOpts, session: Option<String>) -> Self {
        self.persistent = opts;
        self.pool_session = session;
        self
    }

    fn pooled(&self) -> Option<(String, PersistentOpts)> {
        if !self.persistent.enabled {
            return None;
        }
        self.pool_session
            .clone()
            .map(|session| (session, self.persistent))
    }

    pub fn with_input_slot(mut self, slot: Option<CliInputSlot>) -> Self {
        self.input_slot = slot;
        self
    }

    pub fn with_resume(mut self, resume: Option<CliResume>) -> Self {
        self.resume = resume;
        self
    }

    pub fn with_session_sink(mut self, sink: Option<CliSessionSink>) -> Self {
        self.sink = sink;
        self
    }

    pub fn with_extra_env(mut self, env: Vec<(String, String)>) -> Self {
        self.extra_env = env;
        self
    }

    pub fn backend(&self) -> &Arc<dyn CliBackend> {
        &self.backend
    }

    pub fn spec(&self) -> &CliSpec {
        &self.spec
    }

    pub fn cwd(&self) -> &std::path::Path {
        &self.cwd
    }
}

impl std::fmt::Debug for CliProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CliProvider")
            .field("backend", &self.backend.id())
            .field("cwd", &self.cwd)
            .finish()
    }
}

fn cli_model_id(model: &str) -> &str {
    match model.split_once('/') {
        Some((_, rest)) => rest,
        None => model,
    }
}

fn merge_usage(total: &mut Usage, next: Usage) {
    total.input_tokens += next.input_tokens;
    total.output_tokens += next.output_tokens;
    if next.cost.is_some() {
        total.cost = next.cost;
    }
    if let Some(v) = next.cache_read_input_tokens {
        *total.cache_read_input_tokens.get_or_insert(0) += v;
    }
    if let Some(v) = next.cache_creation_input_tokens {
        *total.cache_creation_input_tokens.get_or_insert(0) += v;
    }
    if next.context_tokens.is_some() {
        total.context_tokens = next.context_tokens;
    }
}

fn present(ev: CliEvent) -> Option<StreamEvent> {
    match ev {
        CliEvent::Text(t) => Some(StreamEvent::Text(t)),
        CliEvent::Thinking(t) => Some(StreamEvent::Thinking(t)),
        CliEvent::ToolActivity { name, detail } => {
            Some(StreamEvent::Thinking(format!("⚙ {name}: {detail}")))
        }
        CliEvent::ExternalTool {
            id,
            name,
            input,
            output,
            is_error,
        } => Some(StreamEvent::ExternalTool {
            id,
            name,
            input,
            output,
            is_error,
            source: bebok_llm::ExternalSource::Cli,
        }),
        CliEvent::Usage(_) | CliEvent::SessionKey(_) => None,
    }
}

struct RetryPlan {
    backend: Arc<dyn CliBackend>,
    spec: CliSpec,
    full: CliRequest,
    pooled: Option<(String, PersistentOpts)>,
}

async fn start_run(
    backend: Arc<dyn CliBackend>,
    spec: CliSpec,
    pooled: Option<(String, PersistentOpts)>,
    req: CliRequest,
) -> Result<runner::CliRun, CliError> {
    if let Some((session, opts)) = pooled
        && let Some(run) = crate::session_pool::global()
            .run_turn(Arc::clone(&backend), &spec, &session, opts, req.clone())
            .await?
    {
        return Ok(run);
    }
    runner::spawn_cli(backend, spec, req).await
}

struct RunState {
    inner: BoxStream<'static, Result<CliEvent, CliError>>,
    exit: Option<tokio::task::JoinHandle<Result<Option<i32>, CliError>>>,
    usage: Usage,
    saw_usage: bool,
    queue: VecDeque<StreamResult<StreamEvent>>,
    finalised: bool,
    resumed: bool,
    emitted: bool,
    retry: Option<RetryPlan>,
    want_retry: bool,
    session_key: Option<String>,
    profile_hash: Option<String>,
    sink: Option<CliSessionSink>,
    input_slot: Option<CliInputSlot>,
}

impl RunState {
    async fn restart_full(&mut self) -> Result<(), CliError> {
        let plan = self
            .retry
            .take()
            .ok_or_else(|| CliError::Stream("no full transcript to fall back to".into()))?;
        tracing::info!("CLI lost the resumed conversation; retrying with the full transcript");
        let run = start_run(plan.backend, plan.spec, plan.pooled, plan.full).await?;
        publish_input(&self.input_slot, run.input);
        self.inner = run.events;
        self.exit = Some(run.exit);
        self.profile_hash = run.profile_hash;
        self.session_key = None;
        self.resumed = false;
        self.finalised = false;
        Ok(())
    }

    async fn finalise(&mut self, stream_error: Option<CliError>) {
        let exit_result = match self.exit.take() {
            Some(handle) => handle.await,
            None => Ok(Ok(None)),
        };

        let mut cli_error: Option<CliError> = stream_error;
        let mut error: Option<LlmError> = None;
        if cli_error.is_none() {
            match exit_result {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => cli_error = Some(e),
                Err(join) => {
                    error = Some(LlmError::Provider(format!("CLI supervisor failed: {join}")));
                }
            }
        }
        if let Some(e) = cli_error {
            let e = classify_resume_lost(e);
            if matches!(e, CliError::ResumeLost(_))
                && self.resumed
                && !self.emitted
                && self.retry.is_some()
            {
                self.want_retry = true;
                self.finalised = true;
                return;
            }
            error = Some(LlmError::from(e));
        }

        if let Some(sink) = &self.sink
            && let Ok(mut slot) = sink.lock()
        {
            *slot = Some(CliSessionReport {
                key: self.session_key.clone(),
                profile_hash: self.profile_hash.clone(),
            });
        }

        let done_required = self.saw_usage || error.is_none();
        if done_required {
            let usage = if self.saw_usage {
                std::mem::take(&mut self.usage)
            } else {
                Usage::default()
            };
            self.queue.push_back(Ok(StreamEvent::Done(usage)));
        }
        if let Some(e) = error {
            self.queue.push_back(Err(e));
        }
        self.finalised = true;
    }
}

#[async_trait::async_trait]
impl Provider for CliProvider {
    fn name(&self) -> &str {
        self.backend.id()
    }

    fn transport(&self) -> bebok_llm::Transport {
        bebok_llm::Transport::AgenticCli {
            bebok_tools: {
                let caps = self.backend.capabilities();
                caps.mcp && self.spec.bebok_mcp_active_for(caps.permission_hooks)
            },
            native_tools: true,
            mcp_name_prefix: self.backend.mcp_name_prefix(),
        }
    }

    async fn stream(
        &self,
        req: ChatRequest,
    ) -> StreamResult<BoxStream<'static, StreamResult<StreamEvent>>> {
        let caps = self.backend.capabilities();

        let system = if caps.system_prompt && !req.system.trim().is_empty() {
            Some(req.system.clone())
        } else {
            None
        };
        let model_id = cli_model_id(&req.model);
        let model = if model_id.trim().is_empty() {
            None
        } else {
            Some(model_id.to_string())
        };

        let turn = |from: usize, resume_key: Option<String>| CliRequest {
            prompt: crate::transcript::render_prompt(&slice_from(&req, from)),
            blocks: crate::transcript::render_blocks(&slice_from(&req, from)),
            system: system.clone(),
            model: model.clone(),
            cwd: self.cwd.clone(),
            resume_key,
            write: self.spec.allow_write,
            max_turns: self.spec.max_turns,
            timeout: self.spec.timeout(),
            extra_env: self.extra_env.clone(),
        };
        let full = turn(0, None);

        let (first, resumed) = match &self.resume {
            Some(hint) if hint.from_msg < req.messages.len() => {
                let tail = turn(hint.from_msg, Some(hint.key.clone()));
                let pre = runner::preflight(self.backend.as_ref(), &self.spec, &tail)
                    .await
                    .map_err(LlmError::from)?;
                let same_profile = pre.profile_hash.unwrap_or_default() == hint.profile_hash;
                if pre.resume_supported && same_profile {
                    (tail, true)
                } else {
                    (full.clone(), false)
                }
            }
            _ => (full.clone(), false),
        };

        let run = start_run(
            self.backend.clone(),
            self.spec.clone(),
            self.pooled(),
            first,
        )
        .await
        .map_err(LlmError::from)?;

        publish_input(&self.input_slot, run.input.clone());
        let retry = resumed.then(|| RetryPlan {
            backend: self.backend.clone(),
            spec: self.spec.clone(),
            full,
            pooled: self.pooled(),
        });

        let state = RunState {
            inner: run.events,
            exit: Some(run.exit),
            usage: Usage::default(),
            saw_usage: false,
            queue: VecDeque::new(),
            finalised: false,
            resumed,
            emitted: false,
            retry,
            want_retry: false,
            session_key: None,
            profile_hash: run.profile_hash,
            sink: self.sink.clone(),
            input_slot: self.input_slot.clone(),
        };

        let stream = futures::stream::unfold(Some(state), |slot: Option<RunState>| async move {
            let mut st = slot?;

            loop {
                if let Some(item) = st.queue.pop_front() {
                    return Some((item, Some(st)));
                }
                if st.finalised {
                    if st.want_retry {
                        st.want_retry = false;
                        if let Err(e) = st.restart_full().await {
                            st.queue.push_back(Err(LlmError::from(e)));
                            st.finalised = true;
                        }
                        continue;
                    }
                    return None;
                }

                match st.inner.next().await {
                    Some(Ok(ev)) => {
                        if let CliEvent::SessionKey(key) = &ev {
                            st.session_key = Some(key.clone());
                        }
                        if let CliEvent::Usage(u) = ev {
                            merge_usage(&mut st.usage, u);
                            st.saw_usage = true;
                            continue;
                        }
                        if let Some(event) = present(ev) {
                            st.emitted = true;
                            return Some((Ok(event), Some(st)));
                        }
                        continue;
                    }
                    Some(Err(e)) => {
                        st.finalise(Some(e)).await;
                        continue;
                    }
                    None => {
                        st.finalise(None).await;
                        continue;
                    }
                }
            }
        });

        Ok(Box::pin(stream))
    }
}

fn slice_from(req: &ChatRequest, from: usize) -> ChatRequest {
    ChatRequest {
        messages: req.messages[from.min(req.messages.len())..].to_vec(),
        ..req.clone()
    }
}

fn classify_resume_lost(err: CliError) -> CliError {
    let text = match &err {
        CliError::Exit { stderr, .. } => Some(stderr.clone()),
        CliError::RunFailed(message) => Some(message.clone()),
        _ => None,
    };
    match text {
        Some(text) if text.contains(RESUME_LOST_MARKER) => CliError::ResumeLost(text),
        _ => err,
    }
}

/// Build a provider for a `kind: "cli"` spec.
pub fn build_provider(
    spec: &bebok_llm::ProviderSpec,
    project_root: Option<PathBuf>,
) -> Result<Arc<dyn Provider>, String> {
    build_provider_with_env(spec, project_root, Vec::new())
}

/// [`build_provider`] plus the extra environment the child must see this turn
/// (the hook endpoint and its turn-scoped token).
pub fn build_provider_with_env(
    spec: &bebok_llm::ProviderSpec,
    project_root: Option<PathBuf>,
    extra_env: Vec<(String, String)>,
) -> Result<Arc<dyn Provider>, String> {
    build_provider_for_turn(spec, project_root, extra_env, None, None, None, None, None)
}

/// [`build_provider_with_env`] plus the conversation to continue (if any) and
/// the sink that receives the conversation key when the turn ends.
#[allow(clippy::too_many_arguments)]
pub fn build_provider_for_turn(
    spec: &bebok_llm::ProviderSpec,
    project_root: Option<PathBuf>,
    extra_env: Vec<(String, String)>,
    resume: Option<CliResume>,
    sink: Option<CliSessionSink>,
    input_slot: Option<CliInputSlot>,
    allow_write: Option<bool>,
    pool_session: Option<String>,
) -> Result<Arc<dyn Provider>, String> {
    let mut cli_spec = CliSpec::from_extra(&spec.extra).map_err(|e| e.to_string())?;
    let persistent = PersistentOpts::from_extra(&spec.extra);
    if let Some(allow) = allow_write {
        cli_spec.allow_write = allow;
    }

    let backend = crate::backends::backend_for(&cli_spec.backend).ok_or_else(|| {
        let known: Vec<&str> = crate::backends::all_backends()
            .iter()
            .map(|b| b.id())
            .collect();
        format!(
            "{} (known backends: {})",
            CliError::UnknownBackend(cli_spec.backend.clone()),
            known.join(", ")
        )
    })?;

    let root = project_root.ok_or_else(|| {
        format!(
            "provider '{}' is a CLI provider ('{}') but no project root was supplied; \
             the CLI needs a working directory",
            spec.name, cli_spec.backend
        )
    })?;

    Ok(Arc::new(
        CliProvider::new(backend, cli_spec, root)
            .with_extra_env(extra_env)
            .with_resume(resume)
            .with_session_sink(sink)
            .with_input_slot(input_slot)
            .with_persistent(persistent, pool_session),
    ))
}

const LIST_MODELS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Run the backend's own model-listing command ([`CliBackend::models_args`],
/// e.g. `codex debug models`) with `binary` and parse it. Empty when the
pub async fn query_cli_models(backend: &dyn CliBackend, binary: &std::path::Path) -> Vec<String> {
    let Some(args) = backend.models_args() else {
        return Vec::new();
    };
    let Some(out) = runner::capture_stdout(binary, args, LIST_MODELS_TIMEOUT).await else {
        return Vec::new();
    };
    let models = backend.parse_models(&out);
    if models.is_empty() {
        tracing::debug!(
            backend = backend.id(),
            "CLI model listing printed no models"
        );
    }
    models
}

#[cfg(not(target_os = "android"))]
async fn tui_models(backend: &dyn CliBackend, binary: &std::path::Path) -> Option<Vec<String>> {
    let probe = backend.tui_model_probe()?;
    crate::tui_probe::probe_models_cached(binary, &probe).await
}

#[cfg(target_os = "android")]
async fn tui_models(_backend: &dyn CliBackend, _binary: &std::path::Path) -> Option<Vec<String>> {
    None
}

/// Model ids for a CLI provider (the GUI's "check available models" button).
pub async fn list_cli_models(spec: &bebok_llm::ProviderSpec) -> Result<Vec<String>, String> {
    let cli_spec = CliSpec::from_extra(&spec.extra).map_err(|e| e.to_string())?;
    let backend = crate::backends::backend_for(&cli_spec.backend)
        .ok_or_else(|| CliError::UnknownBackend(cli_spec.backend.clone()).to_string())?;

    let binary = runner::resolve_program(backend.as_ref(), &cli_spec).ok();
    if let Some(binary) = &binary {
        let models = query_cli_models(backend.as_ref(), binary).await;
        if !models.is_empty() {
            return Ok(models);
        }
    }

    if let Some(binary) = &binary
        && let Some(models) = tui_models(backend.as_ref(), binary).await
    {
        return Ok(models);
    }

    let local = backend.local_models();
    if !local.is_empty() {
        return Ok(local);
    }

    if spec.models.is_empty() {
        Ok(backend.default_models())
    } else {
        Ok(spec.models.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec_with(extra: serde_json::Value) -> bebok_llm::ProviderSpec {
        let mut spec = bebok_llm::ProviderSpec {
            name: "claude-cli".into(),
            kind: bebok_llm::ProviderKind::Cli,
            ..Default::default()
        };
        if let serde_json::Value::Object(map) = extra {
            spec.extra = map;
        }
        spec
    }

    #[test]
    fn per_turn_allow_write_override_wins_over_config() {
        let base = CliSpec::from_extra(
            serde_json::json!({ "backend": "claude" })
                .as_object()
                .unwrap(),
        )
        .unwrap();
        assert!(!base.allow_write, "writing stays opt-in by default");
        let mut forced_on = base.clone();
        forced_on.allow_write = true;
        assert!(forced_on.allow_write);
        let writing = CliSpec::from_extra(
            serde_json::json!({ "backend": "claude", "allow_write": true })
                .as_object()
                .unwrap(),
        )
        .unwrap();
        assert!(writing.allow_write);
        let mut forced_off = writing.clone();
        forced_off.allow_write = false;
        assert!(!forced_off.allow_write);
        let spec = spec_with(serde_json::json!({ "backend": "claude" }));
        for allow in [None, Some(true), Some(false)] {
            build_provider_for_turn(
                &spec,
                Some("/tmp/project".into()),
                Vec::new(),
                None,
                None,
                None,
                allow,
                None,
            )
            .expect("builds");
        }
    }

    #[test]
    fn usage_is_summed_but_cost_is_taken_from_the_last_report() {
        let mut total = Usage::default();
        merge_usage(
            &mut total,
            Usage {
                input_tokens: 10,
                output_tokens: 5,
                cost: Some(0.01),
                cache_read_input_tokens: Some(3),
                cache_creation_input_tokens: None,
                context_tokens: None,
            },
        );
        merge_usage(
            &mut total,
            Usage {
                input_tokens: 1,
                output_tokens: 2,
                cost: Some(0.02),
                cache_read_input_tokens: Some(4),
                cache_creation_input_tokens: Some(7),
                context_tokens: None,
            },
        );
        assert_eq!(total.input_tokens, 11);
        assert_eq!(total.output_tokens, 7);
        assert_eq!(total.cost, Some(0.02));
        assert_eq!(total.cache_read_input_tokens, Some(7));
        assert_eq!(total.cache_creation_input_tokens, Some(7));
    }

    #[test]
    fn context_size_is_the_latest_snapshot_not_a_sum() {
        let mut total = Usage::default();
        for context in [Some(10_000), Some(25_000), None] {
            merge_usage(
                &mut total,
                Usage {
                    context_tokens: context,
                    ..Usage::default()
                },
            );
        }
        assert_eq!(total.context_tokens, Some(25_000));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn streams_text_tool_activity_and_one_final_done() {
        use crate::backend::{CliCapabilities, CliStreamState};

        struct FakeBackend;

        impl CliBackend for FakeBackend {
            fn id(&self) -> &'static str {
                "fake"
            }
            fn label(&self) -> &'static str {
                "Fake CLI"
            }
            fn capabilities(&self) -> CliCapabilities {
                CliCapabilities::default()
            }
            fn default_models(&self) -> Vec<String> {
                vec!["sonnet".into()]
            }
            fn binary_names(&self) -> &'static [&'static str] {
                &["sh"]
            }
            fn env_override(&self) -> &'static str {
                "BEBOK_FAKE_CLI_BIN"
            }
            fn build_command(
                &self,
                _spec: &CliSpec,
                _req: &CliRequest,
                _probe: &crate::backend::CliProbe,
                _scratch: &mut crate::backend::TurnScratch,
            ) -> Result<(String, Vec<String>), CliError> {
                let jsonl = concat!(
                    r#"{"type":"system","subtype":"init","session_id":"s-1"}"#,
                    "\n",
                    r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hello"}]}}"#,
                    "\n",
                    r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"ls"}}]}}"#,
                    "\n",
                    r#"{"type":"result","subtype":"success","session_id":"s-1","usage":{"input_tokens":7,"output_tokens":3},"total_cost_usd":0.5}"#,
                    "\n",
                );
                Ok((
                    "sh".to_string(),
                    vec![
                        "-c".to_string(),
                        format!("printf '%s' \"{}\"", jsonl.replace('"', "\\\"")),
                    ],
                ))
            }
            fn parse_line(
                &self,
                line: &str,
                st: &mut CliStreamState,
            ) -> Result<Option<CliEvent>, CliError> {
                crate::backends::backend_for("claude")
                    .expect("claude backend")
                    .parse_line(line, st)
            }
        }

        let provider = CliProvider::new(
            Arc::new(FakeBackend),
            CliSpec {
                backend: "fake".into(),
                command: None,
                args: Vec::new(),
                mode: crate::backend::CliMode::Agent,
                allow_write: false,
                timeout_secs: 30,
                max_turns: None,
                profile: Default::default(),
                profile_overrides: None,
                system_prompt_mode: Default::default(),
                bebok_tools: false,
            },
            PathBuf::from("/tmp"),
        );

        let events: Vec<_> = provider
            .stream(ChatRequest {
                model: "fake/sonnet".into(),
                system: String::new(),
                messages: vec![bebok_llm::ChatMessage::user("hi")],
                tools: Vec::new(),
                max_tokens: 128,
                thinking: bebok_llm::Thinking::Off,
                sampling: bebok_llm::Sampling::default(),
            })
            .await
            .expect("streams")
            .collect()
            .await;

        let mut texts = Vec::new();
        let mut dones = 0;
        for ev in &events {
            match ev {
                Ok(StreamEvent::Text(t)) => texts.push(t.clone()),
                Ok(StreamEvent::Done(u)) => {
                    dones += 1;
                    assert_eq!(u.input_tokens, 7);
                    assert_eq!(u.output_tokens, 3);
                    assert_eq!(u.cost, Some(0.5));
                }
                _ => {}
            }
        }
        assert_eq!(texts, vec!["hello".to_string()]);
        assert_eq!(dones, 1, "exactly one Done: {events:?}");
        assert!(
            matches!(events.last(), Some(Ok(StreamEvent::Done(_)))),
            "Done must be last: {events:?}"
        );
    }
}

#[cfg(all(test, unix))]
mod resume_tests {
    use std::sync::Mutex;

    use super::*;
    use crate::backend::{CliCapabilities, CliProbe, CliStreamState, TurnScratch};
    use bebok_llm::ChatMessage;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Lose {
        Never,
        OnResume,
        Always,
    }

    type Calls = Arc<Mutex<Vec<(Option<String>, String)>>>;

    struct RecordingBackend {
        calls: Calls,
        lose: Lose,
    }

    impl CliBackend for RecordingBackend {
        fn id(&self) -> &'static str {
            "fake"
        }
        fn label(&self) -> &'static str {
            "Fake CLI"
        }
        fn capabilities(&self) -> CliCapabilities {
            CliCapabilities {
                resume: true,
                ..CliCapabilities::default()
            }
        }
        fn default_models(&self) -> Vec<String> {
            vec!["sonnet".into()]
        }
        fn binary_names(&self) -> &'static [&'static str] {
            &["sh"]
        }
        fn env_override(&self) -> &'static str {
            "BEBOK_FAKE_CLI_BIN"
        }
        fn resume_flag_available(&self, _probe: &CliProbe) -> bool {
            true
        }
        fn build_command(
            &self,
            _spec: &CliSpec,
            req: &CliRequest,
            _probe: &CliProbe,
            _scratch: &mut TurnScratch,
        ) -> Result<(String, Vec<String>), CliError> {
            self.calls
                .lock()
                .unwrap()
                .push((req.resume_key.clone(), req.prompt.clone()));
            let lost = match self.lose {
                Lose::Never => false,
                Lose::OnResume => req.resume_key.is_some(),
                Lose::Always => true,
            };
            let script = if lost {
                "echo 'No conversation found with session ID: s-old' >&2; exit 1".to_string()
            } else {
                let key = req.resume_key.clone().unwrap_or_else(|| "s-new".into());
                let jsonl = format!(
                    concat!(
                        r#"{{"type":"system","subtype":"init","session_id":"{k}"}}"#,
                        "\n",
                        r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"reply"}}]}}}}"#,
                        "\n",
                        r#"{{"type":"result","subtype":"success","session_id":"{k}","usage":{{"input_tokens":1,"output_tokens":1}}}}"#,
                        "\n",
                    ),
                    k = key
                );
                format!("printf '%s' \"{}\"", jsonl.replace('"', "\\\""))
            };
            Ok(("sh".to_string(), vec!["-c".to_string(), script]))
        }
        fn parse_line(
            &self,
            line: &str,
            st: &mut CliStreamState,
        ) -> Result<Option<CliEvent>, CliError> {
            crate::backends::backend_for("claude")
                .expect("claude backend")
                .parse_line(line, st)
        }
    }

    fn spec() -> CliSpec {
        CliSpec {
            backend: "fake".into(),
            command: None,
            args: Vec::new(),
            mode: crate::backend::CliMode::Agent,
            allow_write: false,
            timeout_secs: 30,
            max_turns: None,
            profile: Default::default(),
            profile_overrides: None,
            system_prompt_mode: Default::default(),
            bebok_tools: false,
        }
    }

    fn assistant(text: &str) -> ChatMessage {
        ChatMessage {
            role: bebok_llm::ChatRole::Assistant,
            content: text.into(),
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            content_parts: Vec::new(),
        }
    }

    fn request(messages: Vec<ChatMessage>) -> ChatRequest {
        ChatRequest {
            model: "fake/sonnet".into(),
            system: String::new(),
            messages,
            tools: Vec::new(),
            max_tokens: 128,
            thinking: bebok_llm::Thinking::Off,
            sampling: bebok_llm::Sampling::default(),
        }
    }

    async fn run(
        provider: &CliProvider,
        messages: Vec<ChatMessage>,
    ) -> Vec<StreamResult<StreamEvent>> {
        provider
            .stream(request(messages))
            .await
            .expect("streams")
            .collect()
            .await
    }

    fn assert_one_final_done(events: &[StreamResult<StreamEvent>]) {
        let dones = events
            .iter()
            .filter(|e| matches!(e, Ok(StreamEvent::Done(_))))
            .count();
        assert_eq!(dones, 1, "exactly one Done: {events:?}");
        assert!(
            matches!(events.last(), Some(Ok(StreamEvent::Done(_)))),
            "Done must be last"
        );
    }

    fn provider(calls: &Calls, lose: Lose, sink: &CliSessionSink) -> CliProvider {
        CliProvider::new(
            Arc::new(RecordingBackend {
                calls: calls.clone(),
                lose,
            }),
            spec(),
            PathBuf::from("/tmp"),
        )
        .with_session_sink(Some(sink.clone()))
    }

    fn resume(from_msg: usize, profile_hash: &str) -> Option<CliResume> {
        Some(CliResume {
            key: "s-new".into(),
            from_msg,
            profile_hash: profile_hash.into(),
        })
    }

    #[tokio::test]
    async fn second_turn_sends_only_the_new_messages() {
        let calls = Calls::default();
        let sink = CliSessionSink::default();

        let first = provider(&calls, Lose::Never, &sink);
        let events = run(&first, vec![ChatMessage::user("one")]).await;
        assert_one_final_done(&events);
        let report = sink.lock().unwrap().take().expect("turn reported");
        assert_eq!(report.key.as_deref(), Some("s-new"));

        let second = provider(&calls, Lose::Never, &sink).with_resume(resume(2, ""));
        let events = run(
            &second,
            vec![
                ChatMessage::user("one"),
                assistant("reply"),
                ChatMessage::user("two"),
            ],
        )
        .await;
        assert_one_final_done(&events);

        let recorded = calls.lock().unwrap().clone();
        assert_eq!(recorded.len(), 2, "one call per turn: {recorded:?}");
        assert_eq!(recorded[1].0.as_deref(), Some("s-new"), "resumes the key");
        assert!(
            recorded[1].1.contains("two"),
            "new message sent: {recorded:?}"
        );
        assert!(
            !recorded[1].1.contains("one") && !recorded[1].1.contains("reply"),
            "earlier messages not re-sent: {recorded:?}"
        );
    }

    #[tokio::test]
    async fn a_changed_profile_starts_over_with_the_full_transcript() {
        let calls = Calls::default();
        let sink = CliSessionSink::default();
        let stale = provider(&calls, Lose::Never, &sink).with_resume(resume(2, "old-profile"));
        let events = run(
            &stale,
            vec![
                ChatMessage::user("one"),
                assistant("reply"),
                ChatMessage::user("two"),
            ],
        )
        .await;
        assert_one_final_done(&events);

        let recorded = calls.lock().unwrap().clone();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, None, "no --resume after a profile change");
        assert!(recorded[0].1.contains("one") && recorded[0].1.contains("two"));
    }

    #[tokio::test]
    async fn a_lost_conversation_is_retried_once_with_the_full_transcript() {
        let calls = Calls::default();
        let sink = CliSessionSink::default();
        let first = provider(&calls, Lose::OnResume, &sink);
        run(&first, vec![ChatMessage::user("one")]).await;

        let second = provider(&calls, Lose::OnResume, &sink).with_resume(resume(2, ""));
        let events = run(
            &second,
            vec![
                ChatMessage::user("one"),
                assistant("reply"),
                ChatMessage::user("two"),
            ],
        )
        .await;
        assert_one_final_done(&events);
        assert!(
            events.iter().all(|e| e.is_ok()),
            "the retry hides the lost conversation: {events:?}"
        );

        let recorded = calls.lock().unwrap().clone();
        assert_eq!(recorded.len(), 3, "{recorded:?}");
        assert_eq!(recorded[1].0.as_deref(), Some("s-new"));
        assert_eq!(recorded[2].0, None, "retry drops the key");
        assert!(recorded[2].1.contains("one") && recorded[2].1.contains("two"));
        let report = sink.lock().unwrap().take().expect("turn reported");
        assert_eq!(report.key.as_deref(), Some("s-new"));
    }

    #[tokio::test]
    async fn a_second_lost_conversation_is_reported_not_retried_again() {
        let calls = Calls::default();
        let sink = CliSessionSink::default();
        let second = provider(&calls, Lose::Always, &sink).with_resume(resume(2, ""));
        let events = run(
            &second,
            vec![
                ChatMessage::user("one"),
                assistant("reply"),
                ChatMessage::user("two"),
            ],
        )
        .await;

        let recorded = calls.lock().unwrap().clone();
        assert_eq!(
            recorded.len(),
            2,
            "resumed attempt + one retry: {recorded:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Err(LlmError::Provider(m)) if m.contains("no longer has"))),
            "error surfaces: {events:?}"
        );
    }
}
