//! LLM provider abstraction and clients.
//!
//! [`Provider`] is the streaming interface the agent loop consumes; each
//! provider parses its own SSE format (there is no shared event format).

mod anthropic;
mod cache_policy;
mod cost;
mod model_catalog;
mod openai;
mod openai_responses;
mod protocols;
mod provider;
mod providers;
mod spec;
mod wire;

pub use anthropic::{ANTHROPIC_MESSAGES_URL, AnthropicProvider, to_anthropic_messages};
pub use cache_policy::{CachePolicy, MIN_CACHE_PREFIX_BYTES};
pub use cost::{Pricing, compute_cost, pricing_for};
pub use model_catalog::{ModelCapabilities, ModelCatalog, ModelPricing};
pub use openai::{
    OpenAiProvider, openai_body, openai_stream, parse_openai_sse, to_openai_messages,
};
pub use openai_responses::{parse_responses_sse, responses_body, responses_stream};
pub use protocols::{AnthropicMessagesAdapter, OpenAiChatAdapter};
pub use provider::{
    AdapterConfig, ChatMessage, ChatRequest, ChatRole, ContentPart, ExternalSource, LlmError,
    Provider, ProviderAdapter, ProviderErrorKind, Sampling, StreamEvent, StreamResult, Thinking,
    ToolCall, ToolDef, ToolResult, Transport, Usage, adapter_for, build_provider, classify_http,
    is_opencode_free_tier_denial, retry_after_from_headers,
};
pub use providers::adapter_config;
pub use providers::copilot::{
    AUTHORIZE_URL, COPILOT_SCOPE, DEFAULT_DEVICE_CLIENT_ID, DevicePoll, DeviceStart, authorize_url,
    device_poll_once, device_start, exchange_code,
};
pub use providers::openrouter_batch::{
    BatchCounts, BatchJob, BatchRequest, BatchRequestBody, BatchResponse, BatchResult, BatchStatus,
    BatchUsage, get_batch, submit_batch,
};
pub use spec::{
    ProviderAuth, ProviderExtraField, ProviderFieldType, ProviderKind, ProviderSpec,
    ProviderUiSpec, builtin_provider_specs, find_provider_spec, is_batch_model, list_models,
    provider_catalog, provider_ui_spec, resolve_api_key, resolve_provider_specs,
};
pub use wire::{Protocol, map_content_part, map_image_parts, map_tool, map_tools};
