//! Queries against the configured model endpoint (an OpenAI-compatible
//! `/models` listing) for the models it serves and the metadata ostad can put
//! to use, like a model's maximum input context.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// One model the endpoint advertises. `context_window` is None when the
/// listing does not report one for this model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub context_window: Option<i64>,
}

/// Transitional: the setup wizard still looks up one model's context window
/// and treats every failure as "unknown". Drop it once the wizard reads the
/// listing from `list_models` itself.
pub fn max_input_tokens(base_url: &str, api_key: &str, model: &str) -> Option<i64> {
    list_models(base_url, api_key)
        .ok()?
        .into_iter()
        .find(|m| m.id == model)
        .and_then(|m| m.context_window)
}

/// Fetch the endpoint's model listing. Errors name the base URL and what
/// went wrong, because the model picker shows them to the user verbatim.
pub fn list_models(base_url: &str, api_key: &str) -> Result<Vec<ModelInfo>> {
    let body = match fetch_models(base_url, api_key) {
        Ok(body) => body,
        Err(ureq::Error::StatusCode(code)) => bail!("endpoint {base_url} returned HTTP {code}"),
        Err(err) => bail!("could not reach {base_url}: {err}"),
    };
    parse_models(&body).with_context(|| format!("could not parse the model listing at {base_url}"))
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

/// Turn a `/models`-style JSON body into a model list. Entries without a
/// string `id` are skipped; a missing or non-array `data` is an error, an
/// empty `data` array is a valid empty listing. LiteLLM adds
/// `max_input_tokens`/`max_tokens` to the standard listing; plain
/// OpenAI-compatible servers usually omit them.
pub(crate) fn parse_models(body: &str) -> Result<Vec<ModelInfo>> {
    let parsed: Value = serde_json::from_str(body).context("the response is not valid JSON")?;
    let data = parsed
        .get("data")
        .and_then(Value::as_array)
        .context("the response has no `data` array")?;
    Ok(data
        .iter()
        .filter_map(|entry| {
            let id = entry.get("id")?.as_str()?;
            Some(ModelInfo {
                id: id.to_string(),
                context_window: entry
                    .get("max_input_tokens")
                    .or_else(|| entry.get("max_tokens"))
                    .and_then(Value::as_i64),
            })
        })
        .collect())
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
        assert_eq!(parse_models(body).unwrap(), vec![
            ModelInfo { id: "other".into(), context_window: None },
            ModelInfo { id: "Qwen4-35B-A3B-oQ8e-mtp".into(), context_window: Some(1048576) },
        ]);
    }

    #[test]
    fn falls_back_to_max_tokens() {
        assert_eq!(
            parse_models(r#"{"data":[{"id":"m","max_tokens":202752}]}"#).unwrap(),
            vec![ModelInfo { id: "m".into(), context_window: Some(202752) }]
        );
    }

    #[test]
    fn skips_entries_without_id() {
        assert_eq!(parse_models(r#"{"data":[{"object":"model"}]}"#).unwrap(), vec![]);
    }

    #[test]
    fn bad_json_or_shape_is_an_error() {
        assert!(parse_models("not json").is_err());
        assert!(parse_models("{}").is_err());
        assert!(parse_models(r#"{"data":{}}"#).is_err());
    }

    #[test]
    fn empty_listing_is_ok_and_empty() {
        assert_eq!(parse_models(r#"{"data":[]}"#).unwrap(), vec![]);
    }

    #[test]
    fn unreachable_endpoint_is_a_fast_clear_error() {
        let err = list_models("http://127.0.0.1:1", "k").unwrap_err().to_string();
        assert!(err.contains("127.0.0.1:1"), "{err}");
    }

    #[test]
    fn wrapper_still_swallows_failures() {
        // Nothing listens on port 1; the transitional wrapper must still
        // report None rather than panic or surface the error.
        assert_eq!(max_input_tokens("http://127.0.0.1:1", "k", "m"), None);
    }
}
