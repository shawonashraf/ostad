//! Best-effort queries against the configured model endpoint (an
//! OpenAI-compatible `/models` listing) for metadata ostad can put to use,
//! like the model's maximum input context.

use std::time::Duration;

use serde_json::Value;

/// Look up the model's maximum input context on the endpoint. Returns None
/// on any problem — unreachable endpoint, model not listed, limit not
/// reported — so callers can treat detection as an optional convenience.
pub fn max_input_tokens(base_url: &str, api_key: &str, model: &str) -> Option<i64> {
    let body = fetch_models(base_url, api_key).ok()?;
    parse_max_input_tokens(&body, model)
}

/// OpenAI client convention: `{base}/models` when the URL already carries a
/// `/v1` prefix, `{base}/v1/models` otherwise.
fn models_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    if base.ends_with("/v1") {
        format!("{base}/models")
    } else {
        format!("{base}/v1/models")
    }
}

fn fetch_models(base_url: &str, api_key: &str) -> Result<String, ureq::Error> {
    let agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(2)))
        .timeout_global(Some(Duration::from_secs(4)))
        .build()
        .new_agent();
    let url = models_url(base_url);
    let auth = format!("Bearer {api_key}");
    let mut resp = agent.get(url).header("Authorization", &auth).call()?;
    resp.body_mut().read_to_string()
}

/// Pull `max_input_tokens` (or `max_tokens`) for `model` out of a
/// `/models`-style JSON response. LiteLLM adds these fields to the standard
/// listing; plain OpenAI-compatible servers usually omit them.
fn parse_max_input_tokens(body: &str, model: &str) -> Option<i64> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    let entry = parsed.get("data")?.as_array()?.iter().find(|m| {
        m.get("id").and_then(Value::as_str) == Some(model)
    })?;
    entry
        .get("max_input_tokens")
        .or_else(|| entry.get("max_tokens"))
        .and_then(Value::as_i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_url_follows_openai_convention() {
        assert_eq!(
            models_url("http://h:2023/litellm"),
            "http://h:2023/litellm/v1/models"
        );
        assert_eq!(
            models_url("http://h:2023/litellm/v1"),
            "http://h:2023/litellm/v1/models"
        );
        assert_eq!(
            models_url("http://h:2023/litellm/v1/"),
            "http://h:2023/litellm/v1/models"
        );
    }

    #[test]
    fn parses_litellm_listing() {
        let body = r#"{"data":[
            {"id":"other","object":"model"},
            {"id":"Qwen4-35B-A3B-oQ8e-mtp","object":"model",
             "max_input_tokens":1048576,"max_output_tokens":1048576}]}"#;
        assert_eq!(
            parse_max_input_tokens(body, "Qwen4-35B-A3B-oQ8e-mtp"),
            Some(1048576)
        );
        assert_eq!(parse_max_input_tokens(body, "absent"), None);
    }

    #[test]
    fn falls_back_to_max_tokens() {
        let body = r#"{"data":[{"id":"m","max_tokens":202752}]}"#;
        assert_eq!(parse_max_input_tokens(body, "m"), Some(202752));
    }

    #[test]
    fn bad_or_bare_responses_are_none() {
        assert_eq!(parse_max_input_tokens("not json", "m"), None);
        assert_eq!(parse_max_input_tokens(r#"{"data":[]}"#, "m"), None);
        assert_eq!(parse_max_input_tokens(r#"{"data":[{"id":"m"}]}"#, "m"), None);
        assert_eq!(parse_max_input_tokens("{}", "m"), None);
    }

    #[test]
    fn unreachable_endpoint_is_none_and_quick() {
        // Nothing listens on port 1; the call must fail fast, not panic.
        assert_eq!(max_input_tokens("http://127.0.0.1:1", "k", "m"), None);
    }
}
