//! Text providers use the local Codex login. Credentials stay with the installed client.
mod chat;
mod instructions;
mod receipt;
pub use chat::{ChatError, stream};
use code_one_protocol::response_usage::{ContextLimit, ResponseUsage};
mod rpc;
pub(crate) use rpc::executable as sandbox_executable;

use rpc::{Error, Rpc};
use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;

#[derive(Debug, serde::Serialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    #[serde(rename = "default")]
    pub is_default: bool,
    pub context: Option<ContextLimit>,
    #[serde(rename = "reasoningEfforts", skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
}

#[derive(Debug)]
pub struct ProviderInfo {
    pub plan: Option<String>,
    pub models: Vec<ModelInfo>,
}

fn message(error: Error) -> String {
    match error {
        Error::Failed(reason) => reason,
        Error::Cancelled => "Request cancelled.".into(),
    }
}

fn account(rpc: &mut Rpc, cancel: &AtomicBool) -> Result<Value, Error> {
    let reply = rpc.call("account/read", json!({"refreshToken":false}), cancel)?;
    let account = &reply["account"];
    if account["type"] != "chatgpt" {
        return Err("Sign in to ChatGPT in your local Codex client to use this provider.".into());
    }
    let mut identity = account.clone();
    identity["userId"] = reply["userId"].clone();
    identity["workspaceId"] = reply["workspaceRouting"]["chatgptAccountId"].clone();
    Ok(identity)
}

/// Read-only probe of the existing login and its selectable provider models.
pub fn probe() -> Result<ProviderInfo, String> {
    let cancel = AtomicBool::new(false);
    let mut rpc = Rpc::connect(&cancel).map_err(message)?;
    let account = account(&mut rpc, &cancel).map_err(message)?;
    catalog(&mut rpc, &account, &cancel)
}

fn catalog(rpc: &mut Rpc, account: &Value, cancel: &AtomicBool) -> Result<ProviderInfo, String> {
    let windows = read_codex_windows();
    let mut cursor = Value::Null;
    let mut models = Vec::new();
    let mut pages = 0;
    loop {
        pages += 1;
        if pages > 32 {
            return Err("Codex returned too many model pages.".into());
        }
        let page = rpc
            .call(
                "model/list",
                json!({"modelProvider":"openai","includeHidden":false,"cursor":cursor,"limit":100}),
                cancel,
            )
            .map_err(message)?;
        let rows = page["data"]
            .as_array()
            .ok_or("Codex returned an invalid model catalog.")?;
        for row in rows {
            let Some(id) = row["model"].as_str().or(row["id"].as_str()) else {
                continue;
            };
            if id.is_empty() || row["hidden"] == true {
                continue;
            }
            models.push(ModelInfo {
                id: id.into(),
                name: row["displayName"].as_str().unwrap_or(id).into(),
                context: row["contextWindow"]
                    .as_u64()
                    .or_else(|| windows.get(id).copied())
                    .filter(|n| *n > 0)
                    .map(ContextLimit::Window),
                is_default: row["isDefault"].as_bool().unwrap_or(false),
                reasoning_efforts: row["supportedReasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|effort| effort["effort"].as_str().map(str::to_owned))
                    .collect(),
            });
        }
        let next = &page["nextCursor"];
        if next.is_null() {
            break;
        }
        if !next.is_string() || next == &cursor || models.len() > 2048 {
            return Err("Codex returned an invalid catalog cursor.".into());
        }
        cursor = next.clone();
    }
    if models.is_empty() {
        return Err("Codex reports no available OpenAI chat models.".into());
    }
    Ok(ProviderInfo {
        plan: account["planType"].as_str().map(str::to_owned),
        models,
    })
}

// Some Codex versions expose window sizes only in the local catalog behind model/list.
fn read_codex_windows() -> std::collections::HashMap<String, u64> {
    let home = std::env::var_os("CODEX_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::home_dir().map(|h| h.join(".codex")));
    let load = || {
        use std::io::Read;
        let file = std::fs::File::open(home?.join("models_cache.json")).ok()?;
        let data: Value = serde_json::from_reader(file.take(16 * 1024 * 1024)).ok()?;
        Some(
            data["models"]
                .as_array()?
                .iter()
                .filter_map(|m| {
                    Some((
                        m["slug"].as_str()?.to_owned(),
                        m["context_window"].as_u64()?,
                    ))
                })
                .collect(),
        )
    };
    load().unwrap_or_default()
}

mod usage;
pub use usage::{Usage, UsageWindow, usage};

/// The account must remain the same over the catalog and plan reads. Account
/// identity is compared inside the process and is never serialized to the UI.
pub fn dashboard() -> Result<(ProviderInfo, Result<Usage, String>), String> {
    let cancel = AtomicBool::new(false);
    let mut rpc = Rpc::connect(&cancel).map_err(message)?;
    let before = account(&mut rpc, &cancel).map_err(message)?;
    let info = catalog(&mut rpc, &before, &cancel)?;
    let usage = usage::read(&mut rpc, &before, &cancel, true);
    let after = account(&mut rpc, &cancel).map_err(message)?;
    if before != after {
        return Err("The local Codex account changed. Refresh Usage.".into());
    }
    Ok((info, usage))
}

mod reset;
pub(crate) use reset::{change, controls};
pub(crate) mod connections;
pub fn catalog_context(id: &str, host: Option<&str>, model: &str) -> Option<ContextLimit> {
    connections::context(id, host, model).or_else(|| {
        if id != "codex" {
            return None;
        }
        static WINDOWS: std::sync::OnceLock<std::collections::HashMap<String, u64>> =
            std::sync::OnceLock::new();
        WINDOWS
            .get_or_init(read_codex_windows)
            .get(model)
            .copied()
            .filter(|n| *n > 0)
            .map(ContextLimit::Window)
    })
}
pub mod direct;

/// Policy comes from the run's verified mode and folder grants, not conversation text.
pub struct Input<'a> {
    pub text: &'a str,
    pub pictures: &'a [code_one_protocol::images::Picture],
    pub policy: Option<&'a str>,
    pub reasoning_effort: Option<&'a str>,
}

/// Route a saved model and bind self-hosted requests to the origin the user selected.
pub fn stream_selected(
    provider: &str,
    model: Option<&str>,
    host: Option<&str>,
    prompt: &str,
    cancel: &std::sync::atomic::AtomicBool,
    collect: impl FnMut(&str),
) -> Result<(), ChatError> {
    stream_bound(provider, model, host, prompt, cancel, |_| Ok(()), collect)
}

/// The callback receives only an opaque, process-local account fingerprint. It runs
/// on the same connection that submits the prompt. Returning an error stops delivery.
pub fn stream_bound(
    provider: &str,
    model: Option<&str>,
    host: Option<&str>,
    prompt: &str,
    cancel: &AtomicBool,
    bind: impl FnOnce(Option<String>) -> Result<(), String>,
    collect: impl FnMut(&str),
) -> Result<(), ChatError> {
    stream_metered(
        provider,
        model,
        host,
        Input {
            text: prompt,
            pictures: &[],
            policy: None,
            reasoning_effort: None,
        },
        cancel,
        bind,
        collect,
    )
    .map(|_| ())
}

pub fn stream_metered(
    provider: &str,
    model: Option<&str>,
    host: Option<&str>,
    input: Input<'_>,
    cancel: &AtomicBool,
    bind: impl FnOnce(Option<String>) -> Result<(), String>,
    collect: impl FnMut(&str),
) -> Result<ResponseUsage, ChatError> {
    if provider == "codex" {
        return chat::stream_bound(input, model, cancel, bind, collect);
    }
    let model = model.ok_or_else(|| ChatError::Unavailable("Select a model".into()))?;
    if provider == "ollama" && host.is_none() {
        return Err(ChatError::Unavailable("Select an Ollama server".into()));
    }
    direct::stream_bound(host, provider, input, model, cancel, bind, collect)
}

fn scope(fields: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    static SALT: std::sync::OnceLock<uuid::Uuid> = std::sync::OnceLock::new();
    let mut digest = Sha256::new();
    digest.update(SALT.get_or_init(uuid::Uuid::new_v4).as_bytes());
    for value in fields {
        digest.update((value.len() as u64).to_be_bytes());
        digest.update(value.as_bytes());
    }
    format!("{:x}", digest.finalize())
}
