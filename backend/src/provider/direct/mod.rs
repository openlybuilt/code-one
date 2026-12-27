//! Tool-free HTTP inference. Hosted providers use only their official fixed origins.
mod connection;
mod stream;
use super::{ChatError, ModelInfo};
use code_one_protocol::response_usage::ResponseUsage;
pub use connection::{choice, forget_key, save_key, set_choice, set_host, statuses};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

fn agent(timeout_secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .build()
        .into()
}
fn failure(e: ureq::Error) -> String {
    match e {
        ureq::Error::StatusCode(401 | 403) => {
            "The provider rejected the credential or denied access.".into()
        }
        ureq::Error::StatusCode(429) => {
            "Provider rate limit reached. Check the platform's usage dashboard.".into()
        }
        ureq::Error::StatusCode(code) => format!("The provider returned HTTP {code}."),
        _ => "Could not reach the provider. Check the address, network and service.".into(),
    }
}
fn headers(id: &str, key: Option<&str>) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if id == "anthropic" {
        out.push(("anthropic-version", "2023-06-01".into()));
    }
    if let Some(key) = key {
        out.push(match id {
            "anthropic" => ("x-api-key", key.into()),
            "google" => ("x-goog-api-key", key.into()),
            _ => ("authorization", format!("Bearer {key}")),
        });
    }
    out
}
fn text_model(id: &str, name: &str, row: &Value) -> bool {
    match id {
        "google" => {
            row["supportedGenerationMethods"]
                .as_array()
                .is_some_and(|methods| methods.iter().any(|v| *v == "generateContent"))
                && name.starts_with("gemini")
        }
        "anthropic" => name.starts_with("claude"),
        "xai" => name.starts_with("grok") && !name.contains("imagine"),
        "openai-api" => {
            (name.starts_with("gpt-")
                || name.starts_with("chatgpt-")
                || name.starts_with("o1")
                || name.starts_with("o3")
                || name.starts_with("o4"))
                && ![
                    "audio",
                    "realtime",
                    "image",
                    "transcribe",
                    "tts",
                    "embedding",
                    "video",
                    "computer-use",
                    "codex",
                ]
                .iter()
                .any(|s| name.contains(s))
        }
        _ => true,
    }
}
fn ollama_windows(host: &str) -> Value {
    agent(1)
        .get(format!("{host}/api/ps"))
        .call()
        .ok()
        .and_then(|mut r| {
            r.body_mut()
                .with_config()
                .limit(1024 * 1024)
                .read_json()
                .ok()
        })
        .unwrap_or(Value::Null)
}
fn loaded_window(models: &Value, model: &str) -> Option<super::ContextLimit> {
    let loaded = models["models"].as_array()?.iter().find(|m| {
        m["name"] == model
            || m["model"] == model
            || m["name"].as_str().and_then(|s| s.strip_suffix(":latest")) == Some(model)
    })?;
    loaded["context_length"]
        .as_u64()
        .filter(|n| *n > 0)
        .map(super::ContextLimit::Window)
}
pub fn models(id: &str) -> Result<Vec<ModelInfo>, String> {
    let host = connection::host(id)?;
    let key = connection::key(id, &host)?;
    let agent = agent(12);
    let path = match id {
        "ollama" => "/api/tags",
        "google" => "/v1beta/models",
        "anthropic" | "xai" | "openai-api" => "/v1/models",
        _ => return Err("Unknown provider.".into()),
    };
    let loaded = if id == "ollama" {
        ollama_windows(&host)
    } else {
        Value::Null
    };
    let mut cursor = None::<String>;
    let mut models = Vec::new();
    for _ in 0..32 {
        let mut request = agent.get(format!("{host}{path}"));
        for (k, v) in headers(id, key.as_deref()) {
            request = request.header(k, v);
        }
        if let Some(token) = &cursor {
            request = request.query(
                if id == "google" {
                    "pageToken"
                } else {
                    "after_id"
                },
                token,
            );
        }
        if id == "google" {
            request = request.query("pageSize", "100");
        } else if id == "anthropic" {
            request = request.query("limit", "100");
        }
        let mut response = request.call().map_err(failure)?;
        let page: Value = response
            .body_mut()
            .with_config()
            .limit(4 * 1024 * 1024)
            .read_json()
            .map_err(failure)?;
        let rows = page[if matches!(id, "ollama" | "google") {
            "models"
        } else {
            "data"
        }]
        .as_array()
        .ok_or("Invalid provider model catalog.")?;
        for row in rows {
            let Some(raw) = row["id"]
                .as_str()
                .or(row["name"].as_str())
                .or(row["model"].as_str())
            else {
                continue;
            };
            let name = raw.strip_prefix("models/").unwrap_or(raw);
            if !name.is_empty()
                && text_model(id, name, row)
                && !models.iter().any(|m: &ModelInfo| m.id == name)
            {
                models.push(ModelInfo {
                    id: name.into(),
                    name: row["displayName"]
                        .as_str()
                        .or(row["display_name"].as_str())
                        .unwrap_or(name)
                        .into(),
                    is_default: false,
                    context: match id {
                        "ollama" => loaded_window(&loaded, name),
                        "google" | "anthropic" => row[if id == "google" {
                            "inputTokenLimit"
                        } else {
                            "max_input_tokens"
                        }]
                        .as_u64()
                        .filter(|n| *n > 0)
                        .map(super::ContextLimit::Input),
                        _ => row["context_window"]
                            .as_u64()
                            .filter(|n| *n > 0)
                            .map(super::ContextLimit::Window),
                    },
                    reasoning_efforts: Vec::new(),
                });
            }
        }
        let next = if id == "google" {
            page["nextPageToken"].as_str()
        } else if id == "anthropic" && page["has_more"] == true {
            page["last_id"].as_str()
        } else {
            None
        };
        let Some(next) = next.filter(|s| !s.is_empty()) else {
            return Ok(models);
        };
        if cursor.as_deref() == Some(next) {
            return Err("The provider returned a repeated model page.".into());
        }
        cursor = Some(next.into());
    }
    Err("The provider catalog exceeded its page limit.".into())
}
pub fn stream(
    id: &str,
    prompt: &str,
    model: &str,
    cancel: &AtomicBool,
    on_delta: impl FnMut(&str),
) -> Result<(), ChatError> {
    let host = connection::host(id).map_err(ChatError::Unavailable)?;
    stream_at(&host, id, prompt, model, cancel, on_delta)
}

/// Binds an explicit model/host selection to this request.
pub fn stream_at(
    expected_host: &str,
    id: &str,
    prompt: &str,
    model: &str,
    cancel: &AtomicBool,
    on_delta: impl FnMut(&str),
) -> Result<(), ChatError> {
    stream_bound(
        Some(expected_host),
        id,
        super::Input {
            text: prompt,
            pictures: &[],
            policy: None,
            reasoning_effort: None,
        },
        model,
        cancel,
        |_| Ok(()),
        on_delta,
    )
    .map(|_| ())
}

pub(super) fn stream_bound(
    expected_host: Option<&str>,
    id: &str,
    input: super::Input<'_>,
    model: &str,
    cancel: &AtomicBool,
    bind: impl FnOnce(Option<String>) -> Result<(), String>,
    mut on_delta: impl FnMut(&str),
) -> Result<ResponseUsage, ChatError> {
    let super::Input {
        text: prompt,
        pictures,
        policy,
        reasoning_effort,
    } = input;
    if prompt.trim().is_empty()
        || prompt.len() > code_one_protocol::pastes::MAX_PROVIDER_BYTES
        || model.is_empty()
        || model.len() > 256
        || model.chars().any(char::is_control)
    {
        return Err(ChatError::Unavailable(
            "Invalid provider model or conversation size.".into(),
        ));
    }
    if cancel.load(Ordering::Acquire) {
        return Err(ChatError::Cancelled);
    }
    let host = connection::host(id).map_err(ChatError::Unavailable)?;
    if expected_host.is_some_and(|expected| expected != host) {
        return Err(ChatError::Unavailable(
            "The selected provider host changed. Select the model again.".into(),
        ));
    }
    let key = connection::key(id, &host).map_err(ChatError::Unavailable)?;
    bind(Some(super::scope(&[
        id,
        &host,
        key.as_deref().unwrap_or(""),
    ])))
    .map_err(ChatError::Unavailable)?;
    let (path, mut body) = match id {
        "ollama" => (
            "/api/chat".into(),
            json!({"model":model,"stream":true,"messages":[{"role":"user","content":prompt}]}),
        ),
        "anthropic" => (
            "/v1/messages".into(),
            json!({"model":model,"max_tokens":4096,"stream":true,"messages":[{"role":"user","content":prompt}]}),
        ),
        "google"
            if model
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) =>
        {
            (
                format!("/v1beta/models/{model}:streamGenerateContent?alt=sse"),
                json!({"contents":[{"role":"user","parts":[{"text":prompt}]}]}),
            )
        }
        "openai-api" => (
            "/v1/responses".into(),
            json!({"model":model,"input":prompt,"stream":true,"tools":[],"store":false}),
        ),
        "xai" => (
            "/v1/chat/completions".into(),
            json!({"model":model,"stream_options":{"include_usage":true},"stream":true,"messages":[{"role":"user","content":prompt}]}),
        ),
        _ => {
            return Err(ChatError::Unavailable(
                "Unsupported provider or model.".into(),
            ));
        }
    };
    apply_reasoning_effort(&mut body, id, reasoning_effort);
    if !pictures.is_empty() {
        add_pictures(&mut body, id, prompt, pictures);
    }
    super::instructions::direct(&mut body, id, policy);
    enum Frame {
        Text(String),
        End(ResponseUsage),
    }
    let (tx, rx) = mpsc::sync_channel(16);
    let stopped = Arc::new(AtomicBool::new(false));
    let worker_stop = stopped.clone();
    let run_host = host.clone();
    let provider = id;
    let id = id.to_owned();
    std::thread::Builder::new()
        .name("provider-text-response".into())
        .spawn(move || {
            let result = (|| {
                let mut request = agent(180).post(format!("{host}{path}"));
                for (k, v) in headers(&id, key.as_deref()) {
                    request = request.header(k, v);
                }
                let response = request.send_json(body).map_err(failure)?;
                stream::read(&id, response.into_body().into_reader(), &worker_stop, |s| {
                    tx.send(Ok(Frame::Text(s))).is_ok()
                })
            })();
            let _ = tx.send(result.map(Frame::End));
        })
        .map_err(|_| ChatError::Unavailable("Cannot start provider connection.".into()))?;
    loop {
        if cancel.load(Ordering::Acquire) {
            stopped.store(true, Ordering::Release);
            return Err(ChatError::Cancelled);
        }
        match rx.recv_timeout(Duration::from_millis(60)) {
            Ok(Ok(Frame::Text(delta))) => on_delta(&delta),
            Ok(Ok(Frame::End(mut usage))) => {
                usage.context = if provider == "ollama" {
                    let loaded = ollama_windows(&run_host);
                    usage
                        .model
                        .as_deref()
                        .and_then(|name| loaded_window(&loaded, name))
                        .or_else(|| loaded_window(&loaded, model))
                } else {
                    super::catalog_context(provider, Some(&run_host), model)
                };
                return Ok(usage);
            }
            Ok(Err(reason)) => return Err(ChatError::Unavailable(reason)),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => {
                return Err(ChatError::Unavailable(
                    "Provider response interrupted.".into(),
                ));
            }
        }
    }
}

fn apply_reasoning_effort(body: &mut serde_json::Value, provider: &str, effort: Option<&str>) {
    if provider == "openai-api"
        && let Some(effort) = effort
    {
        body["reasoning"] = json!({"effort":effort});
    }
}

fn add_pictures(
    body: &mut serde_json::Value,
    id: &str,
    prompt: &str,
    pictures: &[code_one_protocol::images::Picture],
) {
    let parts = |first, images: Vec<_>| std::iter::once(first).chain(images).collect::<Vec<_>>();
    let content=match id{
        "ollama"=>{body["messages"][0]["images"]=json!(pictures.iter().map(|p|&p.data).collect::<Vec<_>>());return;}
        "google"=>{body["contents"][0]["parts"]=json!(parts(json!({"text":prompt}),pictures.iter().map(|p|json!({"inlineData":{"mimeType":p.mime,"data":p.data}})).collect()));return;}
        "openai-api"=>{body["input"]=json!([{"role":"user","content":parts(json!({"type":"input_text","text":prompt}),pictures.iter().map(|p|json!({"type":"input_image","image_url":p.url()})).collect())}]);return;}
        "anthropic"=>pictures.iter().map(|p|json!({"type":"image","source":{"type":"base64","media_type":p.mime,"data":p.data}})).collect(),
        "xai"=>pictures.iter().map(|p|json!({"type":"image_url","image_url":{"url":p.url()}})).collect(),
        _=>unreachable!("validated direct provider"),
    };
    body["messages"][0]["content"] = json!(parts(json!({"type":"text","text":prompt}), content));
}

#[cfg(test)]
mod image_requests {
    use super::*;
    #[test]
    fn vision_blocks_preserve_binary_data_for_each_wire_format() {
        let picture = code_one_protocol::images::Picture {
            id: "demo".into(),
            name: "photo.png".into(),
            mime: "image/png".into(),
            data: "YQ==".into(),
        };
        for (id, pointer) in [
            ("ollama", "/messages/0/images/0"),
            ("anthropic", "/messages/0/content/1/source/data"),
            ("google", "/contents/0/parts/1/inlineData/data"),
            ("openai-api", "/input/0/content/1/image_url"),
            ("xai", "/messages/0/content/1/image_url/url"),
        ] {
            let mut body = json!({"messages":[{"role":"user","content":"one"}],"contents":[{"role":"user","parts":[]}]});
            add_pictures(&mut body, id, "one", std::slice::from_ref(&picture));
            let payload = body.pointer(pointer).and_then(|v| v.as_str()).unwrap();
            assert_eq!(
                payload,
                if matches!(id, "xai" | "openai-api") {
                    "data:image/png;base64,YQ=="
                } else {
                    "YQ=="
                }
            );
        }
    }
}

#[cfg(test)]
mod reasoning_requests {
    use super::*;

    #[test]
    fn openai_responses_request_receives_selected_reasoning_effort() {
        let mut body = json!({"model":"gpt-6.3-astra","input":"hello"});
        apply_reasoning_effort(&mut body, "openai-api", Some("high"));
        assert_eq!(body["reasoning"]["effort"], "high");
    }

    #[test]
    fn other_provider_requests_keep_their_native_reasoning_defaults() {
        let mut body = json!({"model":"claude","messages":[]});
        apply_reasoning_effort(&mut body, "anthropic", Some("high"));
        assert!(body.get("reasoning").is_none());
    }
}
