//! Stream Codex agent messages from a private read-only thread. Host actions still
//! pass through Code: One grants and reviews; no provider shell or MCP is enabled.
use super::{
    account,
    rpc::{Error, Rpc},
};
use code_one_protocol::response_usage::ResponseUsage;
use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

#[derive(Debug)]
pub enum ChatError {
    Cancelled,
    Unavailable(String),
}
impl From<Error> for ChatError {
    fn from(value: Error) -> Self {
        match value {
            Error::Cancelled => Self::Cancelled,
            Error::Failed(message) => Self::Unavailable(message),
        }
    }
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Result<Self, Error> {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        loop {
            let id = SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("code-one-chat-{}-{id}", std::process::id()));
            let builder = &mut fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err("Cannot create a private Codex working folder.".into()),
            }
        }
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

mod turn;

struct ChatThread {
    rpc: Rpc,
    id: String,
    model: Option<String>,
    _scratch: Scratch,
}
impl ChatThread {
    fn start(
        model: Option<&str>,
        policy: Option<&str>,
        cancel: &AtomicBool,
    ) -> Result<Self, Error> {
        let mut rpc = Rpc::connect(cancel)?;
        account(&mut rpc, cancel)?;
        let scratch = Scratch::new()?;
        // Turn streaming does not have sample's disableMcp flag. Disable every configured
        // server in this private thread, without changing the user's shared client config.
        let settings = rpc.call("config/read", json!({}), cancel)?;
        let mut config = json!({"web_search":"disabled", "features.shell_tool":false,
            "features.plugins":false, "features.apps":false, "features.hooks":false,
            "features.code_mode":false, "features.memories":false, "features.view_image":false,
            "features.request_permissions":false, "agents.enabled":false,
            "project_doc_max_bytes":0, "tools.update_plan.enabled":false,
            "tools.experimental_request_user_input.enabled":false});
        if let Some(servers) = settings["config"]["mcp_servers"].as_object() {
            // A nested table preserves literal server names. Quoted dotted keys are
            // interpreted literally by app-server and create an invalid new server.
            config["mcp_servers"] = serde_json::Value::Object(
                servers
                    .keys()
                    .map(|name| (name.clone(), json!({"enabled":false})))
                    .collect(),
            );
        }
        let created = rpc.call("thread/start", json!({
            "ephemeral":true, "sandbox":"read-only", "environments":[],
            "approvalPolicy":"never", "cwd":scratch.0, "runtimeWorkspaceRoots":[],
            "selectedCapabilityRoots":[], "dynamicTools":[], "modelProvider":"openai",
            "model":model, "allowProviderModelFallback":false,
            "baseInstructions":format!("{}\nDo not call provider-native tools. Use only Code: One's JSON action bridge. Return assistant text for all replies.", super::instructions::message(policy)),
            "config":config
        }), cancel)?;
        let id = created["thread"]["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Codex did not return a chat thread.")?
            .into();
        Ok(Self {
            rpc,
            id,
            model: super::receipt::model(&created["model"]),
            _scratch: scratch,
        })
    }
}
// thread/sample limits its prompt field to 4,000 UTF-8 bytes. Put larger
// conversations in the private thread as user content before asking for a reply.
#[cfg(test)]
fn sample_input<'a>(
    prompt: &'a str,
    pictures: &[code_one_protocol::images::Picture],
) -> (&'a str, Vec<serde_json::Value>) {
    let mut content = Vec::new();
    let instruction = if prompt.len() > 4000 {
        content.push(json!({"type":"input_text","text":prompt}));
        "Respond to the preceding user message."
    } else {
        prompt
    };
    content.extend(
        pictures
            .iter()
            .map(|p| json!({"type":"input_image","image_url":p.url()})),
    );
    (instruction, content)
}

// Provider errors may include account information and request bodies. Show only
// recognized causes and a numeric diagnostic for other errors.
fn sample_error(error: &serde_json::Value) -> Error {
    let message = error["message"].as_str().unwrap_or("").to_ascii_lowercase();
    if message.contains("at capacity") {
        "Codex is at capacity. Retry in a moment or choose another model.".into()
    } else if message.contains("429") || message.contains("rate_limit") {
        "Codex reached a usage or rate limit. Check Settings → Usage before retrying.".into()
    } else if message.contains("context_length_exceeded") || message.contains("context window") {
        "This conversation exceeds the model’s context window. Choose a model with a larger window or shorten the input.".into()
    } else {
        Error::Failed(format!(
            "Codex could not generate a reply (RPC {}). Retry or choose another model.",
            error["code"].as_i64().unwrap_or_default()
        ))
    }
}
/// Stream the actual agent-message deltas, without synthesizing a typing animation.
pub fn stream(
    prompt: &str,
    model: Option<&str>,
    cancel: &AtomicBool,
    on_text: impl FnMut(&str),
) -> Result<(), ChatError> {
    stream_bound(
        super::Input {
            text: prompt,
            pictures: &[],
            policy: None,
            reasoning_effort: None,
        },
        model,
        cancel,
        |_| Ok(()),
        on_text,
    )
    .map(|_| ())
}

pub(super) fn stream_bound(
    input: super::Input<'_>,
    model: Option<&str>,
    cancel: &AtomicBool,
    bind: impl FnOnce(Option<String>) -> Result<(), String>,
    on_text: impl FnMut(&str),
) -> Result<ResponseUsage, ChatError> {
    if input.text.trim().is_empty()
        || input.text.len() > code_one_protocol::pastes::MAX_PROVIDER_BYTES
    {
        return Err(ChatError::Unavailable(
            "Send between 1 byte and 2 MiB of conversation text.".into(),
        ));
    }
    if cancel.load(Ordering::Acquire) {
        return Err(ChatError::Cancelled);
    }
    let mut thread = ChatThread::start(model, input.policy, cancel)?;
    thread
        .reply(input, cancel, bind, on_text)
        .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sample_prompt_limit_counts_bytes_and_preserves_the_entire_user_message() {
        let mut prompt = "é".repeat(2000);
        assert_eq!(sample_input(&prompt, &[]), (prompt.as_str(), vec![]));
        prompt.push('!');
        let (instruction, content) = sample_input(&prompt, &[]);
        assert!(instruction.len() <= 4000);
        assert_eq!(content, [json!({"type":"input_text","text":prompt})]);
    }
}
