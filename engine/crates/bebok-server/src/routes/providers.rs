//! Provider catalog route.
//!
//! `GET /providers/catalog` serves the machine-readable descriptor of every
//! built-in provider (`ProviderUiSpec`): what it is called, which protocol and
//! credential style it uses, which environment variable holds its key, its
//! default base URL and its provider-specific extra fields. The Settings ->
//! Providers screen renders its form from this instead of hard-coding one flat
//! `kind/endpoint/api_key` row per provider — in particular it can hide the
//! API-key field entirely when `auth` is `none` (Ollama).
//!
//! The catalog is static (no directory/session context, no credentials): it
//! describes the *shape* of a provider's configuration, never its values.

use axum::Json;

/// `GET /providers/catalog` -> `{ "providers": [ProviderUiSpec, ...] }`.
///
/// Each entry: `{id, label, kind, auth, envVar, baseUrlDefault, extraFields[]}`.
pub async fn provider_catalog() -> Json<serde_json::Value> {
    let providers = bebok_llm::provider_catalog();
    Json(serde_json::json!({ "providers": providers }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The payload must never leak credentials: it is a form descriptor.
    #[tokio::test]
    async fn catalog_endpoint_carries_no_secrets() {
        let Json(body) = provider_catalog().await;
        let raw = body.to_string();
        assert!(!raw.contains("api_key"));
        assert!(!raw.contains("apiKey"));
    }
}
