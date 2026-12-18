//! Queries against the configured model endpoint (an OpenAI-compatible
//! `/models` listing) for the models it serves and the metadata ostad can put
//! to use, like a model's maximum input context.

use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde_json::Value;

/// One model the endpoint advertises. `context_window` is None when the
/// listing does not report one for this model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub context_window: Option<i64>,
}

/// Upper bound for a `/models` response body. A listing costs a few bytes
/// per model, so 1 MiB is far beyond any real endpoint; the cap keeps a
/// broken or hostile server from streaming an unbounded body into memory.
const MAX_LISTING_BYTES: u64 = 1024 * 1024;

/// Fetch the endpoint's model listing. Errors name the base URL and what
/// went wrong, because the model picker and the setup wizard show them to
/// the user verbatim.
pub fn list_models(base_url: &str, api_key: &str) -> Result<Vec<ModelInfo>> {
    let body = fetch_models(base_url, api_key)?;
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

fn fetch_models(base_url: &str, api_key: &str) -> Result<String> {
    let agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .new_agent();
    let url = models_url(base_url);
    let auth = format!("Bearer {api_key}");
    let mut resp = agent
        .get(url)
        .header("Authorization", &auth)
        .call()
        .map_err(|err| match err {
            ureq::Error::StatusCode(code) => anyhow!("endpoint {base_url} returned HTTP {code}"),
            err => anyhow!("could not reach {base_url}: {err}"),
        })?;
    resp.body_mut()
        .with_config()
        .limit(MAX_LISTING_BYTES)
        .read_to_string()
        .with_context(|| format!("could not read the model listing from {base_url}"))
}

/// Turn a `/models`-style JSON body into a model list. Entries without a
/// string `id` are skipped; a missing or non-array `data` is an error, an
/// empty `data` array is a valid empty listing. LiteLLM reports
/// `max_input_tokens` (prompt limit) and `max_output_tokens` (completion
/// limit); the legacy `max_tokens` field is ambiguous and is not used as a
/// context window.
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
                context_window: entry.get("max_input_tokens").and_then(Value::as_i64),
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
    fn max_tokens_is_not_a_context_window() {
        // LiteLLM's legacy `max_tokens` can mean the output cap; treating it
        // as the input context would hand codex a too-small window.
        assert_eq!(
            parse_models(r#"{"data":[{"id":"m","max_tokens":202752}]}"#).unwrap(),
            vec![ModelInfo { id: "m".into(), context_window: None }]
        );
        assert_eq!(
            parse_models(r#"{"data":[{"id":"m","max_output_tokens":202752}]}"#).unwrap(),
            vec![ModelInfo { id: "m".into(), context_window: None }]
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

    /// Serve one HTTP response on a loopback socket and return its base URL.
    /// Loopback only: the suite never touches an external network.
    fn serve_once(status: &str, body: Vec<u8>) -> String {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let status = status.to_string();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            // The client may stop reading at the body limit and hang up.
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        });
        format!("http://{addr}")
    }

    #[test]
    fn http_status_is_named_in_the_error() {
        let base = serve_once("401 Unauthorized", b"{}".to_vec());
        let err = list_models(&base, "k").unwrap_err().to_string();
        assert!(err.contains("returned HTTP 401"), "{err}");
        assert!(err.contains(&base), "{err}");
    }

    #[test]
    fn oversized_listing_is_rejected() {
        let base = serve_once("200 OK", vec![b' '; (MAX_LISTING_BYTES + 1) as usize]);
        let err = format!("{:#}", list_models(&base, "k").unwrap_err());
        assert!(err.contains("could not read the model listing"), "{err}");
        assert!(err.contains(&base), "{err}");
    }
}
