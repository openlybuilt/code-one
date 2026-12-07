//! Consume a turn in notification order, including deltas that precede its RPC reply.
use super::*;
use std::time::{Duration, Instant};

impl ChatThread {
    pub(super) fn reply(
        &mut self,
        input: super::super::Input<'_>,
        cancel: &AtomicBool,
        bind: impl FnOnce(Option<String>) -> Result<(), String>,
        mut on_text: impl FnMut(&str),
    ) -> Result<ResponseUsage, Error> {
        let owner = account(&mut self.rpc, cancel)?;
        let user = owner["userId"]
            .as_str()
            .or(owner["email"].as_str())
            .filter(|s| !s.is_empty());
        let workspace = owner["workspaceId"].as_str().filter(|s| !s.is_empty());
        bind(
            user.zip(workspace)
                .map(|(u, w)| super::super::scope(&["codex", u, w])),
        )
        .map_err(Error::Failed)?;
        let mut content = vec![json!({"type":"text","text":input.text})];
        content.extend(
            input
                .pictures
                .iter()
                .map(|p| json!({"type":"image","url":p.url()})),
        );
        let request = self
            .rpc
            .start("turn/start", json!({"threadId":self.id,"input":content}))?;
        let deadline = Instant::now() + Duration::from_secs(300);
        let mut turn: Option<String> = None;
        let mut receipt = ResponseUsage {
            model: self.model.clone(),
            ..Default::default()
        };
        let mut pending = String::new();
        let mut delivered = false;
        let mut flushed = Instant::now();
        let mut items = std::collections::HashMap::<String, String>::new();
        loop {
            let flush_at = if pending.is_empty() {
                deadline
            } else {
                deadline.min(flushed + Duration::from_millis(16))
            };
            let next = self.rpc.next_until(flush_at, cancel).and_then(|frame| {
                if frame.is_none() && Instant::now() >= deadline {
                    Err("Local Codex did not respond in time.".into())
                } else {
                    Ok(frame)
                }
            });
            let frame = match next {
                Ok(Some(frame)) => frame,
                Ok(None) => {
                    on_text(&pending);
                    pending.clear();
                    delivered = true;
                    flushed = Instant::now();
                    continue;
                }
                Err(reason) => {
                    if let Some(turn) = &turn {
                        let _ = self
                            .rpc
                            .start("turn/interrupt", json!({"threadId":self.id,"turnId":turn}));
                    }
                    return Err(reason);
                }
            };
            if frame["id"].as_u64() == Some(request) {
                if frame.get("error").is_some() {
                    return Err(sample_error(&frame["error"]));
                }
                turn = frame["result"]["turn"]["id"].as_str().map(str::to_owned);
                continue;
            }
            let params = &frame["params"];
            if params["threadId"] != self.id {
                continue;
            }
            if let (Some(expected), Some(actual)) = (&turn, params["turnId"].as_str())
                && expected != actual
            {
                continue;
            }
            match frame["method"].as_str() {
                Some("turn/started") => {
                    turn = params["turn"]["id"].as_str().map(str::to_owned);
                }
                Some("item/agentMessage/delta") => {
                    if let (Some(id), Some(delta)) =
                        (params["itemId"].as_str(), params["delta"].as_str())
                    {
                        if !items.contains_key(id) && !items.is_empty() {
                            pending.push_str("\n\n");
                        }
                        items.entry(id.into()).or_default().push_str(delta);
                        pending.push_str(delta);
                        if !delivered || flushed.elapsed() >= Duration::from_millis(16) {
                            on_text(&pending);
                            pending.clear();
                            delivered = true;
                            flushed = Instant::now();
                        }
                    }
                }
                Some("item/completed") if params["item"]["type"] == "agentMessage" => {
                    // Some clients deliver a completed item without delta notifications.
                    let item = &params["item"];
                    if let (Some(id), Some(text)) = (item["id"].as_str(), item["text"].as_str())
                        && !items.contains_key(id)
                    {
                        if !items.is_empty() {
                            pending.push_str("\n\n");
                        }
                        items.insert(id.into(), text.into());
                        pending.push_str(text);
                    }
                }
                Some("thread/tokenUsage/updated") => {
                    let u = &params["tokenUsage"]["last"];
                    receipt.input = u["inputTokens"].as_u64();
                    receipt.output = u["outputTokens"].as_u64();
                    receipt.cached_input = u["cachedInputTokens"].as_u64();
                    receipt.reasoning = u["reasoningOutputTokens"].as_u64();
                    receipt.total = u["totalTokens"].as_u64();
                    receipt.context = params["tokenUsage"]["modelContextWindow"]
                        .as_u64()
                        .filter(|n| *n > 0)
                        .map(super::super::ContextLimit::Window);
                }
                Some("turn/completed") => {
                    let result = &params["turn"];
                    if result["status"] == "interrupted" {
                        return Err(Error::Cancelled);
                    }
                    if result["status"] != "completed" {
                        return Err(sample_error(&result["error"]));
                    }
                    if cancel.load(Ordering::Acquire) {
                        return Err(Error::Cancelled);
                    }
                    if !pending.is_empty() {
                        on_text(&pending);
                        delivered = true;
                    }
                    if !delivered || items.values().all(|text| text.trim().is_empty()) {
                        return Err("Codex returned no text for this request. Retry reply or choose another model.".into());
                    }
                    receipt.context = receipt.context.or_else(|| {
                        super::super::catalog_context("codex", None, self.model.as_deref()?)
                    });
                    return Ok(receipt);
                }
                _ => {}
            }
        }
    }
}
