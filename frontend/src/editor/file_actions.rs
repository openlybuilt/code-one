//! File shortcuts bubble from the explorer, toolbar and find fields as well as source text.
use super::{Workspace, find, save, save_copy};
use rune::{Key, KeyEvent, Tx};

pub(super) fn shortcut(s: &mut Workspace, path: &str, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.alt || !(ev.mods.cmd || ev.mods.ctrl) {
        return false;
    }
    let letter = match &ev.key {
        Key::Command(c) => c.to_ascii_lowercase(),
        Key::Text(t) if t.len() == 1 => t.as_bytes()[0].to_ascii_lowercase() as char,
        _ => return false,
    };
    if s.editor
        .files
        .get(path)
        .is_some_and(|buffer| buffer.gguf.is_some())
    {
        if matches!(letter, 'f' | 's') {
            s.editor.status = "GGUF model files are binary and read-only in the editor.".into();
            return true;
        }
        return false;
    }
    match letter {
        'f' if !ev.mods.shift => {
            let Some(buffer) = s.editor.files.get_mut(path).filter(|b| b.image.is_none()) else {
                return false;
            };
            find::open(buffer, tx);
            s.editor.explorer.comparison = None;
            true
        }
        's' => {
            if ev.mods.shift {
                save_copy::choose(s, path, tx);
            } else {
                save(s, path);
            }
            true
        }
        _ => false,
    }
}

/// Consume the window shortcut even when there is no editor tab to close.
pub(crate) fn close_shortcut(s: &mut Workspace, ev: &KeyEvent, _: &mut Tx) -> bool {
    if ev.edit_command() != Some('w') {
        return false;
    }
    if s.editor_layout
        && s.settings.is_none()
        && s.editor.discard.is_none()
        && s.editor.exit.requested.is_none()
        && let Some(path) = s.editor.active.clone()
    {
        super::session::close_tab(s, &path);
    }
    true
}
