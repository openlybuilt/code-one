//! Capture the editor's working copy once, when the user sends a message.
use super::Editor;
use code_one_protocol::tasks::{EditorContext, EditorSnapshot, MAX_EDITOR_SNAPSHOT};

impl Editor {
    pub(crate) fn agent_context(&self) -> Option<EditorContext> {
        self.grant()?;
        let open_files: Vec<_> = self
            .active
            .iter()
            .chain(
                self.files
                    .keys()
                    .filter(|p| Some(*p) != self.active.as_ref()),
            )
            .take(64)
            .cloned()
            .collect();
        let snapshot = self.active.as_ref().and_then(|path| {
            let b = self
                .files
                .get(path)
                .filter(|b| b.image.is_none() && b.gguf.is_none())?;
            let source = &b.edit.text;
            let focus = b.edit.focus.min(source.len());
            let mut start =
                source.floor_char_boundary(focus.saturating_sub(MAX_EDITOR_SNAPSHOT / 2));
            // Prefer whole lines, without losing the cursor on exceptionally long lines.
            start = source[..start].rfind('\n').map_or(start, |i| i + 1);
            if focus.saturating_sub(start) > MAX_EDITOR_SNAPSHOT / 2 {
                start = source.ceil_char_boundary(focus.saturating_sub(MAX_EDITOR_SNAPSHOT / 2));
            }
            if source.len() <= MAX_EDITOR_SNAPSHOT {
                start = 0;
            }
            let end = source.floor_char_boundary((start + MAX_EDITOR_SNAPSHOT).min(source.len()));
            let position = |at| {
                let (line, column) = b.viewport.position(source, at);
                [line, column]
            };
            let source_view = self.primary_source_visible();
            Some(EditorSnapshot {
                text: source[start..end].into(),
                start_line: 1 + source[..start].bytes().filter(|&b| b == b'\n').count(),
                start_column: 1 + source[..start]
                    .rsplit('\n')
                    .next()
                    .unwrap_or("")
                    .chars()
                    .count(),
                truncated: start > 0 || end < source.len(),
                cursor: source_view.then(|| position(focus)),
                selections: if source_view {
                    b.edit
                        .carets()
                        .into_iter()
                        .map(|c| c.range())
                        .filter(|(a, z)| a < z)
                        .take(32)
                        .map(|(a, z)| {
                            let [sl, sc] = position(a);
                            let [el, ec] = position(z);
                            [sl, sc, el, ec]
                        })
                        .collect()
                } else {
                    Vec::new()
                },
            })
        });
        Some(EditorContext {
            scope: self.agent_scope.clone(),
            root: self.root,
            active: self.active.clone(),
            unsaved_files: open_files
                .iter()
                .filter(|path| self.files.get(*path).is_some_and(|b| b.dirty))
                .cloned()
                .collect(),
            open_files,
            snapshot: snapshot.map(Box::new),
        })
    }
}
