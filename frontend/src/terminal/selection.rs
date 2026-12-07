//! Copy selected log text without sending an interrupt to the shell.
use super::{Key, KeyEvent, Tx, Workspace};
use rune::{El, PointerPress};
use rune_kit::{Menu as Popup, MenuItem};

pub(super) struct Menu {
    at: PointerPress,
    tab: String,
    text: Option<rune::SelectedText>,
}

fn read_paste(target: String, tx: &mut Tx) {
    tx.read_clipboard(move |s: &mut Workspace, content, tx| {
        if s.terminal.active == target
            && s.editor_layout
            && s.terminal_panel
            && s.settings.is_none()
        {
            paste(s, content.text(), tx);
        }
    });
}

pub(super) fn show_menu(s: &mut Workspace, at: PointerPress, tx: &mut Tx) {
    let selected = s.terminal.active_mut().is_some_and(|tab| tab.selecting);
    s.terminal.menu = Some(Menu {
        at,
        tab: s.terminal.active.clone(),
        text: tx
            .text_selection()
            .filter(|_| selected)
            .and_then(|selection| {
                selection
                    .texts()
                    .iter()
                    .find(|text| text.key() == Some("terminal-output"))
                    .cloned()
            }),
    });
}

impl super::Terminal {
    pub(crate) fn clipboard_layers(&self) -> Vec<El> {
        let mut layers = Vec::new();
        let Some(menu) = &self.menu else {
            return layers;
        };
        let copy = menu.text.clone();
        let target = menu.tab.clone();
        Popup::new("terminal-clipboard-menu")
            .open(true)
            .at(menu.at.x, menu.at.y)
            .min_width(160.)
            .on_close(|s: &mut Workspace| s.terminal.menu = None)
            .item(
                MenuItem::new("Copy")
                    .key("terminal-copy")
                    .disabled(copy.as_ref().is_none_or(|text| text.text().is_empty()))
                    .on_select_tx(move |s: &mut Workspace, tx| {
                        s.terminal.menu = None;
                        if let Some(text) = &copy {
                            tx.copy(text.text().to_owned());
                            tx.select_text("terminal-output", text.range());
                        }
                        tx.focus_when_shown("terminal-screen", false);
                    }),
            )
            .item(
                MenuItem::new("Paste")
                    .key("terminal-paste")
                    .disabled(
                        self.tabs
                            .iter()
                            .find(|t| t.id == target)
                            .is_none_or(|t| t.exited),
                    )
                    .on_select_tx(move |s: &mut Workspace, tx| {
                        s.terminal.menu = None;
                        tx.focus_when_shown("terminal-screen", false);
                        read_paste(target.clone(), tx);
                    }),
            )
            .separator()
            .item(
                MenuItem::new("Select All")
                    .key("terminal-select-all")
                    .on_select_tx(|s: &mut Workspace, tx| {
                        s.terminal.menu = None;
                        tx.focus_when_shown("terminal-screen", false);
                        tx.select_all_text("terminal-screen");
                    }),
            )
            .build(crate::appearance::kit(), &mut layers);
        layers
    }
}

pub(crate) fn paste(s: &mut Workspace, text: &str, tx: &mut Tx) {
    if !s.editor_layout || !s.terminal_panel || s.settings.is_some() || text.is_empty() {
        return;
    }
    clear(s, tx);
    s.terminal.paste(text);
    tx.scroll_to_bottom_instant(format!("terminal-scroll-{}", s.terminal.active));
}

pub(super) fn changed(s: &mut Workspace, change: &rune::SelectionChange, _: &mut Tx) {
    let Some(tab) = s.terminal.active_mut() else {
        return;
    };
    let selecting = change.selection().is_some();
    if tab.selecting && !selecting {
        tab.viewport += 1;
        tab.revision = None;
    }
    tab.selecting = selecting;
    tab.dragging = selecting && change.dragging();
}

pub(super) fn clear(s: &mut Workspace, tx: &mut Tx) {
    tx.clear_text_selection();
    if let Some(tab) = s.terminal.active_mut()
        && tab.selecting
    {
        tab.selecting = false;
        tab.dragging = false;
        tab.viewport += 1;
        tab.revision = None;
    }
}

pub(super) fn key(s: &mut Workspace, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if matches!(ev.key, Key::Modifier { .. }) {
        return false;
    }
    let letter = match &ev.key {
        Key::Command(c) => Some(c.to_ascii_lowercase()),
        Key::Text(t) if t.len() == 1 => t.chars().next().map(|c| c.to_ascii_lowercase()),
        _ => None,
    };
    let selecting = s.terminal.active_mut().is_some_and(|t| t.selecting);
    if !ev.mods.alt
        && ((letter == Some('v') && (ev.mods.cmd || ev.mods.ctrl && ev.mods.shift))
            || ev.key == Key::Insert && ev.mods.shift)
    {
        read_paste(s.terminal.active.clone(), tx);
        return true;
    }
    if letter == Some('c') && (ev.mods.cmd || ev.mods.ctrl) && !ev.mods.alt {
        if selecting && let Some(selection) = tx.text_selection() {
            tx.copy(selection.text().to_owned());
            // Keep the highlight and its frozen output snapshot for repeated copying.
            return true;
        }
        // Ctrl+Shift+C is Copy even when there is no selection. Ctrl+C remains SIGINT.
        if ev.mods.ctrl && ev.mods.shift {
            return true;
        }
    }
    if (ev.mods.cmd && !ev.mods.ctrl || ev.mods.ctrl && ev.mods.shift)
        && letter == Some('a')
        && !ev.mods.alt
    {
        tx.select_all_text("terminal-screen");
        return true;
    }
    if selecting {
        clear(s, tx);
        if ev.key == Key::Escape {
            return true;
        }
    }
    let handled = s.terminal.key(ev);
    if handled {
        tx.scroll_to_bottom_instant(format!("terminal-scroll-{}", s.terminal.active));
    }
    handled
}
