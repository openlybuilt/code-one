use super::{
    Editor, Workspace,
    buffer::{Buffer, multiline, spans},
    history, kernel, open_file, request, save,
};
#[cfg(not(target_arch = "wasm32"))]
use rune::FileDialogOptions;
use rune::{
    El, Key, KeyEvent, ScrollSpec, TextStyle, Tx, col, el, icon, row, text, text_input, tok,
};
use rune_kit::Markdown;
use rune_theme_opencode::{file_icons, icons, tree_icons};

const UI: TextStyle = TextStyle::new(13., 440.).lh(16.).tracking(-0.04);
const UI_SMALL: TextStyle = TextStyle::new(12., 440.).lh(16.);

pub(super) fn tone(name: &str) -> rune::Color {
    crate::appearance::color(name)
}
use serde_json::json;

pub(super) fn button(label: &str, key: &str) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .center()
        .h(26.)
        .px(8.)
        .radius(5.)
        .fill(tone("background-bg-base"))
        .hover(tone("overlay-simple-overlay-hover"))
        .press(tone("overlay-simple-overlay-pressed"))
        .child(
            text(label.to_owned())
                .font(UI_SMALL)
                .color(tone("text-text-base")),
        )
}
pub(super) fn small(label: &str) -> El {
    text(label.to_owned())
        .font(UI_SMALL)
        .color(tone("text-text-muted"))
}
pub(super) fn choose(s: &mut Workspace, tx: &mut Tx) {
    if s.editor.dirty() > 0 || s.editor.pending.values().any(|r| r["op"] != "viewSet") {
        s.editor.status = "Save or discard your edits before changing folders.".into();
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    let owner = s.folders.owner().to_owned();
    #[cfg(not(target_arch = "wasm32"))]
    tx.open_folder(
        FileDialogOptions {
            title: "Open a folder in Code: One".into(),
            ..Default::default()
        },
        move |s: &mut Workspace, answer, _| match answer {
            Ok(Some(p)) => {
                if s.folders.owner() == owner {
                    s.editor_folder_request(json!({"op":"grant","roots":[p]}));
                }
            }
            Ok(None) => (),
            Err(e) => s.editor.status = e.to_string().into(),
        },
    );
    #[cfg(target_arch = "wasm32")]
    {
        let _ = tx;
        s.editor_folder_request(json!({"op":"pick"}));
    }
}

pub(super) fn editor(e: &Editor, footer: Option<El>) -> El {
    if let Some(dialog) = e.exit_dialog() {
        return dialog;
    }
    if e.workspace.is_empty() && e.pending.values().any(|r| r["op"] == "restoreFolder") {
        return col()
            .grow(1.)
            .center()
            .child(small("Opening saved folder…"));
    }
    if e.workspace.is_empty() {
        let action = col()
            .key("editor-open-folder")
            .role("button")
            .label("Open folder")
            .focusable(true)
            .center()
            .gap(10.)
            .padding(8.)
            .radius(8.)
            .hover_group_focus()
            .press(tone("overlay-simple-overlay-pressed"))
            .on_press_tx(choose)
            .child(
                icon(&icons::FILE_TREE_ACTIVE, 64.)
                    .color(tone("icon-icon-muted"))
                    .group_color(tone("text-text-base"))
                    .a11y_hidden(),
            )
            .child(
                el().h(32.)
                    .px(12.)
                    .center()
                    .radius(5.)
                    .fill(tone("background-bg-layer-02"))
                    .child(
                        text("Open folder…")
                            .font(UI_SMALL)
                            .color(tone("text-text-base")),
                    )
                    .a11y_hidden(),
            );
        let mut empty = col().grow(1.).w_full().h_full().center().child(action);
        if !e.status.is_empty() {
            empty = empty.child(small(&e.status).opacity(e.status.opacity()));
        }
        return empty;
    }
    let mut head = row()
        .key("editor-folder-header")
        .on_secondary_press(|s: &mut Workspace, at, _| super::explorer::show(s, "", true, at))
        .w_full()
        .h(48.)
        .px(8.)
        .gap(2.)
        .center()
        .child(
            text(&e.name)
                .font(UI)
                .color(tone("text-text-base"))
                .grow(1.)
                .min_w(0.)
                .truncate_fade(),
        );
    head = head.child(
        explorer_action("explorer-search", "Search files", &icons::MAGNIFYING_GLASS)
            .fill(if e.explorer.search_open {
                tone("overlay-simple-overlay-pressed")
            } else {
                rune::Color::TRANSPARENT
            })
            .on_press_tx(super::explorer::toggle_search),
    );
    for (action, label, glyph) in [
        ("newFile", "New file", &NEW_FILE),
        ("newFolder", "New folder", &icons::FOLDER_ADD_LEFT),
    ] {
        head = head.child(
            explorer_action(action, label, glyph)
                .disabled(e.explorer.form.as_ref().is_some_and(|f| f.ticket.is_some()))
                .on_press_tx(move |s: &mut Workspace, tx| {
                    super::explorer::create_in_selection(s, action, tx);
                }),
        );
    }
    head = head.child(
        explorer_action(
            "editor-change-folder",
            "Change folder",
            &icons::FILE_TREE_ACTIVE,
        )
        .on_press_tx(choose),
    );
    let content_width = if e.explorer.narrow {
        e.explorer.available_width
    } else {
        209.
    };
    let mut content = col()
        .w(content_width)
        .h_full()
        .child(head)
        .children(super::explorer::filter(e));
    let mut tree = col().w_full().items_center().px(8.).pt(4.);
    if e.folders.get("").is_some_and(Vec::is_empty) && e.explorer.form.is_none() {
        tree = tree.child(
            small("No files to show in this folder.")
                .w_full()
                .align(rune::Align::Center)
                .wrap()
                .pt(8.),
        );
    }
    if e.explorer.filter.text.trim().is_empty() {
        tree = folder(e, tree, "", 0, content_width);
    } else {
        tree = tree.children(super::explorer::matches(e));
    }
    let scroll = e.tree_selection.scroll.clone();
    let mut scroller = col()
        .key(super::tree_selection::SCROLL)
        .grow(1.)
        .min_h(0.)
        .w_full()
        .scroll(ScrollSpec::default())
        .on_scroll_offset(move |position| scroll.set(position))
        .on_layout_tx(|s: &mut Workspace, rect, tx| {
            s.editor.tree_selection.viewport = rect;
            tx.live_only();
        })
        .child(tree)
        .children(e.tree_selection.overlay());
    // Naming fields keep their native text-selection gesture.
    if e.explorer.form.is_none() {
        scroller = scroller
            .drag_threshold(5.)
            .on_drag(super::tree_selection::marquee)
            .on_press_tx(super::tree_selection::background)
            .role("group");
    }
    content = content.child(scroller);
    if let Some(path) = &e.selected {
        if let Some(form) = super::explorer::form(e) {
            content = content.child(form);
        }
        if let Some(input) = &e.target {
            let src = path.clone();
            content = content
                .child(
                    text_input(input, tok::type_::BODY)
                        .key("editor-move-target")
                        .label("Workspace-relative destination")
                        .wrap()
                        .on_edit(|s: &mut Workspace| s.editor.target.as_mut().unwrap()),
                )
                .child(button("Move here", "editor-confirm-move").on_press(
                    move |s: &mut Workspace| {
                        if let Some(input) = &s.editor.target {
                            let target = input.text.clone();
                            super::file_batch::move_to(s, &src, &target);
                        }
                    },
                ));
        }
    }
    if e.explorer.narrow {
        content = content.child(
            button("Back to editor", "editor-close-tree")
                .on_press(|s: &mut Workspace| s.editor.explorer.narrow_tree = false),
        );
    }
    content = content.children(footer.map(|controls| controls.w_full().pl(4.).justify_start()));
    let side = col()
        .key("editor-tree")
        .role("tree")
        .multiselectable(true)
        .focusable(true)
        .on_key_preview(|s: &mut Workspace, ev, tx| {
            super::tree_selection::key(s, ev, tx) || super::deleted::shortcut(s, ev, tx)
        })
        .w(content_width)
        .h_full()
        .items_start()
        .border_sides([0., 1., 0., 0.], tone("border-border-base"))
        .fill(tone("background-bg-deep"))
        .child(content);
    let mut pane = col()
        .grow(1.)
        .shrink()
        .min_w(0.)
        .h_full()
        .fill(tone("background-bg-base"));
    if e.explorer.narrow {
        pane = pane.child(
            button("All files", "editor-show-tree")
                .on_press(|s: &mut Workspace| s.editor.explorer.narrow_tree = true),
        );
    }
    if let Some(tabs) = e.tabs() {
        pane = pane.child(tabs);
    }
    if let Some((title, changes, page)) = &e.explorer.comparison {
        pane = pane
            .child(
                button("Back to file", "explorer-compare-back")
                    .on_press(|s: &mut Workspace| s.editor.explorer.comparison = None),
            )
            .child(changes.view(title, *page, |s, n| {
                if let Some(v) = &mut s.editor.explorer.comparison {
                    v.2 = n;
                }
            }));
    } else if let Some(path) = &e.active
        && let Some(buf) = e.files.get(path)
    {
        pane = document(e, pane, path, buf);
    } else {
        pane = pane.child(
            col().grow(1.).w_full().center().child(
                text("Select a file to open")
                    .font(UI)
                    .color(tone("text-text-muted")),
            ),
        );
    }
    if !e.status.is_empty() {
        pane = pane.child(small(&e.status).opacity(e.status.opacity()).px(10.).py(4.));
    }
    let pane = super::side::view(e, pane);
    let body = row()
        .key("editor-workspace-content")
        .on_key(|s: &mut Workspace, ev, tx| {
            s.editor
                .active
                .clone()
                .is_some_and(|path| super::file_actions::shortcut(s, &path, ev, tx))
        })
        .grow(1.)
        .h_full()
        .min_w(0.)
        .on_layout_tx(|s: &mut Workspace, r, tx| {
            if s.editor.explorer.available_width != r[2] {
                s.editor.explorer.available_width = r[2];
                s.editor.explorer.narrow = r[2] < 535.;
            } else {
                tx.live_only();
            }
        });
    if e.explorer.narrow {
        if e.explorer.narrow_tree {
            body.child(side.w_full())
        } else {
            body.child(pane)
        }
    } else {
        body.child(side).child(pane)
    }
}

pub(super) fn file_icon(path: &str) -> El {
    if path
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("ipynb"))
    {
        static NOTEBOOK: rune::Icon = rune::Icon {
            name: "jupyter-notebook",
            view: 24.,
            body: r#"<path fill="currentColor" d="M2 9c2-8 18-8 20 0C17 4.8 7 4.8 2 9Zm0 6c5 4.2 15 4.2 20 0-2 8-18 8-20 0Z"/><circle cx="18.8" cy="2.2" r="1.6" fill="currentColor"/><circle cx="5" cy="21.5" r="1.7" fill="currentColor"/>"#,
        };
        return icon(&NOTEBOOK, 16.).color(rune::color::hex("#e07a32").unwrap());
    }
    let kind = tree_icons::file(path);
    let badge = file_icons::file(path);
    let glyph = if badge.name == "document" {
        kind.icon()
    } else {
        badge
    };
    icon(glyph, 16.).color(kind.color(crate::appearance::kit().dark))
}

const NEW_FILE: rune::Icon = rune::Icon {
    name: "explorer-new-file",
    view: 20.,
    body: r#"<path d="M11 2.5H4.5v15h7M11 2.5v5h4.5L11 2.5ZM15.5 7.5v3M15 12v6M12 15h6" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub(super) fn explorer_action(key: &str, label: &str, glyph: &'static rune::Icon) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .help(label)
        .focusable(true)
        .size(24., 28.)
        .center()
        .radius(5.)
        .hover(tone("overlay-simple-overlay-hover"))
        .press(tone("overlay-simple-overlay-pressed"))
        .child(icon(glyph, 16.).color(tone("icon-icon-base")))
}

fn folder(e: &Editor, mut out: El, dir: &str, depth: usize, width: f32) -> El {
    if let Some(form) = super::explorer::inline_form(e, dir, depth, width) {
        out = out.child(form);
    }
    if let Some(entries) = e.folders.get(dir) {
        for item in entries {
            let Some(path) = item["path"].as_str() else {
                continue;
            };
            let is_dir = item["kind"] == "directory";
            let open = e.expanded.contains(path);
            let badge = if is_dir {
                icon(file_icons::folder(path, open), 16.)
            } else {
                file_icon(path)
            };
            let indent = (depth as f32 * 12.).min((width - 80.).max(0.));
            let disclosure = is_dir.then(|| {
                icon(
                    if open {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    14.,
                )
                .color(tone("icon-icon-muted"))
                .pin(Some(2. + indent), Some(8.), None, None)
                .a11y_hidden()
            });
            let leaf = item["name"].as_str().unwrap_or(path);
            let leaf = if e.files.get(path).is_some_and(|f| f.dirty) {
                format!("{leaf} •")
            } else {
                leaf.to_owned()
            };
            let selected = e.tree_selection.paths.contains(path);
            let mut entry = row()
                .key(format!("entry/{path}"))
                .role("treeitem")
                .focus_selected(selected)
                .label(path)
                .focusable(true)
                .h(28.)
                .w_full()
                .center()
                .pl(if is_dir { 16. } else { 2. } + indent)
                .pr(if is_dir { 16. } else { 2. })
                .gap(3.)
                .radius(6.)
                .hover(tone("overlay-simple-overlay-hover"))
                .children(disclosure)
                .child(badge.a11y_hidden())
                .child(
                    text(leaf)
                        .min_w(0.)
                        .shrink()
                        .font(TextStyle::new(12., 500.).lh(16.))
                        .color(tone(if selected {
                            "text-text-base"
                        } else {
                            "text-text-muted"
                        }))
                        .truncate_fade(),
                );
            if selected {
                entry = entry.fill(tone("overlay-simple-overlay-pressed"));
            }
            if e.drop_dir
                .as_deref()
                .is_some_and(|d| d.is_empty() || d == path || path.starts_with(&format!("{d}/")))
            {
                entry = entry
                    .radius(0.)
                    .fill(tok::accent(4, crate::appearance::kit().dark).alpha(0.18));
            }
            let source = path.to_owned();
            entry = entry
                .drag_threshold(5.)
                .on_drag(move |s: &mut Workspace, g, tx| {
                    super::tree_selection::drag(s, &source, g, tx)
                });
            let dest = path.to_owned();
            let secondary = dest.clone();
            out = out.child(
                entry
                    .disabled(!is_dir && item["kind"] != "file")
                    .on_secondary_press(move |s: &mut Workspace, at, _| {
                        super::explorer::show(s, &secondary, is_dir, at);
                    })
                    .on_press_tx(move |s: &mut Workspace, tx| {
                        if super::tree_selection::click(s, &dest, tx) {
                            return;
                        }
                        s.editor.target = None;
                        s.editor.explorer.form = None;
                        if is_dir {
                            s.editor.selected = Some(dest.clone());
                            if !s.editor.expanded.remove(&dest) {
                                s.editor.expanded.insert(dest.clone());
                                request(s, json!({"op":"list","path":dest}));
                            }
                        } else {
                            open_file(s, &dest);
                        }
                    }),
            );
            if is_dir && open {
                out = folder(e, out, path, depth + 1, width);
            }
        }
    }
    out
}

fn document(e: &Editor, mut pane: El, path: &str, b: &Buffer) -> El {
    if let Some(image) = &b.image {
        return pane.child(image.view(path, false));
    }
    if let Some(data) = &b.gguf {
        return pane.child(super::gguf::view(path, data));
    }
    let a = path.to_owned();
    let t = a.clone();
    let mut bar = row()
        .w_full()
        .center_y()
        .gap(6.)
        .px(8.)
        .py(4.)
        .child(small(path).grow(1.).truncate());
    if e.dirty() > 0 {
        bar = bar.child(small(&format!("{} unsaved", e.dirty())));
    }
    if super::buffer::has_rich_view(path) {
        bar = bar.child(
            button(
                if b.preview { "Source" } else { "Preview" },
                "editor-toggle-preview",
            )
            .on_press(move |s: &mut Workspace| {
                if let Err(err) = s.editor.files.get_mut(&t).unwrap().toggle() {
                    s.editor.status = err.into();
                }
            }),
        );
    }
    if !b.preview {
        let id = path.to_owned();
        bar = bar.child(
            button("Find", "editor-find").on_press_tx(move |s: &mut Workspace, tx| {
                if let Some(b) = s.editor.files.get_mut(&id) {
                    super::find::open(b, tx);
                }
            }),
        );
    }
    bar = bar.child(
        button("Save", "editor-save")
            .disabled(!b.dirty || e.busy(path, "save"))
            .on_press(move |s: &mut Workspace| save(s, &a)),
    );
    pane = pane.child(bar.scroll_x());
    if !b.preview && b.review.is_none() {
        pane = pane.children(super::find::bar(b, path));
    }
    if e.discard.as_deref() == Some(path) {
        let close = path.to_owned();
        let saving = close.clone();
        pane = pane.child(
            row()
                .gap(5.)
                .px(8.)
                .child(small("Save changes before closing?"))
                .child(
                    button("Save and close", "editor-save-close")
                        .disabled(e.busy(path, "save"))
                        .on_press(move |s: &mut Workspace| {
                            s.editor.close_on_save = Some(saving.clone());
                            save(s, &saving);
                        }),
                )
                .child(button("Discard and close", "editor-discard-file").on_press(
                    move |s: &mut Workspace| {
                        s.editor
                            .request_action(&close, super::recovery::Action::Close)
                    },
                ))
                .child(
                    button("Keep editing", "editor-keep-file")
                        .on_press(|s: &mut Workspace| s.editor.discard = None),
                ),
        );
    }
    if b.conflict.is_some() {
        let k = path.to_owned();
        pane = pane.child(
            row()
                .px(8.)
                .gap(5.)
                .child(small("Disk version changed"))
                .child(
                    button("Discard edits and reload", "editor-reload-disk").on_press(
                        move |s: &mut Workspace| {
                            s.editor.request_action(&k, super::recovery::Action::Reload);
                        },
                    ),
                ),
        );
    }
    if let Some(review) = &b.review {
        use super::diff::Kind;
        let id = path.to_owned();
        let mut controls = row().w_full().gap(5.).px(8.).child(
            button("Back to file", "editor-back-from-diff").on_press(move |s: &mut Workspace| {
                if let Some(b) = s.editor.files.get_mut(&id) {
                    b.review = None;
                }
            }),
        );
        if b.conflict.is_some() {
            for (kind, label, key) in [
                (Kind::SavedToDisk, "Disk edits", "editor-incoming-diff"),
                (
                    Kind::DiskToWorking,
                    "My edits over disk",
                    "editor-rebase-diff",
                ),
            ] {
                let path = path.to_owned();
                controls =
                    controls.child(button(label, key).disabled(review.kind == kind).on_press(
                        move |s: &mut Workspace| {
                            if let Some(b) = s.editor.files.get_mut(&path) {
                                b.compare(kind);
                            }
                        },
                    ));
            }
            if review.kind == Kind::DiskToWorking {
                let id = path.to_owned();
                controls=controls.child(button("Keep my version for next save","editor-rebase").on_press(move |s:&mut Workspace|{
                    if let Some(b)=s.editor.files.get_mut(&id) && let Some(disk)=b.conflict.take(){
                        b.saved=disk["text"].as_str().unwrap_or_default().to_owned();
                        b.revision=disk["revision"].as_str().unwrap_or_default().to_owned();
                        b.review=None;b.changed();
                        s.editor.status="Working copy kept. Save to write it against the reviewed disk revision.".into();
                    }
                }));
            }
        }
        let title = match review.kind {
            Kind::DiskToWorking => "Disk → Working copy",
            Kind::SavedToDisk => "Saved → Disk",
        };
        let k = path.to_owned();
        return pane
            .child(controls)
            .child(review.diff.view(title, review.page, move |s, n| {
                if let Some(v) = s.editor.files.get_mut(&k).and_then(|b| b.review.as_mut()) {
                    v.page = n;
                }
            }));
    }
    if b.preview
        && let Some(data) = &b.data
    {
        return pane.child(data.view(path, &b.edit.text));
    }
    if b.preview
        && let Some(book) = &b.book
    {
        pane = pane.child(notebook_bar(e, path, b));
        let mut cells = col().w_full().gap(12.).padding(15.);
        for (i, cell) in book.doc["cells"].as_array().unwrap().iter().enumerate() {
            let selected = path.to_owned();
            let mut block = col()
                .w_full()
                .gap(4.)
                .padding(3.)
                .border(
                    1.,
                    if book.selected == Some(i) {
                        tone("border-border-base")
                    } else {
                        rune::Color::TRANSPARENT
                    },
                )
                .on_focus_within_change(move |s: &mut Workspace, focused, _| {
                    if focused
                        && let Some(book) = s
                            .editor
                            .files
                            .get_mut(&selected)
                            .and_then(|b| b.book.as_mut())
                        && i < book.cells.len()
                    {
                        book.selected = Some(i);
                    }
                });
            if cell["cell_type"] == "code" {
                let run = path.to_owned();
                block = block.child(
                    row().child(
                        button("▶", &format!("run/{i}"))
                            .label(format!("Run cell {}", i + 1))
                            .disabled(e.busy(path, "run") || e.busy(path, "shutdown"))
                            .on_press(move |s: &mut Workspace| kernel(s, &run, "run", Some(i))),
                    ),
                );
            }
            if cell["cell_type"] == "markdown" && book.editing_markdown != Some(i) {
                let path = path.to_owned();
                let content = multiline(&cell["source"]);
                let preview = if content.is_empty() {
                    small("Edit Markdown cell")
                } else {
                    Markdown::new(&content).build(crate::appearance::kit())
                };
                cells = cells.child(
                    block.child(
                        el().key(format!("markdown-cell/{i}"))
                            .role("button")
                            .label(format!("Edit Markdown cell {}", i + 1))
                            .focusable(true)
                            .w_full()
                            .min_h(32.)
                            .child(preview)
                            .on_press_tx(move |s: &mut Workspace, tx| {
                                if let Some(book) =
                                    s.editor.files.get_mut(&path).and_then(|b| b.book.as_mut())
                                {
                                    book.editing_markdown = Some(i);
                                    book.selected = Some(i);
                                }
                                tx.focus(format!("cell/{i}"), false);
                            }),
                    ),
                );
                continue;
            }
            let edit = path.to_owned();
            let on_blur = edit.clone();
            let changed = edit.clone();
            let completion_path = edit.clone();
            let before = super::indent::before(&book.cells[i]);
            let language = cell["metadata"]["vscode"]["languageId"]
                .as_str()
                .or(book.doc["metadata"]["language_info"]["name"].as_str())
                .or(book.doc["metadata"]["kernelspec"]["language"].as_str())
                .unwrap_or("python")
                .to_owned();
            let code = cell["cell_type"] == "code";
            let field = code_field(&book.cells[i]);
            let mut field = super::multi_text::field(field, path, Some(i), false)
                .key(format!("cell/{i}"))
                .label(format!("Edit cell {}", i + 1))
                .w_full()
                .min_h(32.)
                .padding(6.)
                .wrap()
                .by_line()
                .spellcheck(false)
                .on_edit(move |s: &mut Workspace| {
                    &mut s
                        .editor
                        .files
                        .get_mut(&edit)
                        .unwrap()
                        .book
                        .as_mut()
                        .unwrap()
                        .cells[i]
                })
                .on_focus_change(move |s: &mut Workspace, has, _| {
                    if !has
                        && let Some(book) = s
                            .editor
                            .files
                            .get_mut(&on_blur)
                            .and_then(|b| b.book.as_mut())
                        && book.editing_markdown == Some(i)
                    {
                        book.editing_markdown = None;
                    }
                })
                .on_input_change(move |s: &mut Workspace, _| {
                    s.editor.multi_text.clear();
                    let buffer = s.editor.files.get_mut(&changed).unwrap();
                    if code && let Some(book) = buffer.book.as_mut() {
                        super::indent::after_input(&mut book.cells[i], before, Some(&language));
                    }
                    buffer.update_cell(i);
                })
                .on_key_preview(move |s: &mut Workspace, ev, tx| {
                    s.editor.multi_text.key(ev);
                    super::notebook::keyboard(s, &completion_path, i, ev, tx)
                        || (code && super::notebook::editor_key(s, &completion_path, i, ev))
                        || s.editor
                            .files
                            .get_mut(&completion_path)
                            .is_some_and(|b| super::indent::cell_key(b, i, ev))
                });
            if cell["cell_type"] == "code" {
                let lang = cell["metadata"]["vscode"]["languageId"]
                    .as_str()
                    .or(book.doc["metadata"]["language_info"]["name"].as_str())
                    .or(book.doc["metadata"]["kernelspec"]["language"].as_str())
                    .or(Some("python"));
                field = field.spans(spans(lang, &book.cells[i].text, book.cells[i].focus));
            }
            block = block
                .child(col().w_full().child(field))
                .children(super::notebook_completion::choices(b, book, path, i));
            for (idx, output) in cell["outputs"].as_array().into_iter().flatten().enumerate() {
                if let Some(rendered) = super::output::render(e, book, i, idx, output) {
                    block = block.child(rendered);
                }
            }
            cells = cells.child(block);
        }
        return pane.child(
            col()
                .grow(1.)
                .min_h(0.)
                .w_full()
                .scroll(ScrollSpec::default())
                .child(cells),
        );
    }
    if b.preview {
        return pane.child(
            col()
                .grow(1.)
                .w_full()
                .min_h(0.)
                .padding(14.)
                .scroll(ScrollSpec::default())
                .child(Markdown::new(&b.edit.text).build(crate::appearance::kit())),
        );
    }
    let k = path.to_owned();
    let c = k.clone();
    let focus = k.clone();
    let key = k.clone();
    let before = super::indent::before(&b.edit);
    let field = super::multi_text::field(code_field(&b.edit), path, None, false)
        .wrap()
        .min_w(b.viewport.width(code_style()))
        .key("editor-source")
        .label(format!("Edit {path}"))
        .w_full()
        .grow(1.)
        .min_h(b.viewport.height())
        .padding(10.)
        .by_line()
        .spellcheck(false)
        .spans(b.viewport.paint(path, &b.edit.text))
        .text_highlights(super::find::highlights(b))
        .on_edit(move |s: &mut Workspace| s.editor.files.get_mut(&k).unwrap().editing())
        .on_input_change(move |s: &mut Workspace, _| {
            s.editor.multi_text.clear();
            let b = s.editor.files.get_mut(&c).unwrap();
            super::indent::after_input(&mut b.edit, before, rune_kit::syntax::lang_for_path(&c));
            b.note_change();
            b.changed();
        })
        .on_focus_change(move |s: &mut Workspace, has, _| {
            if has {
                s.editor.selection_file = Some(focus.clone());
            }
            if !has && let Some(b) = s.editor.files.get_mut(&focus) {
                b.finish_burst();
            }
        })
        .on_key_preview(move |s: &mut Workspace, ev, tx| shortcut(s, &key, ev, tx));
    let mut scroller = col()
        .key("code-one-source-scroll")
        .grow(1.)
        .w_full()
        .min_h(0.)
        .scroll_xy();
    if b.viewport.restore.replace(false) {
        let offset = b.viewport.scroll.get();
        scroller = scroller.on_layout_tx(move |_: &mut Workspace, _, tx| {
            tx.scroll_to_y("code-one-source-scroll", offset[1]);
            tx.scroll_to_x("code-one-source-scroll", offset[0]);
        });
    }
    let (line, column) = b.viewport.position(&b.edit.text, b.edit.focus);
    let lines = b.viewport.lines();
    pane.child(
        scroller
            .on_scroll_offset(b.viewport.watch(e.wake.clone()))
            .child({
                let paper = col()
                    .grow(1.)
                    .min_w(b.viewport.width(code_style()))
                    .child(field);
                row()
                    .w_full()
                    .pl(8.)
                    .min_h(b.viewport.height())
                    .child(b.viewport.gutter(code_style()))
                    .child(paper)
            }),
    )
    .child(
        small(&format!(
            "Ln {line}, Col {column}   ·   {lines} {}",
            if lines == 1 { "line" } else { "lines" }
        ))
        .key("editor-file-position")
        .px(10.)
        .py(3.),
    )
}

fn notebook_bar(e: &Editor, path: &str, b: &Buffer) -> El {
    let state = e
        .kernel_states
        .get(path)
        .map(String::as_str)
        .unwrap_or("checking");
    let running = e.busy(path, "run");
    let switching = e.busy(path, "shutdown");
    use super::notebook::{CellEdit, edit_button, more_actions};
    let book = b.book.as_ref().expect("notebook toolbar");
    let mut bar = row()
        .w_full()
        .flex_wrap()
        .center_y()
        .gap(3.)
        .px(6.)
        .py(3.)
        .child(
            edit_button(
                path,
                "+ Code",
                "nb/add-code",
                CellEdit::Add("code"),
                running,
            )
            .label("Insert code cell"),
        )
        .child(
            edit_button(
                path,
                "+ Markdown",
                "nb/add-markdown",
                CellEdit::Add("markdown"),
                running,
            )
            .label("Insert Markdown cell"),
        );
    let run = path.to_owned();
    bar = bar
        .child(
            button("Run All", "nb/run")
                .disabled(running || switching || state == "unavailable")
                .on_press(move |s: &mut Workspace| kernel(s, &run, "run", None)),
        )
        .child(edit_button(
            path,
            "Clear All Outputs",
            "nb/clear-all",
            CellEdit::ClearAll,
            running || book.cells.is_empty(),
        ));
    if running || state == "busy" {
        let path = path.to_owned();
        bar = bar.child(
            button("Interrupt", "nb/interrupt")
                .on_press(move |s: &mut Workspace| kernel(s, &path, "interrupt", None)),
        );
    }
    let current = path.to_owned();
    bar = bar.child(
        button("•••", "nb/more")
            .label("More notebook actions")
            .on_press(move |s: &mut Workspace| {
                if let Some(book) = s
                    .editor
                    .files
                    .get_mut(&current)
                    .and_then(|b| b.book.as_mut())
                {
                    book.more = !book.more;
                    s.editor.export_menu = false;
                }
            }),
    );
    bar = bar.child(super::notebook::kernel_button(e, path, book, state));
    let mut extra = row().w_full().flex_wrap().center_y().gap(4.).px(6.);
    for (label, op) in [("Restart kernel", "restart"), ("Shut down", "shutdown")] {
        let path = path.to_owned();
        extra = extra.child(
            button(label, &format!("nb/{op}"))
                .disabled(!matches!(state, "idle" | "busy") && !running)
                .on_press(move |s: &mut Workspace| kernel(s, &path, op, None)),
        );
    }
    if let Some(url) = &e.lab {
        let url = url.clone();
        extra = extra.child(button("Open JupyterLab", "editor-open-lab").on_press_tx(
            move |s: &mut Workspace, tx| {
                if let Err(err) = tx.open_url(&url) {
                    s.editor.status = err.to_string().into();
                }
            },
        ));
    } else {
        let k = path.to_owned();
        extra = extra.child(
            button("Start JupyterLab", "nb/lab")
                .disabled(b.dirty || state == "unavailable")
                .on_press(move |s: &mut Workspace| kernel(s, &k, "lab", None)),
        );
    }
    extra = extra.child(
        button("Export…", "nb/export")
            .on_press(|s: &mut Workspace| s.editor.export_menu = !s.editor.export_menu),
    );
    let status = if switching {
        "Closing previous kernel…"
    } else if running {
        "Kernel running"
    } else {
        match state {
            "stopped" => "Kernel not started",
            "idle" => "Kernel idle",
            "busy" => "Kernel running",
            "starting" => "Kernel starting",
            "unavailable" => {
                "JupyterLab unavailable. Install jupyterlab and ipykernel, or set CODE_ONE_JUPYTER_LAB."
            }
            "checking" => "Checking JupyterLab…",
            _ => "Kernel state unavailable",
        }
    };
    let mut area = col()
        .w_full()
        .child(bar)
        .children(super::notebook::kernel_choices(e, path, book));
    if book.more {
        area = area.child(extra).child(more_actions(e, path, b, state));
    }
    area = area.child(small(status).px(8.));
    if book.more && e.export_menu {
        let mut options = row().gap(4.).px(8.);
        for (label, format) in [("Python (.py)", "python"), ("HTML", "html"), ("PDF", "pdf")] {
            let k = path.to_owned();
            options=options.child(button(label,&format!("export/{format}")).disabled(e.busy(path,"export")).on_press(move|s:&mut Workspace|{
                if let Some(buf)=s.editor.files.get(&k){let req=json!({"op":"export","path":k,"text":buf.edit.text,"format":format});request(s,req);}
            }));
        }
        area = area.child(options);
    }
    area
}
pub(super) fn code_field(edit: &rune::TextEdit) -> El {
    let kit = crate::appearance::kit();
    let field = text_input(edit, code_style()).color(kit.c.text_base);
    if kit.dark {
        return field;
    }
    field.selection_style(
        rune::SelectionStyle::new(rune::color::hex("#a8cdf4").unwrap())
            .ink(rune::color::hex("#172a43").unwrap())
            .inactive(kit.c.layer_03, Some(kit.c.text_base)),
    )
}

pub(super) fn code_style() -> TextStyle {
    TextStyle::new(13., 440.)
        .lh(super::viewport::LINE_HEIGHT)
        .mono()
}
pub(super) fn shortcut(s: &mut Workspace, path: &str, ev: &KeyEvent, tx: &mut Tx) -> bool {
    s.editor.multi_text.key(ev);
    if (ev.mods.cmd || ev.mods.ctrl)
        && matches!(ev.key, Key::Home | Key::End)
        && let Some(buf) = s.editor.files.get(path)
    {
        tx.scroll_to_y(
            "code-one-source-scroll",
            if matches!(ev.key, Key::Home) {
                0.
            } else {
                buf.viewport.height()
            },
        );
    }
    if super::file_actions::shortcut(s, path, ev, tx) {
        return true;
    }
    if let Some(redo) = history::shortcut(ev) {
        let b = s.editor.files.get_mut(path).unwrap();
        b.finish_burst();
        if redo {
            b.edit.redo();
        } else {
            b.edit.undo();
        }
        b.changed();
        return true;
    }
    let b = s.editor.files.get_mut(path).unwrap();
    if rune_kit::syntax::lang_for_path(path).is_some() && matches!(ev.key, Key::Text(_)) {
        if super::editing_keys::skip_closer(&mut b.edit, ev) {
            return true;
        }
        if super::editing_keys::will_handle(&b.edit, ev, true)
            && super::editing_keys::handle(b.editing(), ev, true)
        {
            b.note_change();
            b.changed();
            return true;
        }
    }
    if let Some(edit) = b
        .indentation
        .plan(&b.edit, rune_kit::syntax::lang_for_path(path), ev)
    {
        b.finish_burst();
        edit.apply(&mut b.edit);
        b.changed();
        return true;
    }
    if let Some(edit) = super::indent::plan(&b.edit, rune_kit::syntax::lang_for_path(path), ev) {
        edit.apply(b.editing());
        b.note_change();
        b.changed();
        return true;
    }
    false
}
