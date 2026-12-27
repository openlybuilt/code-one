//! The explorer context menu uses the same Rune overlay in the native and browser clients.
use super::{Editor, Workspace, open_file, request};
use rune::{El, PointerPress, TextEdit};
use rune_kit::{Menu, MenuEntry, MenuItem};
use serde_json::json;

mod name;
pub(super) use name::{form, inline_form};

#[derive(Default)]
pub(super) struct Explorer {
    pub menu: Option<(String, bool, PointerPress)>,
    open_with: bool,
    pub form: Option<Form>,
    pub clipboard: Option<(Vec<String>, bool)>,
    pub filter: TextEdit,
    pub search_open: bool,
    pub results: Vec<String>,
    pub limited: bool,
    pub compare: Option<String>,
    pub comparing: String,
    pub comparison: Option<(String, super::diff::ChangeSet, usize)>,
    pub side: Option<String>,
    pub history: Option<(String, String)>,
    pub narrow_tree: bool,
    pub narrow: bool,
    pub available_width: f32,
    pub due: Option<rune::time::Instant>,
    pub queried: String,
}

pub(super) struct Form {
    pub action: &'static str,
    pub parent: String,
    pub input: TextEdit,
    pub source: String,
    pub error: String,
    pub ticket: Option<String>,
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}
fn leaf(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}
fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.into()
    } else {
        format!("{dir}/{name}")
    }
}

pub(super) fn show(s: &mut Workspace, path: &str, dir: bool, at: PointerPress) {
    if !s.editor.tree_selection.paths.contains(path) {
        s.editor.tree_selection.only(path);
    }
    s.editor.selected = Some(path.into());
    s.editor.target = None;
    s.editor.explorer.form = None;
    s.editor.explorer.open_with = false;
    s.editor.explorer.menu = Some((path.into(), dir, at));
}

pub(super) fn perform(
    s: &mut Workspace,
    action: &'static str,
    path: &str,
    dir: bool,
    tx: &mut rune::Tx,
) {
    s.editor.explorer.menu = None;
    s.editor.explorer.open_with = false;
    match action {
        "open" => open_file(s, path),
        "source" | "defaultEditor" => super::open_file_as(s, path, Some(action == "defaultEditor")),
        #[cfg(not(target_arch = "wasm32"))]
        "reveal" | "openExternal" => request(s, json!({"op":action,"path":path})),
        "side" => super::side::open(s, path),
        "timeline" => {
            s.editor.explorer.history = Some((path.to_owned(), "Loading Git history…".into()));
            request(s, json!({"op":"timeline","path":path}));
        }
        "chat" => {
            if let Some(text) = s.editor.context_text(path) {
                if text.len() <= code_one_protocol::pastes::MAX_ATTACHMENT_BYTES {
                    let text = text.to_owned();
                    s.attach_workspace_text(path, &text);
                    s.show_panel(true);
                    s.remember();
                } else {
                    s.editor.status = "This file exceeds the 1 MiB text attachment limit.".into();
                }
            } else {
                request(
                    s,
                    json!({"op":"fileContext","path":path,"destination":s.context_destination()}),
                );
            }
        }
        "terminal" => {
            crate::terminal::open_at(s, if dir { path } else { parent(path) });
        }
        "relative" => tx.copy(s.editor.selected_paths(path).join("\n")),
        "absolute" => {
            let base = &s.editor.primary_path;
            let sep = if base.contains('\\') { '\\' } else { '/' };
            tx.copy(
                s.editor
                    .selected_paths(path)
                    .iter()
                    .map(|path| {
                        format!(
                            "{}{sep}{}",
                            base.trim_end_matches(['/', '\\']),
                            path.replace('/', &sep.to_string())
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }

        "selectCompare" => s.editor.explorer.compare = Some(path.to_owned()),
        "compare" => {
            if let Some(left) = s.editor.explorer.compare.clone() {
                let req = s
                    .editor
                    .track(json!({"op":"compareFiles","path":path,"from":left,
                   "left":s.editor.context_text(&left).is_none().then_some(&left),
                   "right":s.editor.context_text(path).is_none().then_some(path)}));
                s.editor.explorer.comparing = req["ticket"].as_str().unwrap().to_owned();
                s.editor_request(req);
            }
        }
        "cut" | "copy" => {
            s.editor.explorer.clipboard =
                Some((s.editor.tree_selection.roots(path), action == "cut"))
        }
        "paste" => {
            let Some((sources, cut)) = s.editor.explorer.clipboard.clone() else {
                return;
            };
            let dest = if dir { path } else { parent(path) };
            let mut actions = Vec::new();
            for source in sources {
                if cut && parent(&source) == dest {
                    continue;
                }
                let mut name = leaf(&source).to_owned();
                if !cut && parent(&source) == dest {
                    let original = std::path::Path::new(&name);
                    let stem = original
                        .file_stem()
                        .and_then(|v| v.to_str())
                        .unwrap_or(&name);
                    let ext = original
                        .extension()
                        .map(|x| format!(".{}", x.to_string_lossy()))
                        .unwrap_or_default();
                    let entries = s.editor.folders.get(dest);
                    for n in 1..=1000 {
                        let suffix = if n == 1 {
                            " copy".into()
                        } else {
                            format!(" copy {n}")
                        };
                        let next = format!("{stem}{suffix}{ext}");
                        if !entries.is_some_and(|rows| rows.iter().any(|v| v["name"] == next)) {
                            name = next;
                            break;
                        }
                    }
                }
                actions.push(json!({"op":if cut {"move"} else {"copyEntry"},"path":source,"target":join(dest,&name)}));
            }
            super::file_batch::begin(s, actions);
        }
        "newFile" | "newFolder" | "rename" => {
            if s.editor
                .explorer
                .form
                .as_ref()
                .is_some_and(|f| f.ticket.is_some())
            {
                return;
            }
            let name = if action == "rename" { leaf(path) } else { "" };
            let prefix = if dir && action != "rename" {
                path
            } else {
                parent(path)
            };
            let mut input = TextEdit::new(name);
            input.set_selection(0, name.len());
            s.editor.explorer.form = Some(Form {
                action,
                parent: prefix.into(),
                input,
                source: path.into(),
                error: String::new(),
                ticket: None,
            });
            if action != "rename" {
                s.editor.explorer.search_open = false;
                s.editor.explorer.filter = TextEdit::new("");
                s.editor.explorer.refresh();
                let mut ancestor = prefix;
                while !ancestor.is_empty() {
                    s.editor.expanded.insert(ancestor.into());
                    if !s.editor.folders.contains_key(ancestor) {
                        request(s, json!({"op":"list","path":ancestor}));
                    }
                    ancestor = parent(ancestor);
                }
            }
            tx.focus_when_shown("explorer-name", true);
        }
        "move" => {
            let target = if s.editor.tree_selection.roots(path).len() > 1 {
                parent(path)
            } else {
                path
            };
            s.editor.target = Some(TextEdit::new(target));
            tx.focus("editor-move-target", true);
        }
        "delete" => {
            let actions = s
                .editor
                .tree_selection
                .roots(path)
                .iter()
                .map(|path| json!({"op":"delete","path":path}))
                .collect();
            super::file_batch::begin(s, actions);
            tx.focus_when_shown("editor-tree", false);
        }
        "undoDelete" => {
            request(s, json!({"op":"undoDelete","path":""}));
            tx.focus_when_shown("editor-tree", false);
        }
        _ => (),
    }
}

impl Editor {
    pub(crate) fn context_layers(&self) -> Vec<El> {
        let mut layer = Vec::new();
        let Some((path, dir, point)) = &self.explorer.menu else {
            return layer;
        };
        let mut menu = Menu::new("explorer-context")
            .open(true)
            .at(point.x, point.y)
            .min_width(210.)
            .on_close(|s: &mut Workspace| s.editor.explorer.menu = None);
        let add = |m: Menu, action: &'static str, label: &'static str, on: bool| {
            let p = path.clone();
            let d = *dir;
            m.item(
                MenuItem::new(label)
                    .key(format!("explorer-{action}"))
                    .disabled(!on)
                    .danger(action == "delete")
                    .on_select_tx(move |s: &mut Workspace, tx| perform(s, action, &p, d, tx)),
            )
        };
        if *dir {
            menu = add(menu, "newFile", "New File…", true);
            menu = add(menu, "newFolder", "New Folder…", true);
        } else {
            menu = add(menu, "side", "Open to the Side", true);
            if super::buffer::has_rich_view(path) {
                let editors = [
                    ("source", "Text Editor"),
                    ("defaultEditor", "Default Editor"),
                ]
                .into_iter()
                .map(|(action, label)| {
                    let p = path.clone();
                    MenuEntry::item(
                        MenuItem::new(label)
                            .key(format!("explorer-{action}"))
                            .on_select_tx(move |s: &mut Workspace, tx| {
                                perform(s, action, &p, false, tx)
                            }),
                    )
                })
                .collect();
                menu = menu.item(
                    MenuItem::new("Open With…")
                        .key("explorer-open-with")
                        .submenu(editors, self.explorer.open_with)
                        .on_select(|s: &mut Workspace| s.editor.explorer.open_with = true)
                        .on_submenu(|s: &mut Workspace, open| s.editor.explorer.open_with = open),
                );
            } else {
                menu = add(menu, "open", "Open in Editor", true);
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if !*dir && code_one_protocol::external_document(path) {
                menu = add(menu, "openExternal", "Open in Default Application", true);
            }
            let label = if cfg!(target_os = "macos") {
                "Reveal in Finder"
            } else if cfg!(windows) {
                "Reveal in File Explorer"
            } else {
                "Reveal in File Manager"
            };
            menu = add(menu.separator(), "reveal", label, true);
        }
        menu = add(
            menu.separator(),
            "terminal",
            "Open in Integrated Terminal",
            true,
        );
        if !*dir {
            menu = add(menu, "timeline", "Open Timeline", true);
            menu = add(menu, "selectCompare", "Select for Compare", true);
            if self.explorer.compare.as_deref().is_some_and(|s| s != path) {
                menu = add(menu, "compare", "Compare with Selected", true);
            }
            menu = add(menu, "chat", "Add File to Chat", true);
        }
        if !path.is_empty() {
            menu = add(menu.separator(), "cut", "Cut", true);
            menu = add(menu, "copy", "Copy", true);
        }
        menu = add(menu, "paste", "Paste", self.explorer.clipboard.is_some());
        if !path.is_empty() {
            menu = add(
                menu.separator(),
                "absolute",
                "Copy Path",
                !self.primary_path.is_empty(),
            );
            menu = add(menu, "relative", "Copy Relative Path", true);
            menu = add(menu.separator(), "rename", "Rename…", true);
            menu = add(menu, "move", "Move…", true);
            menu = add(menu, "delete", "Delete", true);
        }
        if self.deleted.available() {
            menu = add(menu.separator(), "undoDelete", "Undo Delete", true);
        }
        menu.build(crate::appearance::kit(), &mut layer);
        layer
    }
}

impl Explorer {
    pub fn refresh(&mut self) {
        self.results.clear();
        self.queried.clear();
        self.limited = false;
        self.due = (!self.filter.text.trim().is_empty())
            .then(|| rune::time::Instant::now() + std::time::Duration::from_millis(150));
    }
}
pub(super) fn open_search(s: &mut Workspace, tx: &mut rune::Tx) {
    s.editor.explorer.search_open = true;
    tx.focus_when_shown("explorer-filter", true);
}
fn close_search(s: &mut Workspace, tx: &mut rune::Tx) {
    s.editor.explorer.search_open = false;
    s.editor.explorer.filter = TextEdit::new("");
    s.editor.explorer.refresh();
    tx.focus_when_shown("editor-tree", false);
}
pub(super) fn toggle_search(s: &mut Workspace, tx: &mut rune::Tx) {
    if s.editor.explorer.search_open {
        close_search(s, tx);
    } else {
        open_search(s, tx);
    }
}
pub fn filter(e: &Editor) -> Option<El> {
    use rune::{row, text_input, tok};
    if !e.explorer.search_open {
        return None;
    }
    Some(
        row()
            .w_full()
            .h(34.)
            .center_y()
            .px(8.)
            .gap(3.)
            .child(
                text_input(&e.explorer.filter, tok::type_::LABEL)
                    .key("explorer-filter")
                    .label("Search files")
                    .placeholder("Search files…", super::view::tone("text-text-faint"))
                    .single_line()
                    .grow(1.)
                    .min_w(0.)
                    .h(26.)
                    .px(5.)
                    .radius(4.)
                    .spellcheck(false)
                    .color(super::view::tone("text-text-base"))
                    .fill(super::view::tone("background-bg-base"))
                    .border(1., super::view::tone("border-border-focus"))
                    .on_edit(|s: &mut Workspace| &mut s.editor.explorer.filter)
                    .on_input_change(|s: &mut Workspace, _| s.editor.explorer.refresh())
                    .on_key_preview(|s: &mut Workspace, ev, tx| match ev.key {
                        rune::Key::Escape => {
                            close_search(s, tx);
                            true
                        }
                        rune::Key::Enter if !s.editor.explorer.filter.is_composing() => {
                            if let Some(path) = s.editor.explorer.results.first().cloned() {
                                close_search(s, tx);
                                open_file(s, &path);
                            }
                            true
                        }
                        _ => false,
                    }),
            )
            .child(
                super::view::explorer_action(
                    "explorer-close-search",
                    "Close file search",
                    &rune_theme_opencode::icons::CLOSE_SMALL,
                )
                .on_press_tx(close_search),
            ),
    )
}

pub fn matches(e: &Editor) -> Vec<El> {
    if e.explorer.queried != e.explorer.filter.text.trim() {
        return vec![super::view::small("Searching…")];
    }
    let mut rows = Vec::new();
    for path in &e.explorer.results {
        let id = path.clone();
        let menu = id.clone();
        let drag = id.clone();
        rows.push(
            rune::row()
                .key(format!("filtered/{path}"))
                .role("treeitem")
                .focus_selected(e.tree_selection.paths.contains(path))
                .label(path.clone())
                .focusable(true)
                .h(28.)
                .w_full()
                .gap(6.)
                .px(2.)
                .center()
                .radius(6.)
                .hover(super::view::tone("overlay-simple-overlay-hover"))
                .fill(if e.tree_selection.paths.contains(path) {
                    super::view::tone("overlay-simple-overlay-pressed")
                } else {
                    rune::Color::TRANSPARENT
                })
                .drag_threshold(5.)
                .on_drag(move |s: &mut Workspace, g, tx| {
                    super::tree_selection::drag(s, &drag, g, tx)
                })
                .child(super::view::file_icon(path))
                .child(super::view::small(path).min_w(0.).shrink().truncate_fade())
                .on_secondary_press(move |s: &mut Workspace, pt, _| show(s, &menu, false, pt))
                .on_press_tx(move |s: &mut Workspace, tx| {
                    if !super::tree_selection::click(s, &id, tx) {
                        close_search(s, tx);
                        open_file(s, &id);
                    }
                }),
        );
    }
    if rows.is_empty() {
        rows.push(super::view::small("No matching files"));
    }
    if e.explorer.limited {
        rows.push(super::view::small("Refine the search to see more files"));
    }
    rows
}

impl Workspace {
    fn context_destination(&self) -> serde_json::Value {
        json!([
            self.current.as_ref().map(|t| &t.task.id),
            self.current.as_ref().and_then(|t| t.last_user),
            self.projects.selected()
        ])
    }

    pub(crate) fn receive_editor(&mut self, value: serde_json::Value) {
        if value["op"] == "release" || self.receive_parked_editor(&value) {
            return;
        }
        if value["op"] != "fileContext" {
            let created = (value["op"] == "newFile"
                && value["error"].is_null()
                && value["workspace"] == self.editor.workspace
                && value["ticket"]
                    .as_str()
                    .is_some_and(|t| self.editor.pending.contains_key(t)))
            .then(|| value["value"]["target"].as_str().map(str::to_owned))
            .flatten();
            self.editor.receive(value);
            if let Some(path) = created {
                open_file(self, &path);
            }
            return;
        }
        let Some(ticket) = value["ticket"].as_str() else {
            return;
        };
        let Some(req) = self.editor.pending.remove(ticket) else {
            return;
        };
        if req["workspace"] != self.editor.workspace
            || req["destination"] != self.context_destination()
            || self.navigation.is_some()
        {
            return;
        }
        if let Some(error) = value["error"].as_str() {
            self.editor.status = error.to_owned().into();
        } else if let (Some(name), Some(text)) =
            (req["path"].as_str(), value["value"]["text"].as_str())
        {
            self.attach_workspace_text(name, text);
            self.show_panel(true);
            self.remember();
        }
    }
}
