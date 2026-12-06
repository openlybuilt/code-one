//! Codex sampling returns text; Code: One dispatches host tool proposals from that text.
//! Provider-native tools stay disabled so they cannot bypass host grants and reviews.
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
    time::{Duration, Instant},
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

struct SampleThread {
    rpc: Rpc,
    id: String,
    model: Option<String>,
    _scratch: Scratch,
}
impl SampleThread {
    fn start(
        model: Option<&str>,
        policy: Option<&str>,
        cancel: &AtomicBool,
    ) -> Result<Self, Error> {
        let mut rpc = Rpc::connect(cancel)?;
        account(&mut rpc, cancel)?;

        let scratch = Scratch::new()?;
        let params = json!({
            "ephemeral":false, "sandbox":"read-only", "environments":[],
            "approvalPolicy":"never", "cwd":scratch.0, "runtimeWorkspaceRoots":[],
            "selectedCapabilityRoots":[], "dynamicTools":[], "modelProvider":"openai",
            "model":model, "allowProviderModelFallback":false,
            "baseInstructions":super::instructions::message(policy),
            "config":{"web_search":"disabled", "features.shell_tool":false,
                "features.plugins":false, "features.apps":false, "features.hooks":false,
                "features.code_mode":false, "features.memories":false,
                "agents.enabled":false, "project_doc_max_bytes":0,
                "tools.update_plan.enabled":false,
                "tools.experimental_request_user_input.enabled":false}
        });
        // Capture the allocated ID even when cancellation races creation, so it is deleted.
        let created = rpc.call("thread/start", params, &AtomicBool::new(false))?;
        let id = created["thread"]["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Codex did not return a sampling thread.")?
            .into();
        Ok(Self {
            rpc,
            id,
            model: super::receipt::model(&created["model"]),
            _scratch: scratch,
        })
    }

    fn seed(&mut self, cancel: &AtomicBool) -> Result<String, Error> {
        // A zero-timeout shell turn records the seed without invoking the model.
        // This is a fixed command. No user content, model output or path is interpolated.
        self.rpc.call(
            "thread/shellCommand",
            json!({"threadId":self.id,"command":":","timeoutMs":0}),
            cancel,
        )?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let message = self.rpc.call(
                "thread/read",
                json!({"threadId":self.id,"includeTurns":true}),
                cancel,
            );
            if let Ok(reply) = message
                && let Some(turn) = reply["thread"]["turns"].as_array().and_then(|t| t.last())
                && matches!(
                    turn["status"].as_str(),
                    Some("completed" | "failed" | "interrupted")
                )
                && let Some(id) = turn["id"].as_str()
            {
                return Ok(id.to_owned());
            }
            if cancel.load(Ordering::Acquire) {
                return Err(Error::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err("Codex could not prepare a response.".into());
            }
            std::thread::sleep(Duration::from_millis(75));
        }
    }

    fn sample(
        &mut self,
        (prompt, pictures): (&str, &[code_one_protocol::images::Picture]),
        cancel: &AtomicBool,
        bind: impl FnOnce(Option<String>) -> Result<(), String>,
    ) -> Result<(String, ResponseUsage), Error> {
        let turn = self.seed(cancel)?;
        let owner = account(&mut self.rpc, cancel)?;
        let user = owner["userId"]
            .as_str()
            .or(owner["email"].as_str())
            .filter(|s| !s.is_empty());
        let workspace = owner["workspaceId"].as_str().filter(|s| !s.is_empty());
        let scope = user
            .zip(workspace)
            .map(|(u, w)| super::scope(&["codex", u, w]));
        bind(scope).map_err(Error::Failed)?;
        let (instruction, content) = sample_input(prompt, pictures);
        if !content.is_empty() {
            self.rpc.call("thread/inject_items",json!({"threadId":self.id,"items":[{"type":"message","role":"user","content":content}]}),cancel)?;
        }
        let deadline = Instant::now() + Duration::from_secs(180);
        let mut previous: Option<ResponseUsage> = None;
        for attempt in 0..2 {
            let instruction = if attempt == 0 {
                instruction
            } else {
                // The previous fork may have attempted a native tool: sampling discards
                // those calls. Ask once more through the host's text-only action bridge.
                "Respond to the preceding user message with assistant text. The previous sample returned no usable text and executed no tools. Do not use native tools, including planning or clarification tools. If an action is needed, output only the code_one_proposal JSON described by the host policy. Otherwise answer in text using the supplied current editor snapshot. If context is missing, ask the user in text."
            };
            let id = self.rpc.start(
                "thread/sample",
                json!({"threadId":self.id,"expectedTurnId":turn,"prompt":instruction,
                    "disableMcp":true,"interruptOnCancel":true}),
            )?;
            loop {
                let reply = match self.rpc.next(deadline, cancel) {
                    Ok(reply) => reply,
                    Err(reason) => {
                        let _ = self
                            .rpc
                            .start("thread/sample/cancel", json!({"requestId":id}));
                        return Err(reason);
                    }
                };
                if reply["id"].as_u64() != Some(id) {
                    continue;
                }
                if reply.get("error").is_some() {
                    return Err(sample_error(&reply["error"]));
                }
                let mut usage = super::receipt::sample(&reply["result"]);
                usage.model = self.model.clone();
                usage.context = self
                    .rpc
                    .context_window
                    .as_ref()
                    .filter(|(thread, _)| thread == &self.id)
                    .map(|(_, n)| super::ContextLimit::Window(*n))
                    .or_else(|| super::catalog_context("codex", None, self.model.as_deref()?));
                if let Some(text) = reply["result"]["text"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                {
                    if let Some(previous) = previous {
                        let sum = |a: Option<u64>, b: Option<u64>| a?.checked_add(b?);
                        usage.input = sum(previous.input, usage.input);
                        usage.output = sum(previous.output, usage.output);
                        usage.cached_input = sum(previous.cached_input, usage.cached_input);
                        usage.reasoning = sum(previous.reasoning, usage.reasoning);
                        usage.total = sum(previous.total, usage.total);
                        // Combined attempt usage is not one model context measurement.
                        usage.context = None;
                    }
                    return Ok((text.to_owned(), usage));
                }
                if attempt == 0 {
                    previous = Some(usage);
                    // Short prompts lived only in the discarded fork. Preserve them for
                    // recovery; long prompts and images were already injected above.
                    if prompt.len() <= 4000 {
                        self.rpc.call("thread/inject_items",json!({"threadId":self.id,"items":[{"type":"message","role":"user","content":[{"type":"input_text","text":prompt}]}]}),cancel)?;
                    }
                }
                break;
            }
        }
        Err("Codex returned an empty response twice. Retry reply or choose another model.".into())
    }
}
// thread/sample limits its prompt field to 4,000 UTF-8 bytes. Put larger
// conversations in the private thread as user content before asking for a reply.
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
impl Drop for SampleThread {
    fn drop(&mut self) {
        let _ = self.rpc.call(
            "thread/delete",
            json!({"threadId":self.id}),
            &AtomicBool::new(false),
        );
    }
}

/// `prompt` may include conversation history assembled by the caller. Codex sampling
/// delivers one completed answer rather than token deltas. Cancellation emits no text.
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
    mut on_text: impl FnMut(&str),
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
    let mut thread = SampleThread::start(model, input.policy, cancel)?;
    let (reply, usage) = thread.sample((input.text, input.pictures), cancel, bind)?;
    if cancel.load(Ordering::Acquire) {
        return Err(ChatError::Cancelled);
    }
    on_text(&reply);
    Ok(usage)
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
