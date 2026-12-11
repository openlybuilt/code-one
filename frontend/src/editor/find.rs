//! Workspace-source find and replace. Matches use UTF-8 byte ranges, as does Rune's selection.
use super::{Workspace, buffer::Buffer, view::button, viewport::LINE_HEIGHT};
use rune::{El, Key, TextEdit, Tx, row, text_input, tok};
use std::{cell::RefCell, ops::Range};

struct Matches {
    version: u64,
    query: String,
    window: Range<usize>,
    ranges: Vec<Range<usize>>,
}

#[derive(Default)]
pub(super) struct Find {
    query: TextEdit,
    replace: TextEdit,
    matches: RefCell<Option<Matches>>,
}

pub(super) fn open(b: &mut Buffer, tx: &mut Tx) {
    if b.preview {
        let _ = b.toggle();
    }
    b.review = None;
    b.find.get_or_insert_with(|| Find {
        query: TextEdit::new(b.edit.selected()),
        replace: TextEdit::new(""),
        ..Default::default()
    });
    tx.focus_when_shown("editor-find-query", true);
}

/// Paint matches without changing the source, selection, syntax colors, or line layout.
pub(super) fn highlights(b: &Buffer) -> Vec<rune::TextHighlight> {
    let Some(find) = &b.find else { return vec![] };
    let query = &find.query.text;
    if query.is_empty() || query.len() > b.edit.text.len() {
        return vec![];
    }
    let window = b.viewport.find_window(&b.edit.text, query.len());
    let mut cached = find.matches.borrow_mut();
    if cached
        .as_ref()
        .is_none_or(|m| m.version != b.version || m.query != *query || m.window != window)
    {
        let ranges = b.edit.text[window.clone()]
            .match_indices(query)
            .map(|(at, _)| window.start + at..window.start + at + query.len())
            .collect();
        *cached = Some(Matches {
            version: b.version,
            query: query.clone(),
            window,
            ranges,
        });
    }
    let c = &crate::appearance::kit().c;
    let selection = b.edit.anchor.min(b.edit.focus)..b.edit.anchor.max(b.edit.focus);
    cached
        .as_ref()
        .unwrap()
        .ranges
        .iter()
        .map(|range| {
            let active = *range == selection;
            rune::TextHighlight::new(
                range.clone(),
                c.text_accent.alpha(if active { 0.32 } else { 0.18 }),
            )
            .ring(c.text_accent, if active { 1. } else { 0. })
            .pad(0.)
            .vpad(0.)
            .radius(2.)
        })
        .collect()
}

fn close(s: &mut Workspace, path: &str, tx: &mut Tx) {
    if let Some(b) = s.editor.files.get_mut(path) {
        b.find = None;
        tx.focus("editor-source", false);
    }
}

fn next(s: &mut Workspace, path: &str, replace: bool, tx: &mut Tx) {
    let Some(b) = s.editor.files.get_mut(path) else {
        return;
    };
    let Some(find) = &b.find else { return };
    let query = find.query.text.clone();
    if query.is_empty() {
        return;
    }
    let replaced = replace && b.edit.selected() == query;
    if replaced {
        let value = find.replace.text.clone();
        b.editing().insert(&value);
        b.note_change();
        b.changed();
    }
    let from = b.edit.focus.max(b.edit.anchor);
    let found = b.edit.text[from..]
        .find(&query)
        .map(|n| from + n)
        .or_else(|| b.edit.text.find(&query));
    if let Some(at) = found {
        b.edit.set_selection(at, at + query.len());
        let (line, col) = b.viewport.position(&b.edit.text, at);
        let y = (line - 1) as f32 * LINE_HEIGHT;
        let x = (col - 1) as f32 * rune::text::advance("M", super::view::code_style());
        let [w, h] = b.viewport.size();
        let scroll = b.viewport.scroll.get();
        if y < scroll[1] || y + LINE_HEIGHT + 20. > scroll[1] + h {
            tx.scroll_to_y("code-one-source-scroll", (y - h / 3.).max(0.));
        }
        if x < scroll[0] || x + 80. > scroll[0] + w {
            tx.scroll_to_x("code-one-source-scroll", (x - w / 3.).max(0.));
        }
        tx.focus("editor-source", false);
        s.editor.status.clear();
    } else {
        s.editor.status = if replaced {
            "Replaced final match"
        } else {
            "No matches"
        }
        .into();
    }
}

pub(super) fn bar(b: &Buffer, path: &str) -> Option<El> {
    let find = b.find.as_ref()?;
    let shortcut_path = path.to_owned();
    let mut bar = row()
        .w_full()
        .h(32.)
        .px(8.)
        .gap(6.)
        .center_y()
        .on_key_preview(move |s: &mut Workspace, ev, tx| {
            super::file_actions::shortcut(s, &shortcut_path, ev, tx)
        });
    for (replace, field, key, label, hint) in [
        (false, &find.query, "editor-find-query", "Find text", "Find"),
        (
            true,
            &find.replace,
            "editor-find-replacement",
            "Replacement text",
            "Replace",
        ),
    ] {
        let id = path.to_owned();
        let action = id.clone();
        bar = bar.child(
            text_input(field, tok::type_::BODY)
                .key(key)
                .label(label)
                .single_line()
                .grow(1.)
                .min_w(30.)
                .color(super::view::tone("text-text-base"))
                .placeholder(hint, super::view::tone("text-text-faint"))
                .on_edit(move |s: &mut Workspace| {
                    let find = s.editor.files.get_mut(&id).unwrap().find.as_mut().unwrap();
                    if replace {
                        &mut find.replace
                    } else {
                        &mut find.query
                    }
                })
                .on_key_preview(move |s: &mut Workspace, ev, tx| match ev.key {
                    Key::Escape => {
                        close(s, &action, tx);
                        true
                    }
                    Key::Enter if !field_composing(s, &action, replace) => {
                        next(s, &action, replace, tx);
                        true
                    }
                    _ => false,
                }),
        );
    }
    for (label, key, replace) in [
        ("Next", "editor-find-next", false),
        ("Replace", "editor-find-replace", true),
    ] {
        let path = path.to_owned();
        bar = bar.child(
            button(label, key)
                .on_press_tx(move |s: &mut Workspace, tx| next(s, &path, replace, tx)),
        );
    }
    let id = path.to_owned();
    Some(
        bar.child(
            button("Close", "editor-find-close")
                .on_press_tx(move |s: &mut Workspace, tx| close(s, &id, tx)),
        ),
    )
}

fn field_composing(s: &Workspace, path: &str, replace: bool) -> bool {
    s.editor
        .files
        .get(path)
        .and_then(|b| b.find.as_ref())
        .is_some_and(|find| {
            if replace {
                find.replace.is_composing()
            } else {
                find.query.is_composing()
            }
        })
}
