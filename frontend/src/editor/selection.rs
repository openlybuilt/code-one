//! Snapshot editor ranges into the current draft without reading or saving the backing file.
use super::{Editor, Workspace, buffer::Buffer};
use code_one_protocol::pastes::{MAX_ATTACHMENT_BYTES, MAX_DRAFT_BYTES};
use rune::{El, Tx};

fn selected(b: &Buffer) -> bool {
    b.edit.anchor != b.edit.focus
        || b.edit.has_extra_carets() && b.edit.carets().iter().any(|c| c.anchor != c.focus)
}
impl Editor {
    fn selection_buffer(&self) -> Option<&Buffer> {
        let active = self
            .active
            .as_deref()
            .filter(|_| self.explorer.comparison.is_none());
        let side = self
            .explorer
            .side
            .as_deref()
            .filter(|_| self.explorer.history.is_none());
        let path = self
            .selection_file
            .as_deref()
            .filter(|p| Some(*p) == active || Some(*p) == side)
            .or(active)?;
        let b = self.files.get(path)?;
        (b.image.is_none()
            && b.gguf.is_none()
            && (Some(path) == side || !b.preview && b.review.is_none())
            && selected(b))
        .then_some(b)
    }
}
fn current(s: &Workspace) -> Option<&Buffer> {
    if s.settings.is_some() || s.activity.is_some() || s.navigation.is_some() {
        return None;
    }
    s.editor.selection_buffer()
}
pub(crate) fn available(s: &Workspace) -> bool {
    current(s).is_some()
}
pub(super) fn button(b: &Buffer, side: bool) -> Option<El> {
    if !selected(b) {
        return None;
    }
    let path = b.path.clone();
    Some(
        super::view::button(
            "Add selection to chat",
            if side {
                "side-attach-selection"
            } else {
                "editor-attach-selection"
            },
        )
        .on_press_tx(move |s: &mut Workspace, tx| {
            s.editor.selection_file = Some(path.clone());
            attach(s, tx);
        }),
    )
}

fn excerpts(b: &Buffer, draft: &str) -> Result<String, &'static str> {
    let limit = "Selections can be up to 1 MiB each. The full draft can be up to 1.25 MiB.";
    let mut output = String::new();
    let mut ranges = b
        .edit
        .carets()
        .into_iter()
        .map(|c| c.range())
        .filter(|(a, z)| a < z)
        .collect::<Vec<_>>();
    ranges.sort_unstable();
    ranges.dedup();
    for (start, end) in ranges {
        let value = b
            .edit
            .text
            .get(start..end)
            .ok_or("Select text in the editor again.")?;
        if value.len() > MAX_ATTACHMENT_BYTES {
            return Err(limit);
        }
        let (sl, sc) = b.viewport.position(&b.edit.text, start);
        let (el, ec) = b.viewport.position(&b.edit.text, end);
        // A selection may contain Markdown itself. Close only after its longest backtick run.
        let n = 1 + value.split(|c| c != '`').map(str::len).max().unwrap_or(0);
        let n = n.max(3);
        if n * 2 + value.len() > MAX_DRAFT_BYTES {
            return Err(limit);
        }
        let fence = "`".repeat(n);
        let entry = format!(
            "\n\nSelection: {}:{sl}:{sc}–{el}:{ec} (end exclusive)\n{fence}\n{value}\n{fence}\n",
            b.path
        );
        if draft.contains(&entry) {
            continue;
        }
        if draft.len() + output.len() + entry.len() > MAX_DRAFT_BYTES {
            return Err(limit);
        }
        output.push_str(&entry);
    }
    Ok(output)
}
pub(crate) fn attach(s: &mut Workspace, tx: &mut Tx) -> bool {
    let Some(b) = current(s) else { return false };
    let draft = if crate::composer::history::previewing(s) {
        code_one_protocol::images::wire(
            &crate::composer::history::field(s).text,
            crate::composer::history::images(s),
        )
    } else {
        s.wire()
    };
    let content = match excerpts(b, &draft) {
        Ok(content) => content,
        Err(e) => {
            s.editor.status = e.into();
            s.status = e.into();
            return true;
        }
    };
    crate::composer::history::accept(s);
    if !content.is_empty() {
        let end = s.composer.text.len();
        s.composer.set_selection(end, end);
        s.composer.insert(&content);
    }
    if s.editor_layout {
        s.show_panel(true);
        s.remember();
    }
    tx.focus_when_shown("composer", false);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_keeps_offsets_content_and_distinct_carets() {
        let mut b = Buffer::open("dir/file.rs", "aλz\n  ```x", "");
        b.edit.set_carets(
            rune::Caret::selection(3, 1),
            [rune::Caret::selection(11, 7)],
        );
        let block = excerpts(&b, "").unwrap();
        assert_eq!(
            block,
            "\n\nSelection: dir/file.rs:1:2–1:3 (end exclusive)\n```\nλ\n```\n\n\nSelection: dir/file.rs:2:3–2:7 (end exclusive)\n````\n```x\n````\n"
        );
        assert!(excerpts(&b, &block).unwrap().is_empty());
        assert!(excerpts(&b, &"x".repeat(MAX_DRAFT_BYTES)).is_err());
    }
}
