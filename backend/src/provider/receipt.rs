//! Extract only reported measurements and bounded public model identifiers from provider frames.
use code_one_protocol::response_usage::ResponseUsage;
use serde_json::Value;

pub(super) fn model(value: &Value) -> Option<String> {
    let s = value.as_str()?;
    (!s.is_empty()
        && s.len() <= 256
        && !s.contains("://")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._/-:+".contains(&b)))
    .then(|| s.to_owned())
}

#[cfg(test)]
pub(super) fn sample(result: &Value) -> ResponseUsage {
    let input = result["inputTokens"].as_u64();
    let output = result["outputTokens"].as_u64();
    ResponseUsage {
        input,
        output,
        reasoning: result["reasoningOutputTokens"].as_u64(),
        cached_input: result["cachedInputTokens"].as_u64(),
        total: sum(input, output),
        ..Default::default()
    }
}
fn sum(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    a?.checked_add(b?)
}

pub(super) fn observe(id: &str, data: &Value, r: &mut ResponseUsage) {
    let mut reported = model(&data["model"]);
    match id {
        "ollama" if data["done"] == true => {
            r.input = data["prompt_eval_count"].as_u64();
            r.output = data["eval_count"].as_u64();
            r.cached_input = data["prompt_eval_cached_count"].as_u64();
            r.total = sum(r.input, r.output);
        }
        "google" => {
            reported = model(&data["modelVersion"]);
            if let Some(u) = data.get("usageMetadata") {
                r.input = u["promptTokenCount"].as_u64();
                r.total = u["totalTokenCount"].as_u64();
                r.cached_input = u["cachedContentTokenCount"].as_u64();
                r.reasoning = u["thoughtsTokenCount"].as_u64();
                r.output = u["candidatesTokenCount"]
                    .as_u64()
                    .and_then(|n| n.checked_add(u["thoughtsTokenCount"].as_u64().unwrap_or(0)));
            }
        }
        "anthropic" => {
            if data["type"] == "message_start" {
                reported = model(&data["message"]["model"]);
                let u = &data["message"]["usage"];
                r.cache_write = u["cache_creation_input_tokens"].as_u64();
                r.cached_input = u["cache_read_input_tokens"].as_u64();
                r.input = u["input_tokens"]
                    .as_u64()
                    .and_then(|n| {
                        n.checked_add(u["cache_creation_input_tokens"].as_u64().unwrap_or(0))
                    })
                    .and_then(|n| n.checked_add(r.cached_input.unwrap_or(0)));
            }
            if data["type"] == "message_delta"
                && let Some(n) = data["usage"]["output_tokens"].as_u64()
            {
                r.output = Some(n);
                r.total = sum(r.input, r.output);
            }
        }
        "openai-api" if data["type"] == "response.completed" => {
            let response = &data["response"];
            reported = model(&response["model"]);
            let u = &response["usage"];
            r.input = u["input_tokens"].as_u64();
            r.output = u["output_tokens"].as_u64();
            r.total = u["total_tokens"].as_u64();
            r.reasoning = u["output_tokens_details"]["reasoning_tokens"].as_u64();
            r.cached_input = u["input_tokens_details"]["cached_tokens"].as_u64();
        }
        "xai" if data["usage"].is_object() => {
            let u = &data["usage"];
            r.input = u["prompt_tokens"].as_u64();
            r.output = u["completion_tokens"].as_u64();
            r.total = u["total_tokens"].as_u64();
            r.reasoning = u["completion_tokens_details"]["reasoning_tokens"].as_u64();
            r.cached_input = u["prompt_tokens_details"]["cached_tokens"].as_u64();
            r.usd_ticks = u["cost_in_usd_ticks"].as_u64();
        }
        _ => {}
    }
    if reported.is_some() {
        r.model = reported;
    }
}
