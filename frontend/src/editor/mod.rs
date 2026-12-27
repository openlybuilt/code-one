mod buffer;
mod context;
mod data;
mod deleted;
pub(crate) mod diff;
mod drag;
mod editing_keys;
mod exit;
mod explorer;
mod file_actions;
pub(crate) use file_actions::close_shortcut;
mod file_batch;
mod find;
pub(crate) mod folders;
mod gguf;
mod history;
mod image;
mod indent;
mod indent_lex;
mod indent_selection;
mod multi_text;
mod notebook;
mod notebook_completion;
mod output;
mod recovery;
mod save_copy;
pub(crate) mod selection;
mod session;
mod side;
mod tab_order;
mod tree_refresh;
mod tree_selection;
mod view;
mod viewport;
use crate::Workspace;
use buffer::Buffer;
use rune::{El, TextEdit, Tx, time::Instant};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Default)]
pub struct Editor {
    explorer: explorer::Explorer,
    tree_refresh: tree_refresh::Refresh,
    copy_result: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    session: session::SessionState,
    exit: exit::Exit,
    wake: Option<rune::Waker>,
    images: std::cell::OnceCell<rune::ImageCache>,
    folder_checked: bool,
    workspace: String,
    agent_scope: Option<String>,
    name: String,
    primary_path: String,
    root: usize,
    folders: BTreeMap<String, Vec<Value>>,
    expanded: BTreeSet<String>,
    files: BTreeMap<String, Buffer>,
    active: Option<String>,
    status: crate::notice::Notice,
    selected: Option<String>,
    tree_selection: tree_selection::Selection,
    batch: file_batch::Batch,
    multi_text: multi_text::Gesture,
    target: Option<TextEdit>,
    deleted: deleted::History,
    discard: Option<String>,
    close_on_save: Option<String>,
    drop_dir: Option<String>,
    pending: HashMap<String, Value>,
    last_read: String,
    focus_opened_source: bool,
    selection_file: Option<String>,
    lab: Option<String>,
    kernel_states: HashMap<String, String>,
    notebook_advance: Option<(String, usize, bool)>,
    export_menu: bool,
}

pub(crate) fn quick_open(s: &mut Workspace, tx: &mut rune::Tx) {
    s.editor_layout = true;
    s.editor.explorer.narrow_tree = true;
    if s.narrow_window {
        s.show_panel(false);
    }
    s.remember();
    if s.editor.grant().is_none() {
        view::choose(s, tx);
    }
    explorer::open_search(s, tx);
}
impl Editor {
    pub fn set_waker(&mut self, wake: rune::Waker) {
        self.wake = Some(wake);
    }
    pub fn tick(&mut self, tx: &mut Tx, tree_visible: bool) -> Option<Value> {
        self.advance_after_kernel(tx);
        self.close_poll(tx);
        if let Some(rx) = &self.copy_result
            && let Ok(result) = rx.try_recv()
        {
            self.status = result.unwrap_or_else(|e| e).into();
            self.copy_result = None;
        }
        if let Some(due) = self.explorer.due {
            if let Some(left) = due.checked_duration_since(Instant::now()) {
                tx.wake_after(left);
            } else if !self.pending.values().any(|v| v["op"] == "filterFiles") {
                self.explorer.due = None;
                let query = self.explorer.filter.text.trim();
                if !query.is_empty() {
                    return Some(self.track(json!({"op":"filterFiles","query":query})));
                }
            }
        }
        if let Some(request) = self.batch_request() {
            return Some(request);
        }
        if let Some(request) = self.recovery_tick(tx) {
            return Some(request);
        }
        self.view_tick(tx).or_else(|| {
            if tree_visible {
                self.refresh_tree_tick(tx)
            } else {
                None
            }
        })
    }
    pub(super) fn track(&mut self, mut req: Value) -> Value {
        let id = uuid::Uuid::new_v4().to_string();
        req["workspace"] = json!(self.workspace);
        req["root"] = json!(self.root);
        req["ticket"] = json!(id);
        if req["op"] == "read" && req["side"] != true {
            self.last_read = id.clone();
        }
        self.pending.insert(id, req.clone());
        req
    }

    pub(super) fn tick_notice(&mut self, tx: &mut rune::Tx) -> bool {
        self.status.tick(tx)
    }

    pub(super) fn primary_source_visible(&self) -> bool {
        self.explorer.comparison.is_none()
            && self
                .active
                .as_ref()
                .and_then(|path| self.files.get(path))
                .is_some_and(|b| !b.preview && b.image.is_none() && b.review.is_none())
    }

    pub(super) fn context_text(&self, path: &str) -> Option<&str> {
        self.files
            .get(path)
            .filter(|b| b.image.is_none())
            .map(|buf| buf.edit.text.as_str())
    }

    pub fn grant(&self) -> Option<(&str, usize)> {
        (!self.workspace.is_empty()).then_some((self.workspace.as_str(), self.root))
    }
    pub fn shows_tree(&self) -> bool {
        !self.workspace.is_empty()
            && self.exit.requested.is_none()
            && (!self.explorer.narrow || self.explorer.narrow_tree)
    }

    pub fn view(&self, footer: Option<El>) -> El {
        view::editor(self, footer)
    }

    pub fn receive(&mut self, response: Value) {
        let ticket = response["ticket"].as_str().unwrap_or_default();
        let request = self.pending.remove(ticket).unwrap_or(Value::Null);
        self.batch.ack(ticket, !response["error"].is_null());
        let op = response["op"].as_str().unwrap_or_default();
        if matches!(op, "draftPut" | "draftPart" | "draftDrop") {
            if response["workspace"] == self.workspace {
                let path = string(&response, "path");
                self.recovery_reply(&path, &response, &request);
            }
            return;
        }
        if op == "viewSet" {
            return;
        }
        if let Some(old) = response["workspace"].as_str()
            && old != self.workspace
        {
            return;
        }
        if op == "timeline" {
            if let Some((path, report)) = &mut self.explorer.history
                && response["path"] == *path
            {
                *report = response["error"]
                    .as_str()
                    .or(response["value"].as_str())
                    .unwrap_or("Git history unavailable")
                    .into();
            }
            return;
        }
        if let Some(err) = response["error"].as_str() {
            if let Some(form) = &mut self.explorer.form
                && form.ticket.as_deref() == Some(ticket)
            {
                form.ticket = None;
                form.error = err.into();
                return;
            }
            if op == "kernelStatus"
                && let Some(path) = response["path"].as_str()
            {
                self.kernel_states.insert(path.into(), "unknown".into());
            }
            if op == "read" && request["preferredPreview"].is_boolean() && self.last_read != ticket
            {
                return;
            }
            if op == "kernels"
                && let Some(book) = response["path"]
                    .as_str()
                    .and_then(|p| self.files.get_mut(p))
                    .and_then(|b| b.book.as_mut())
            {
                book.catalog = notebook::Catalog::Closed;
            }
            self.status = err.into();
            if ticket.is_empty() {
                self.pending.clear();
                self.batch = Default::default();
            }
            return;
        }
        let path = response["path"].as_str().unwrap_or_default();
        let value = &response["value"];
        if op == "refreshTree" {
            self.refresh_tree_reply(value);
            return;
        }
        if matches!(op, "delete" | "undoDelete") {
            self.deleted_reply(op, path, value);
            return;
        }
        match op {
            "grant" | "pick" | "restoreFolder" if !value.is_null() => {
                let wake = self.wake.clone();
                let search_open = self.explorer.search_open;
                *self = Self {
                    folder_checked: true,
                    wake,
                    ..Default::default()
                };
                self.explorer.search_open = search_open;
                self.workspace = string(value, "id");
                self.agent_scope = value["agentScope"].as_str().map(str::to_owned);
                self.name = string(value, "name");
                self.primary_path = string(value, "primaryPath");
                self.restore_tabs(&value["view"]);
                self.recover_paths(&value["drafts"]);
                self.folders.insert(String::new(), array(value, "entries"));
            }
            "filterFiles"
                if request["query"].as_str() == Some(self.explorer.filter.text.trim()) =>
            {
                self.explorer.results = value["paths"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                self.explorer.limited = value["limited"] == true;
                self.explorer.queried = self.explorer.filter.text.trim().to_owned();
            }
            "compareFiles" if ticket == self.explorer.comparing => {
                let left = string(&request, "from");
                let right = string(&request, "path");
                let a = self.context_text(&left).or(value["left"].as_str());
                let b = self.context_text(&right).or(value["right"].as_str());
                if let (Some(a), Some(b)) = (a, b) {
                    self.explorer.comparison =
                        Some((format!("{left} → {right}"), diff::ChangeSet::new(a, b), 0));
                }
            }
            "newFile" | "newFolder" | "copyEntry" => {
                if self
                    .explorer
                    .form
                    .as_ref()
                    .is_some_and(|f| f.ticket.as_deref() == Some(ticket))
                {
                    self.explorer.form = None;
                }
                if let Some(entries) = value["entries"].as_array() {
                    self.folders
                        .insert(string(value, "parent"), entries.clone());
                }
                self.selected = value["target"].as_str().map(str::to_owned);
                self.explorer.refresh();
            }
            "list" => {
                if let Some(items) = value.as_array() {
                    self.folders.insert(path.into(), items.clone());
                }
            }
            "read" => {
                if value["gguf"].is_object() {
                    let mut b = Buffer::open(path, "", "");
                    b.preview = true;
                    b.gguf = Some(value["gguf"].clone());
                    self.files.insert(path.into(), b);
                    self.recall_file(path);
                    if self.last_read == ticket {
                        self.active = Some(path.into());
                        self.status.clear();
                    }
                    return;
                }
                if value["image"].is_string() {
                    match image::Preview::open(self, value) {
                        Ok(image) => {
                            let mut b = Buffer::open(path, "", "");
                            b.preview = true;
                            b.image = Some(image);
                            self.files.insert(path.into(), b);
                            self.recall_file(path);
                            if self.last_read == ticket {
                                self.active = Some(path.into());
                                self.status.clear();
                            }
                        }
                        Err(err) => self.status = err.into(),
                    }
                    return;
                }
                if let (Some(text), Some(rev)) =
                    (value["text"].as_str(), value["revision"].as_str())
                {
                    self.files.entry(path.into()).or_insert_with(|| {
                        let mut b = Buffer::open(path, text, rev);
                        b.recovered(value);
                        b
                    });
                    self.recall_file(path);
                    if self.last_read == ticket {
                        self.active = Some(path.into());
                        self.status = if value["missing"] == true {
                            "Recovered draft. The original file is missing. Save will create it without replacing any file.".into()
                        } else if value["disk"].is_object() {
                            "Recovered unsaved changes. The file also changed on disk.".into()
                        } else if value["recovery"]["copies"].as_u64().unwrap_or(0) > 1 {
                            "Multiple recovery copies. Save or discard this copy, then reopen the file for the next one.".into()
                        } else if value["recovery"].is_object() {
                            "Recovered unsaved changes".into()
                        } else {
                            String::new().into()
                        };
                        if let Some(preview) = request["preferredPreview"].as_bool() {
                            self.choose_view(path, preview);
                        }
                    }
                }
            }
            "readDisk" => {
                if let Some(buf) = self.files.get_mut(path)
                    && value["text"].is_string()
                    && value["revision"].is_string()
                {
                    buf.draft.missing = false;
                    buf.conflict = (value["revision"] != buf.revision).then(|| value.clone());
                    buf.compare(diff::Kind::DiskToWorking);
                }
            }
            "save" => {
                let close_after = self.close_on_save.as_deref() == Some(path);
                if close_after {
                    self.close_on_save = None;
                }
                if let Some(buf) = self.files.get_mut(path) {
                    if value["status"] == "conflict" {
                        buf.conflict = Some(value["current"].clone());
                        buf.compare(diff::Kind::DiskToWorking);
                        self.status = "File changed on disk. Your edits are still open.".into();
                    } else if let (Some(rev), Some(text)) =
                        (value["revision"].as_str(), request["text"].as_str())
                    {
                        buf.saved_draft();
                        buf.saved = text.into();
                        buf.revision = rev.into();
                        buf.changed();
                        buf.conflict = None;
                        buf.review = None;
                        self.status = "Saved".into();
                        if close_after && !buf.dirty {
                            self.close_file(path);
                        }
                    }
                }
            }
            "run" => {
                self.kernel_states.insert(path.into(), "idle".into());
                if let Some(buf) = self.files.get_mut(path) {
                    if request["text"].as_str() != Some(buf.edit.text.as_str()) {
                        self.status =
                            "Cell results arrived after another edit. Run again to update outputs."
                                .into();
                    } else if let Err(e) = buf.apply_results(value) {
                        self.status = e.into();
                    } else {
                        if let (Some(origin), Some(insert)) =
                            (request["cell"].as_u64(), request["insertBelow"].as_bool())
                        {
                            self.notebook_advance =
                                Some((path.to_owned(), origin as usize, insert));
                        }
                        self.status = "Execution finished".into();
                    }
                }
            }
            "export" => {
                self.export_menu = false;
                self.status = format!("Exported {}", string(value, "path")).into();
                if let Some(rows) = value["entries"].as_array() {
                    self.folders.insert(string(value, "parent"), rows.clone());
                }
            }
            "complete" => {
                if let Some(status) = self
                    .files
                    .get_mut(path)
                    .and_then(|b| notebook_completion::receive(b, &request, value))
                {
                    self.status = status.into();
                }
            }
            "kernels" => {
                if let Some(book) = self.files.get_mut(path).and_then(|b| b.book.as_mut())
                    && matches!(book.catalog, notebook::Catalog::Loading)
                {
                    book.catalog =
                        notebook::Catalog::Ready(value.as_array().cloned().unwrap_or_default());
                }
            }
            "kernelStatus" => {
                self.kernel_states
                    .insert(path.into(), string(value, "state"));
            }
            "lab" => self.lab = value.as_str().map(str::to_string),
            "interrupt" | "restart" | "shutdown" => {
                self.status = match op {
                    "interrupt" => "Interrupt sent",
                    "restart" => "Kernel restarted",
                    _ => "Kernel shut down",
                }
                .into();
                if op != "interrupt" {
                    self.kernel_states.insert(
                        path.into(),
                        if op == "restart" { "idle" } else { "stopped" }.into(),
                    );
                }
                self.lab = None;
                if let Some(spec) = request.get("selectSpec")
                    && let Some(buffer) = self.files.get_mut(path)
                {
                    self.status = buffer
                        .select_kernel(spec)
                        .map(|()| "Kernel selected".to_owned())
                        .unwrap_or_else(|e| e)
                        .into();
                }
            }
            "move" | "trash" => {
                if self
                    .explorer
                    .form
                    .as_ref()
                    .is_some_and(|f| f.ticket.as_deref() == Some(ticket))
                {
                    self.explorer.form = None;
                }
                self.explorer.refresh();
                if let Some((sources, true)) = &mut self.explorer.clipboard {
                    sources.retain(|source| source != path);
                    if sources.is_empty() {
                        self.explorer.clipboard = None;
                    }
                }
                if let Some(target) = value["target"].as_str() {
                    self.relocate(path, Some(target));
                } else {
                    self.relocate(path, None);
                }
                if let Some(warning) = value["recoveryWarning"].as_str() {
                    self.status =
                        format!("File moved. Its recovery copy could not be moved: {warning}")
                            .into();
                }
                self.target = None;
                self.selected = self.tree_selection.paths.iter().next_back().cloned();
                if let Some(entries) = value["directories"].as_object() {
                    for (dir, rows) in entries {
                        if let Some(rows) = rows.as_array() {
                            self.folders.insert(dir.clone(), rows.clone());
                        }
                    }
                }
            }
            _ => (),
        }
    }

    fn relocate(&mut self, path: &str, target: Option<&str>) {
        let mapped = |p: &str| {
            if p == path {
                target.map(str::to_string)
            } else if let Some(suffix) = p.strip_prefix(&format!("{path}/")) {
                target.map(|t| format!("{t}/{suffix}"))
            } else {
                Some(p.into())
            }
        };
        self.explorer.history = self
            .explorer
            .history
            .take()
            .and_then(|(p, report)| mapped(&p).map(|m| (m, report)));
        self.explorer.side = self.explorer.side.take().and_then(|p| mapped(&p));
        self.selection_file = self.selection_file.take().and_then(|p| mapped(&p));
        self.explorer.compare = self.explorer.compare.take().and_then(|p| mapped(&p));
        self.explorer.clipboard = self
            .explorer
            .clipboard
            .take()
            .map(|(paths, cut)| (paths.iter().filter_map(|p| mapped(p)).collect(), cut));
        self.tree_selection.paths = self
            .tree_selection
            .paths
            .iter()
            .filter_map(|p| mapped(p))
            .collect();
        self.selected = self.selected.take().and_then(|p| mapped(&p));
        self.move_tab_records(mapped);
        for (key, mut buf) in std::mem::take(&mut self.files) {
            if let Some(k) = mapped(&key) {
                buf.path.clone_from(&k);
                buf.rebase_pending_checkpoint();
                buf.reindex();
                self.files.insert(k, buf);
            }
        }
        self.active = self.active.take().and_then(|p| mapped(&p));
        self.expanded = std::mem::take(&mut self.expanded)
            .into_iter()
            .filter_map(|p| mapped(&p))
            .collect();
        for (key, rows) in std::mem::take(&mut self.folders) {
            if let Some(k) = mapped(&key) {
                let rows = rows
                    .into_iter()
                    .filter_map(|mut row| {
                        let path = mapped(row["path"].as_str()?)?;
                        row["path"] = json!(path);
                        Some(row)
                    })
                    .collect();
                self.folders.insert(k, rows);
            }
        }
    }

    fn close_file(&mut self, path: &str) {
        self.forget_tab(path);
        self.files.remove(path);
        if self.explorer.side.as_deref() == Some(path) {
            self.explorer.side = None;
        }
        if self.active.as_deref() == Some(path) {
            self.select_remaining_tab();
            self.selected = self.active.clone();
            self.lab = None;
            self.status.clear();
        }
        if self.selection_file.as_deref() == Some(path) {
            self.selection_file = self.active.clone();
        }
        if self.discard.as_deref() == Some(path) {
            self.discard = None;
        }
    }

    fn dirty(&self) -> usize {
        self.files.values().filter(|f| f.dirty).count()
    }
    fn busy(&self, path: &str, op: &str) -> bool {
        self.pending
            .values()
            .any(|p| p["path"] == path && p["op"] == op)
    }
}

fn array(v: &Value, key: &str) -> Vec<Value> {
    v[key].as_array().cloned().unwrap_or_default()
}
fn string(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_owned()
}
fn request(s: &mut Workspace, req: Value) {
    if matches!(
        req["op"].as_str(),
        Some("move" | "trash" | "delete" | "undoDelete")
    ) && (!s.editor.pending.is_empty() || s.editor.batch.active())
    {
        s.editor.status = "Wait for the current file operation to finish.".into();
        return;
    }
    let req = s.editor.track(req);
    s.editor_request(req);
}

impl Editor {
    pub(super) fn focus_opened_source(&mut self, visible: bool, tx: &mut rune::Tx) {
        if std::mem::take(&mut self.focus_opened_source) && visible {
            tx.focus_when_shown("editor-source", false);
        }
    }
    fn choose_view(&mut self, path: &str, preview: bool) {
        let Some(b) = self.files.get_mut(path) else {
            return;
        };
        if b.preview != preview
            && let Err(e) = b.toggle()
        {
            self.status = e.into();
            return;
        }
        b.review = None;
        self.focus_opened_source = !preview;
    }
}
fn open_file(s: &mut Workspace, path: &str) {
    open_file_as(s, path, None);
}
fn open_file_as(s: &mut Workspace, path: &str, preview: Option<bool>) {
    s.editor.focus_opened_source = false;
    s.editor.explorer.comparison = None;
    s.editor.explorer.comparing.clear();
    s.editor.explorer.narrow_tree = false;
    s.editor.selected = Some(path.into());
    s.editor.tree_selection.only(path);
    s.editor.selection_file = Some(path.into());
    s.editor.export_menu = false;
    if path.to_ascii_lowercase().ends_with(".ipynb") {
        request(s, json!({"op":"kernelStatus","path":path}));
    }

    s.editor.discard = None;
    s.editor.status.clear();
    s.editor.lab = None;
    if let Some(buf) = s.editor.files.get(path) {
        buf.viewport.restore.set(true);
        s.editor.last_read.clear();
        s.editor.active = Some(path.into());
        if let Some(preview) = preview {
            s.editor.choose_view(path, preview);
        }
    } else {
        let mut req = json!({"op":"read","path":path});
        if let Some(preview) = preview {
            req["preferredPreview"] = json!(preview);
        }
        request(s, req);
    }
}
fn save(s: &mut Workspace, path: &str) {
    if s.editor.busy(path, "save") {
        return;
    }
    s.editor.request_action(path, recovery::Action::Save);
}

pub(crate) fn menu_find(s: &mut Workspace, tx: &mut rune::Tx) {
    let Some(path) = s.editor.active.clone() else {
        return;
    };
    if let Some(buffer) = s.editor.files.get_mut(&path) {
        find::open(buffer, tx);
    }
}

pub(crate) fn menu_save(s: &mut Workspace, _: &mut rune::Tx) {
    if let Some(path) = s.editor.active.clone() {
        save(s, &path);
    }
}

pub(crate) fn menu_save_copy(s: &mut Workspace, tx: &mut rune::Tx) {
    if let Some(path) = s.editor.active.clone() {
        save_copy::choose(s, &path, tx);
    }
}

pub(crate) fn menu_review_edits(s: &mut Workspace, _: &mut rune::Tx) {
    if let Some(path) = &s.editor.active
        && let Some(buffer) = s.editor.files.get_mut(path)
    {
        buffer.compare(diff::Kind::DiskToWorking);
    }
}

pub(crate) fn menu_compare_disk(s: &mut Workspace, _: &mut rune::Tx) {
    if let Some(path) = s.editor.active.clone() {
        let request = s.editor.track(json!({"op":"readDisk","path":path}));
        s.editor_request(request);
    }
}

pub(crate) fn menu_show_terminal(s: &mut Workspace, _: &mut rune::Tx) {
    s.editor_layout = true;
    s.terminal_panel = true;
}

pub(crate) fn menu_new_terminal(s: &mut Workspace, _: &mut rune::Tx) {
    s.editor_layout = true;
    super::terminal::open_at(s, "");
}
fn kernel(s: &mut Workspace, path: &str, op: &str, cell: Option<usize>) {
    kernel_request(s, path, op, cell, None);
}
fn kernel_request(
    s: &mut Workspace,
    path: &str,
    op: &str,
    cell: Option<usize>,
    insert_below: Option<bool>,
) {
    if s.editor.busy(path, "shutdown") {
        return;
    }
    if let Some(buf) = s.editor.files.get(path) {
        if op == "lab" && buf.dirty {
            s.editor.status = "Save your notebook before opening it in JupyterLab.".into();
            return;
        }
        let name = buf
            .book
            .as_ref()
            .and_then(|b| b.doc["metadata"]["kernelspec"]["name"].as_str())
            .unwrap_or("python3");
        let (operation, range) = match op {
            "above" | "below" => ("run", Some(op)),
            _ => (op, None),
        };
        let mut req = json!({"op":operation,"path":path,"kernel":name,"cell":cell});
        if let Some(insert) = insert_below {
            req["insertBelow"] = json!(insert);
        }
        if let Some(range) = range {
            req["cell"] = json!({"range":range,"index":cell});
        }
        if operation == "run" {
            req["text"] = json!(buf.edit.text);
            s.editor.status = "Running notebook…".into();
        }
        request(s, req);
    }
}

#[cfg(test)]
mod open_with_tests {
    use super::*;

    #[test]
    fn a_late_open_with_read_cannot_change_the_newer_view_or_its_status() {
        let mut e = Editor::default();
        let mut old = e.track(json!({"op":"read","path":"old.md","preferredPreview":false}));
        let mut gone = e.track(json!({"op":"read","path":"gone.md","preferredPreview":false}));
        let mut current = e.track(json!({"op":"read","path":"current.md","preferredPreview":true}));
        current["value"] = json!({"text":"# current","revision":"1"});
        old["value"] = json!({"text":"# old","revision":"1"});
        gone["error"] = json!("File has moved");
        e.receive(current);
        e.receive(old);
        e.receive(gone);
        assert_eq!(e.active.as_deref(), Some("current.md"));
        assert!(e.files["current.md"].preview);
        assert!(e.files["old.md"].preview);
        assert!(!e.focus_opened_source);
        assert!(e.status.is_empty());
    }
}
