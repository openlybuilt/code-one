//! Human-operated terminal tabs backed by parsed PTY snapshots.
use crate::Workspace;
use rune::{Key, KeyEvent, Tx};
mod resize;
mod selection;
mod view;
use serde_json::{Value, json};
use std::{cell::Cell, collections::HashMap, rc::Rc, time::Duration};
pub(crate) use view::reopen_button;

/// Root paste events have no text-input target when the terminal owns keyboard focus.
pub(crate) fn paste(s: &mut Workspace, text: &str, tx: &mut Tx) {
    if s.terminal.focused {
        selection::paste(s, text, tx);
    }
}

/// Keep a held terminal selection's wheel gesture on its original viewport.
pub(crate) fn selection_wheel(s: &mut Workspace, ev: rune::WheelEvent, tx: &mut Tx) -> bool {
    if s.editor_layout
        && s.terminal_panel
        && s.settings.is_none()
        && tx.pressing()
        && s.terminal.active_mut().is_some_and(|tab| tab.dragging)
    {
        view::wheel(s, ev, tx)
    } else {
        false
    }
}

#[derive(Default)]
struct Tab {
    number: usize,
    id: String,
    workspace: String,
    screen: String,
    selecting: bool,
    dragging: bool,
    cursor: Option<(u16, u16)>,
    cursor_hidden: bool,
    bracketed_paste: bool,
    revision: Option<u64>,
    history: usize,
    away: bool,
    viewport: u64,
    scroll: Rc<Cell<rune::ScrollPos>>,
    cols: u16,
    rows: u16,
    exited: bool,
    queued: String,
    status: String,
}
struct Pending {
    op: String,
    id: String,
    workspace: String,
    viewport: u64,
}
#[derive(Default)]
pub struct Terminal {
    focused: bool,
    menu: Option<selection::Menu>,
    maximized: bool,
    height: f32,
    available_height: f32,
    dimensions: (u16, u16),
    cursor_on: bool,
    blink_at: f64,
    tabs: Vec<Tab>,
    active: String,
    next_number: usize,
    startup: Option<(String, usize)>,
    pending: HashMap<String, Pending>,
    status: String,
}
impl Terminal {
    pub(crate) fn expects(&self, v: &Value) -> bool {
        v["ticket"]
            .as_str()
            .is_some_and(|t| self.pending.contains_key(t))
    }
    pub(crate) fn attached(&self) -> bool {
        !self.tabs.is_empty() || !self.pending.is_empty() || self.startup.is_some()
    }
    pub(crate) fn has_running(&self) -> bool {
        self.tabs.iter().any(|tab| !tab.exited)
    }
    fn active_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == self.active)
    }
    fn busy(&self, id: &str, op: &str) -> bool {
        self.pending.values().any(|p| p.id == id && p.op == op)
    }
    pub(crate) fn maximized(&self) -> bool {
        self.maximized
    }
    pub fn receive(&mut self, res: Value) {
        let Some(ticket) = res["ticket"].as_str() else {
            return;
        };
        let Some(pending) = self.pending.remove(ticket) else {
            return;
        };
        if let Some(error) = res["error"].as_str() {
            self.status = error.into();
            if pending.op == "list" {
                self.startup = None;
            }
            if matches!(pending.op.as_str(), "read" | "wait") {
                self.remove(&pending.id);
            }
            return;
        }
        let value = &res["value"];
        match pending.op.as_str() {
            "open" => {
                if let Some(id) = value["id"].as_str() {
                    self.next_number += 1;
                    self.tabs.push(Tab {
                        number: self.next_number,
                        id: id.into(),
                        workspace: pending.workspace,
                        ..Default::default()
                    });
                    self.active = id.into();
                    self.status.clear();
                }
            }
            "list" => {
                for id in value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    if self.tabs.iter().any(|tab| tab.id == id) {
                        continue;
                    }
                    self.next_number += 1;
                    self.tabs.push(Tab {
                        number: self.next_number,
                        id: id.into(),
                        workspace: pending.workspace.clone(),
                        ..Default::default()
                    });
                }
                if let Some(first) = self.tabs.first() {
                    self.active = first.id.clone();
                    self.startup = None;
                }
            }
            "close" => self.remove(&pending.id),
            "read" | "wait" if !value.is_null() => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == pending.id) {
                    if pending.viewport != tab.viewport || tab.selecting || tab.away {
                        return;
                    }
                    tab.revision = value["revision"].as_u64();
                    tab.screen = value["text"].as_str().unwrap_or_default().into();
                    tab.cursor = value["cursor"][0]
                        .as_u64()
                        .zip(value["cursor"][1].as_u64())
                        .map(|(row, col)| (row as u16, col as u16));
                    tab.cursor_hidden = value["cursorHidden"].as_bool().unwrap_or(false);
                    tab.bracketed_paste = value["bracketedPaste"] == true;
                    tab.rows = value["rows"].as_u64().unwrap_or(24) as u16;
                    tab.cols = value["cols"].as_u64().unwrap_or(80) as u16;
                    tab.history = value["history"].as_u64().unwrap_or(0) as usize;
                    tab.exited = value["exited"] == true;
                    if tab.exited {
                        tab.status = format!("Process exited ({})", value["exitCode"]);
                    }
                }
            }
            "resize" => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == pending.id) {
                    tab.revision = None;
                }
            }
            _ => (),
        }
    }
    fn remove(&mut self, id: &str) {
        let index = self.tabs.iter().position(|t| t.id == id).unwrap_or(0);
        self.tabs.retain(|t| t.id != id);
        self.pending.retain(|_, p| p.id != id);
        if self.active == id {
            self.active = self
                .tabs
                .get(index.min(self.tabs.len().saturating_sub(1)))
                .map(|t| t.id.clone())
                .unwrap_or_default();
        }
    }
    pub(crate) fn cursor_tick(&mut self, now: f64, tx: &mut Tx) -> bool {
        let live = self
            .tabs
            .iter()
            .find(|tab| tab.id == self.active)
            .is_some_and(|tab| {
                !tab.exited
                    && !tab.away
                    && !tab.selecting
                    && !tab.cursor_hidden
                    && tab.cursor.is_some()
            });
        if !live {
            self.blink_at = 0.;
            return false;
        }
        let mut changed = false;
        if self.blink_at == 0. || now >= self.blink_at {
            self.cursor_on = if self.blink_at == 0. {
                true
            } else {
                !self.cursor_on
            };
            self.blink_at = now + 0.5;
            changed = true;
        }
        tx.wake_after(Duration::from_secs_f64((self.blink_at - now).max(0.01)));
        changed
    }
    pub fn tick(&mut self, tx: &mut Tx) -> Option<Value> {
        if !self.busy("", "list") && !self.busy("", "open") {
            if let Some((workspace, root)) = self.startup.take() {
                return Some(self.request(
                    "open",
                    "",
                    &workspace,
                    json!({"root":root,"rows":24,"cols":80}),
                ));
            }
        }
        let id = self.active.clone();
        if id.is_empty() || self.busy(&id, "close") {
            return None;
        }
        let input_busy = self.busy(&id, "input");
        let resize_busy = self.busy(&id, "resize");
        let viewport = self.tabs.iter().find(|t| t.id == id)?.viewport;
        let read_busy = self.pending.values().any(|p| {
            p.id == id && matches!(p.op.as_str(), "read" | "wait") && p.viewport == viewport
        });
        // The panel keeps its layout node when tabs change. Its viewport is shared;
        // a newly active PTY must inherit it even when no layout callback runs.
        let desired = self.dimensions;
        let tab = self.active_mut()?;
        let workspace = tab.workspace.clone();
        let (op, payload) = if !tab.queued.is_empty() && !input_busy && !tab.exited {
            ("input", json!({"text":std::mem::take(&mut tab.queued)}))
        } else if desired.0 > 0 && desired != (tab.rows, tab.cols) && !resize_busy && !tab.exited {
            (tab.rows, tab.cols) = desired;
            ("resize", json!({"rows":tab.rows,"cols":tab.cols}))
        } else {
            if tab.selecting || read_busy || tab.away || (tab.exited && tab.revision.is_some()) {
                return None;
            }
            tx.wake_after(Duration::from_millis(100));
            let op = if tab.revision.is_none() {
                "read"
            } else {
                "wait"
            };
            (op, json!({"after":tab.revision,"buffer":true}))
        };
        Some(self.request(op, &id, &workspace, payload))
    }
    fn request(&mut self, op: &str, id: &str, workspace: &str, mut payload: Value) -> Value {
        let ticket = uuid::Uuid::new_v4().to_string();
        let viewport = self
            .tabs
            .iter()
            .find(|t| t.id == id)
            .map_or(0, |t| t.viewport);
        self.pending.insert(
            ticket.clone(),
            Pending {
                op: op.into(),
                id: id.into(),
                workspace: workspace.into(),
                viewport,
            },
        );
        payload["op"] = json!(op);
        payload["id"] = json!(id);
        payload["workspace"] = json!(workspace);
        payload["ticket"] = json!(ticket);
        payload
    }
    fn queue(&mut self, data: &str) {
        self.blink_at = 0.;
        let Some(tab) = self.active_mut() else {
            return;
        };
        if tab.queued.len() + data.len() > 64 * 1024 {
            tab.status = "Terminal input exceeds 64 KiB".into();
            return;
        }
        tab.queued.push_str(data);
        if tab.away {
            tab.away = false;
            tab.viewport += 1;
            tab.revision = None;
        }
    }
    fn paste(&mut self, data: &str) {
        if self.active_mut().is_some_and(|tab| tab.bracketed_paste) {
            self.queue(&format!("\x1b[200~{}\x1b[201~", data.replace('\x1b', "")));
        } else {
            self.queue(data);
        }
    }
    fn key(&mut self, ev: &KeyEvent) -> bool {
        if self
            .tabs
            .iter()
            .find(|t| t.id == self.active)
            .is_none_or(|t| t.exited)
        {
            return false;
        }
        if ev.mods.ctrl && !ev.mods.alt {
            let c = match &ev.key {
                Key::Command(c) => Some(*c),
                Key::Text(s) if s.len() == 1 => s.chars().next(),
                _ => None,
            };
            if let Some(c) = c.filter(|c| c.is_ascii_alphabetic()) {
                self.queue(&((c.to_ascii_uppercase() as u8 - 64) as char).to_string());
                return true;
            }
        }
        let data = match &ev.key {
            Key::Text(v) if !ev.mods.cmd && !ev.mods.logo => v.as_str(),
            Key::Enter => "\r",
            Key::Backspace => "\x7f",
            Key::Delete => "\x1b[3~",
            Key::Tab => "\t",
            Key::Escape => "\x1b",
            Key::Up => "\x1b[A",
            Key::Down => "\x1b[B",
            Key::Left => "\x1b[D",
            Key::Right => "\x1b[C",
            Key::Home => "\x1b[H",
            Key::End => "\x1b[F",
            Key::PageUp => "\x1b[5~",
            Key::PageDown => "\x1b[6~",
            _ => return false,
        };
        self.queue(data);
        true
    }
}
pub(crate) fn toggle(s: &mut Workspace, tx: &mut Tx) {
    s.terminal_panel = !s.terminal_panel;
    if s.terminal_panel {
        if s.terminal.tabs.is_empty()
            && !s.terminal.busy("", "open")
            && !s.terminal.busy("", "list")
        {
            if let Some((grant, root)) = s.editor.grant() {
                let workspace = grant.to_owned();
                s.terminal.startup = Some((workspace.clone(), root));
                let req = s.terminal.request("list", "", &workspace, json!({}));
                s.terminal_request(req);
            } else {
                s.terminal.status = "Open a folder in the editor first.".into();
            }
        }
        tx.focus_when_shown("terminal-screen", false);
    }
}
pub(crate) fn open_at(s: &mut Workspace, directory: &str) {
    s.terminal_panel = true;
    open(s, directory);
}
fn open(s: &mut Workspace, directory: &str) {
    let Some((grant, root)) = s.editor.grant() else {
        s.terminal.status = "Open a folder in the editor first.".into();
        return;
    };
    let workspace = grant.to_owned();
    let req = s.terminal.request(
        "open",
        "",
        &workspace,
        json!({"root":root,"rows":24,"cols":80,"directory":directory}),
    );
    s.terminal_request(req);
}
