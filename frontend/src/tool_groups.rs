//! Collapse contiguous tool receipts without changing transcript storage or order.
use crate::{Workspace, appearance::kit};
use code_one_protocol::tasks::Message;
use rune::{El, ScrollSpec, col, icon, row, text, tok};
use rune_kit::{ScrollBar, ScrollBarStyle};
use rune_theme_opencode::icons as glyph;
use std::collections::{BTreeMap, BTreeSet};

type Key = (String, i64);
#[derive(Default)]
pub(crate) struct State {
    groups: BTreeSet<Key>,
    outputs: BTreeSet<Key>,
    replies: BTreeMap<Key, String>,
}
fn toggle(set: &mut BTreeSet<Key>, key: Key) {
    if !set.remove(&key) {
        if set.len() >= 512 {
            set.clear();
        }
        set.insert(key);
    }
}
#[derive(Clone, Copy)]
pub(crate) enum Row {
    Message(usize),
    Tools { start: usize, end: usize },
    Live,
}
pub(crate) fn rows(messages: &[Message]) -> Vec<Row> {
    let is_activity = |message: &Message| matches!(message.role.as_str(), "tool" | "progress");
    let mut rows = vec![];
    let mut at = 0;
    while at < messages.len() {
        if !is_activity(&messages[at]) {
            rows.push(Row::Message(at));
            at += 1;
            continue;
        }
        let start = at;
        while at < messages.len() && is_activity(&messages[at]) {
            at += 1;
        }
        rows.push(Row::Tools { start, end: at });
    }
    rows
}
fn key(task: &str, message: &Message, index: usize) -> Key {
    (task.into(), message.sequence.unwrap_or(-1 - index as i64))
}
pub(crate) fn row_key(s: &Workspace, row: Row) -> String {
    let Some(task) = &s.current else {
        return String::new();
    };
    let (index, kind) = match row {
        Row::Message(i) => {
            if let Some(reply) =
                s.tool_groups
                    .replies
                    .get(&key(&task.task.id, &task.messages[i], i))
            {
                return reply.clone();
            }
            (i, "message")
        }
        Row::Tools { start, .. } => (start, "actions"),
        Row::Live => {
            return s
                .run
                .as_ref()
                .map_or_else(String::new, |r| format!("reply-{}", r.id));
        }
    };
    let id = task
        .messages
        .get(index)
        .and_then(|m| m.sequence)
        .unwrap_or(-1 - index as i64);
    format!("{kind}-{id}")
}

/// Preserve the live row's identity after saving, including when the next turn starts.
pub(crate) fn remember_reply(s: &mut Workspace) {
    let Some(task) = &s.current else { return };
    let Some(run) = &s.run else { return };
    let Some(message) = task.messages.last() else {
        return;
    };
    if run.task != task.task.id
        || task.latest_run.as_deref() != Some(run.id.as_str())
        || message.sequence.is_none()
        || message.role != "assistant"
        || message.text != run.text
    {
        return;
    }
    let id = key(&task.task.id, message, task.messages.len() - 1);
    if s.tool_groups.replies.contains_key(&id) {
        return;
    }
    if s.tool_groups.replies.len() >= 512 {
        s.tool_groups.replies.pop_first();
    }
    s.tool_groups
        .replies
        .insert(id, format!("reply-{}", run.id));
}

/// Keep the live row mounted until its saved message arrives, without showing it on older pages.
pub(crate) fn live(s: &Workspace) -> bool {
    let Some(task) = &s.current else { return false };
    let Some(run) = &s.run else { return false };
    run.task == task.task.id
        && task.newer.is_none()
        && (s.running() || !run.text.is_empty())
        && !(task.latest_run.as_deref() == Some(run.id.as_str())
            && task
                .messages
                .last()
                .is_some_and(|m| m.role == "assistant" && m.text == run.text))
}
fn receipt(message: &Message) -> (&str, &str) {
    message
        .text
        .lines()
        .next()
        .unwrap_or("")
        .split_once(" · ")
        .unwrap_or(("tool", "recorded"))
}
fn summary(messages: &[Message]) -> (String, usize, usize) {
    let mut counts = [0usize; 11];
    let (mut failed, mut refused) = (0, 0);
    for message in messages {
        if message.role != "tool" {
            continue;
        }
        let (name, status) = receipt(message);
        counts[match name {
            "read_file" | "inspect_path" => 0,
            "edit_file" => 1,
            "run_command" => 2,
            "read_plan" => 3,
            "write_plan" => 4,
            "save_skill" => 5,
            "git_read" => 6,
            "web_search" => 7,
            "fetch_url" => 8,
            "github_read" => 9,
            _ => 10,
        }] += 1;
        failed += usize::from(status == "failed");
        refused += usize::from(status == "refused");
    }
    let labels = [
        "file read",
        "file edit",
        "command",
        "plan read",
        "plan save",
        "skill save",
        "Git inspection",
        "web search",
        "webpage read",
        "GitHub read",
        "tool call",
    ];
    let label = counts
        .into_iter()
        .zip(labels)
        .filter(|(n, _)| *n > 0)
        .map(|(n, noun)| format!("{n} {noun}{}", if n == 1 { "" } else { "s" }))
        .collect::<Vec<_>>()
        .join(" · ");
    (label, failed, refused)
}
fn disclosure(label: &str, id: &str, open: bool) -> El {
    let k = kit();
    row()
        .key(id)
        .role("button")
        .label(label)
        .expanded(open)
        .focusable(true)
        .press_on_return()
        .w_full()
        .min_w(0.)
        .gap(7.)
        .center_y()
        .py(6.)
        .px(4.)
        .radius(5.)
        .hover(k.c.hover)
        .focus_ring(1., -1., k.c.border_focus)
        .child(
            icon(
                if open {
                    &glyph::CHEVRON_DOWN
                } else {
                    &glyph::CHEVRON_RIGHT
                },
                12.,
            )
            .color(k.c.icon_muted),
        )
}
pub(crate) fn view(s: &Workspace, start: usize, end: usize) -> El {
    let Some(task) = &s.current else {
        return col();
    };
    let Some(messages) = task.messages.get(start..end).filter(|m| !m.is_empty()) else {
        return col();
    };
    let k = kit();
    let group = key(&task.task.id, &messages[0], start);
    let found = (start..end).any(|i| s.transcript_find.range_for_row(i).is_some());
    let open = found || s.tool_groups.groups.contains(&group);
    let progress = messages
        .iter()
        .rev()
        .find(|message| message.role == "progress")
        .map(|message| message.text.as_str());
    let action_count = messages
        .iter()
        .filter(|message| message.role == "tool")
        .count();
    let (mut label, failed, refused) = summary(messages);
    if end == task.messages.len() && s.running() {
        let state = if !s.permissions.automatic()
            && s.run
                .as_ref()
                .is_some_and(|r| r.state == "awaiting_approval")
        {
            "Waiting for approval"
        } else {
            "Working"
        };
        label = if label.is_empty() {
            progress.unwrap_or(state).to_owned()
        } else {
            format!("{state} · {label}")
        };
    } else if label.is_empty() {
        label = progress.unwrap_or("Progress update").to_owned();
    }
    let mut accessible = if action_count == 0 {
        format!("Progress update: {label}")
    } else {
        format!(
            "{action_count} action{}: {label}",
            if action_count == 1 { "" } else { "s" }
        )
    };
    if action_count > 0
        && let Some(progress) = progress
    {
        accessible.push_str(&format!(" · latest progress: {progress}"));
    }
    if failed > 0 {
        accessible.push_str(&format!(" · {failed} failed"));
    }
    if refused > 0 {
        accessible.push_str(&format!(" · {refused} declined"));
    }
    let id = format!("action-group-{}", group.1);
    let toggle_group = group.clone();
    let mut header = disclosure(&accessible, &id, open)
        .child(icon(&glyph::TERMINAL, 14.).color(k.c.icon_muted))
        .child(
            text(label)
                .wrap()
                .min_w(0.)
                .shrink()
                .font(tok::type_::LABEL)
                .color(k.c.text_muted),
        )
        .on_press(move |s: &mut Workspace| toggle(&mut s.tool_groups.groups, toggle_group.clone()));
    if failed > 0 {
        header = header.child(
            text(format!("{failed} failed"))
                .font(tok::type_::LABEL)
                .color(k.c.danger.fg),
        );
    }
    if refused > 0 {
        header = header.child(
            text(format!("{refused} declined"))
                .font(tok::type_::LABEL)
                .color(k.c.warning.fg),
        );
    }
    if action_count > 0
        && let Some(progress) = progress
    {
        header = header.child(
            text(progress)
                .wrap()
                .min_w(0.)
                .shrink()
                .font(tok::type_::LABEL)
                .color(k.c.text_muted),
        );
    }
    let mut body = col().w_full().min_w(0.).gap(3.).child(header);
    if !open {
        return body;
    }
    for (offset, message) in messages.iter().enumerate() {
        if message.role != "tool" {
            continue;
        }
        let index = start + offset;
        let action = key(&task.task.id, message, index);
        let hit = s.transcript_find.range_for_row(index);
        let expanded = hit.is_some() || s.tool_groups.outputs.contains(&action);
        let (name, status) = receipt(message);
        let name = match name {
            "read_file" => "Read file",
            "edit_file" => "Edit file",
            "run_command" => "Run command",
            "read_plan" => "Read plan",
            "write_plan" => "Save plan",
            "save_skill" => "Save skill",
            _ => "Tool action",
        };
        let label = format!("{name} · {status}");
        let toggle_action = action.clone();
        let mut call = col().w_full().min_w(0.).pl(18.).child(
            disclosure(&label, &format!("action-{}", action.1), expanded)
                .child(text(&label).w_full().wrap().font(tok::type_::LABEL).color(
                    if status == "failed" {
                        k.c.danger.fg
                    } else {
                        k.c.text_muted
                    },
                ))
                .on_press(move |s: &mut Workspace| {
                    toggle(&mut s.tool_groups.outputs, toggle_action.clone())
                }),
        );
        if expanded {
            let copy = message.text.clone();
            let output = rune::memo(
                format!("action-output-{}", action.1),
                (k.dark, &message.text, &hit),
                || {
                    let mut output = text(&message.text)
                        .w_full()
                        .wrap_anywhere()
                        .selectable(true)
                        .font(tok::type_::MONO_CAPTION)
                        .color(k.c.text_base);
                    if let Some(hit) = hit.clone() {
                        output = output.text_highlights(Some(
                            rune::TextHighlight::new(hit, k.c.text_accent)
                                .color(k.c.bg_deep)
                                .key("transcript-active-match"),
                        ));
                    }
                    output
                },
            );
            call = call
                .child(
                    col()
                        .w_full()
                        .min_w(0.)
                        .h(((message
                            .text
                            .lines()
                            .map(|line| 1 + line.len() / 48)
                            .sum::<usize>()
                            .min(12)
                            * 16
                            + 20) as f32)
                            .clamp(56., 220.))
                        .padding(10.)
                        .radius(6.)
                        .fill(k.c.layer_02)
                        .scroll(ScrollSpec::default())
                        .child(output)
                        .scroll_bar_styled(ScrollBarStyle::from_kit(k).inside().always_visible()),
                )
                .child(
                    crate::shell::tool(
                        &glyph::COPY,
                        "Copy action output",
                        &format!("copy-action-{}", action.1),
                    )
                    .self_start()
                    .size(24., 24.)
                    .on_press_tx(move |_: &mut Workspace, tx| tx.copy(&copy)),
                );
        }
        body = body.child(call);
    }
    body
}

pub(crate) fn live_status(label: &str) -> El {
    let k = kit();
    row()
        .key("live-action-status")
        .role("status")
        .label(label)
        .w_full()
        .min_w(0.)
        .gap(7.)
        .center_y()
        .py(6.)
        .px(4.)
        .child(icon(&glyph::TERMINAL, 14.).color(k.c.icon_muted))
        .child(
            text(label)
                .wrap()
                .min_w(0.)
                .shrink()
                .font(tok::type_::LABEL)
                .color(k.c.text_muted),
        )
}

pub(crate) fn has_persisted_progress(s: &Workspace, label: &str) -> bool {
    s.current
        .as_ref()
        .and_then(|task| task.messages.last())
        .is_some_and(|message| message.role == "progress" && message.text == label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: &str, text: &str) -> Message {
        Message {
            sequence: None,
            attachments: None,
            role: role.into(),
            text: text.into(),
        }
    }

    #[test]
    fn progress_stays_with_adjacent_tool_actions() {
        let messages = [
            message("user", "Build this"),
            message("progress", "I’ll inspect the project files."),
            message("tool", "read_file · succeeded"),
            message("progress", "The entry point is missing a setup step."),
            message("tool", "edit_file · succeeded"),
            message("assistant", "The app is fixed."),
        ];
        assert!(matches!(
            rows(&messages).as_slice(),
            [
                Row::Message(0),
                Row::Tools { start: 1, end: 5 },
                Row::Message(5)
            ]
        ));
        assert_eq!(summary(&messages[1..5]).0, "1 file read · 1 file edit");
    }

    #[test]
    fn progress_without_a_tool_is_still_a_toolbar_row() {
        let messages = [
            message("user", "Please investigate"),
            message("progress", "I’m checking the response state."),
            message("assistant", "I found the cause."),
        ];
        assert!(matches!(
            rows(&messages).as_slice(),
            [
                Row::Message(0),
                Row::Tools { start: 1, end: 2 },
                Row::Message(2)
            ]
        ));
        assert_eq!(summary(&messages[1..2]).0, "");
    }
}
