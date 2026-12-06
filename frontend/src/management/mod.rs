//! Rune settings surfaces. The host supplies the selected project key, queues returned requests
//! through its authenticated command transport and forwards replies or {"error": "..."}.
mod deadline;
mod schedules;
mod skill_library;
mod tasks;

use crate::Workspace;
use rune::{El, TextEdit, col, el, row, text, text_input, tok};
use serde_json::{Value, json};

#[derive(Clone, Copy, Default, PartialEq)]
enum TaskTab {
    #[default]
    Todo,
    Overdue,
    Completed,
}

#[derive(Default, PartialEq)]
enum Page {
    #[default]
    Skills,
    Automations,
    Tasks,
}
#[derive(Default)]
pub struct Management {
    page: Page,
    project: Option<String>,
    snapshot: Value,
    busy: bool,
    error: String,
    confirm: Option<String>,
    name: TextEdit,
    path: TextEdit,
    skill_project: Option<String>,
    skill_project_menu: bool,
    register_picked: bool,
    #[cfg(not(target_os = "macos"))]
    skill_picker: bool,
    schedule: schedules::Form,
    before: Option<i64>,
    result: Value,
    task_list_name: TextEdit,
    task_title: TextEdit,
    task_list: String,
    task_due: TextEdit,
    deadline_picker: Option<deadline::Picker>,
    task_tab: TaskTab,
    task_status_menu: Option<String>,
    subtask_parent: Option<String>,
    subtask_title: TextEdit,
    expanded_tasks: std::collections::BTreeSet<String>,
}

impl Management {
    pub(crate) fn picked_registration(&mut self) -> Option<Value> {
        if !self.register_picked || self.page != Page::Skills || self.busy {
            return None;
        }
        self.register_picked = false;
        Some(self.prepare(json!({"action":"skills.register",
            "name":self.name.text.trim(),"path":self.path.text,
            "attach_project":self.skill_project})))
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn skill_picked(
        &mut self,
        project: Option<String>,
        path: Option<std::path::PathBuf>,
    ) -> Option<Value> {
        if self.page != Page::Skills || self.project != project {
            return None;
        }
        self.busy = false;
        path.map(|path| self.prepare(json!({"action":"skills.inspect","path":path})))
    }
    /// Call before opening a page, with the persistent id of the current project.
    pub fn set_project(&mut self, project: Option<String>) {
        if self.project != project {
            self.project = project;
            self.snapshot = Value::Null;
            self.schedule = Default::default();
            self.result = Value::Null;
            self.before = None;
            self.confirm = None;
        }
    }
    pub fn open_skills(&mut self) -> Value {
        self.page = Page::Skills;
        self.open()
    }
    pub fn open_automations(&mut self) -> Value {
        self.page = Page::Automations;
        self.open()
    }
    pub fn open_tasks(&mut self) -> Value {
        self.page = Page::Tasks;
        self.open()
    }
    fn open(&mut self) -> Value {
        self.snapshot = Value::Null;
        self.result = Value::Null;
        self.before = None;
        self.confirm = None;
        self.prepare(json!({"action":self.list_action()}))
    }
    fn list_action(&self) -> &'static str {
        match self.page {
            Page::Skills => "skills.list",
            Page::Automations => "automations.list",
            Page::Tasks => "tasks.list",
        }
    }
    fn prepare(&mut self, mut req: Value) -> Value {
        self.busy = true;
        self.error.clear();
        req["project"] = json!(self.project);
        req["before"] = json!(self.before);
        req
    }
    pub fn receive(&mut self, reply: Value) {
        if let Some(message) = reply["error"].as_str() {
            self.busy = false;
            self.error = message.to_owned();
            return;
        }
        let page = match self.page {
            Page::Skills => "skills",
            Page::Automations => "automations",
            Page::Tasks => "tasks",
        };
        if reply["page"] != page
            || reply["project"] != json!(self.project)
            || (self.page == Page::Automations && reply["before"] != json!(self.before))
        {
            return;
        }
        self.busy = false;
        self.error.clear();
        self.confirm = None;
        if matches!(
            reply["action"].as_str(),
            Some("skills.pick_file" | "skills.pick_folder" | "skills.inspect")
        ) {
            if let Some(path) = reply["picked"]["path"].as_str() {
                self.path = TextEdit::new(path);
                if self.name.text.trim().is_empty() {
                    self.name = TextEdit::new(string(&reply["picked"], "name"));
                }
                self.register_picked = true;
            }
            return;
        }
        match reply["action"].as_str() {
            Some("skills.register") => {
                self.name.clear();
                self.path.clear();
            }
            Some("automations.create") => {
                self.schedule = Default::default();
            }
            Some("automations.result") => {
                self.result = reply["result"].clone();
            }
            Some("tasks.create_list") => {
                self.task_list_name.clear();
                self.task_list = items(&reply, "lists")
                    .last()
                    .map(|list| string(list, "id").to_owned())
                    .unwrap_or_default();
                self.task_tab = TaskTab::Todo;
                self.deadline_picker = None;
                self.task_due.clear();
            }
            Some("tasks.delete_list") => {
                self.deadline_picker = None;
                self.task_due.clear();
            }
            Some("tasks.create_item") if reply["created_parent"].is_string() => {
                self.subtask_title.clear();
            }
            Some("tasks.create_item") => {
                self.task_title.clear();
                self.task_due.clear();
            }
            Some("tasks.set_due") => {
                self.task_due.clear();
                self.deadline_picker = None;
            }
            _ => {}
        }
        if self.page == Page::Tasks {
            if !items(&reply, "lists")
                .iter()
                .any(|list| string(list, "id") == self.task_list)
            {
                self.task_list = items(&reply, "lists")
                    .first()
                    .map(|list| string(list, "id").to_owned())
                    .unwrap_or_default();
            }
        }
        self.snapshot = reply;
    }
    pub fn view(&self, model_picker: Option<El>, overlays: &mut Vec<El>) -> El {
        let p = crate::appearance::palette();
        let title = match self.page {
            Page::Skills => "Skills",
            Page::Automations => "Automations",
            Page::Tasks => "Tasks",
        };
        let mut header = row()
            .w_full()
            .center_y()
            .gap(8.)
            .child(
                crate::settings::page_title(title)
                    .grow(1.)
                    .shrink()
                    .min_w(0.),
            )
            .children(if self.page == Page::Automations {
                model_picker
            } else {
                None
            });
        if self.page != Page::Tasks {
            header = header.child(
                button("Refresh", "management-refresh")
                    .disabled(self.busy)
                    .on_press(|s: &mut Workspace| {
                        send(s, json!({"action":s.management.list_action()}))
                    }),
            );
        }
        let mut scroll = col().w_full().gap(16.).child(header);
        if !self.error.is_empty() {
            scroll = scroll.child(text(self.error.clone()).role("alert").color(p.text));
        }
        if self.snapshot.is_null() && self.busy {
            scroll = scroll.child(label("Loading…"));
        }
        scroll = scroll.child(match self.page {
            Page::Skills => self.skills_view(overlays),
            Page::Automations => self.schedules_view(),
            Page::Tasks => self.tasks_view(overlays),
        });
        scroll
    }
}
fn send(s: &mut Workspace, req: Value) {
    if !s.management.busy {
        let req = s.management.prepare(req);
        s.management_request(req);
    }
}
fn button(label: &str, key: &str) -> El {
    let p = crate::appearance::palette();
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .w_fit()
        .center()
        .h(32.)
        .px(10.)
        .radius(6.)
        .fill(p.control_off)
        .hover(crate::appearance::kit().c.hover)
        .press(crate::appearance::kit().c.pressed)
        .child(text(label.to_owned()).font(tok::type_::LABEL).color(p.text))
}
fn label(value: impl Into<String>) -> El {
    text(value.into())
        .font(tok::type_::LABEL)
        .color(crate::appearance::palette().text_secondary)
}
fn title(value: impl Into<String>) -> El {
    text(value.into())
        .font(tok::type_::BODY)
        .color(crate::appearance::palette().text)
}
fn card() -> El {
    col()
        .w_full()
        .padding(16.)
        .gap(12.)
        .radius(8.)
        .fill(crate::appearance::palette().card)
}
fn field(
    state: &TextEdit,
    key: &str,
    caption: &str,
    hint: &str,
    busy: bool,
    get: fn(&mut Management) -> &mut TextEdit,
) -> El {
    let p = crate::appearance::palette();
    col().w_full().gap(6.).child(label(caption)).child(
        text_input(state, tok::type_::BODY)
            .key(key)
            .label(caption)
            .placeholder(hint, p.text_secondary)
            .w_full()
            .min_h(36.)
            .px(10.)
            .py(8.)
            .color(p.text)
            .fill(p.control_off)
            .radius(5.)
            .disabled(busy)
            .on_edit(move |s: &mut Workspace| get(&mut s.management)),
    )
}
fn items<'a>(snapshot: &'a Value, key: &str) -> &'a [Value] {
    snapshot[key]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}
fn string<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}
fn confirm_action(m: &Management, id: &str, initial: &str, confirmed: &str, req: Value) -> El {
    let key = format!("{}-{id}", string(&req, "action"));
    if m.confirm.as_deref() == Some(&key) {
        return row()
            .gap(6.)
            .child(
                button("Cancel", &format!("{key}-cancel"))
                    .on_press(|s: &mut Workspace| s.management.confirm = None),
            )
            .child(
                button(confirmed, &format!("{key}-confirm"))
                    .disabled(m.busy)
                    .on_press(move |s: &mut Workspace| send(s, req.clone())),
            );
    }
    button(initial, &key)
        .disabled(m.busy)
        .on_press(move |s: &mut Workspace| s.management.confirm = Some(key.clone()))
}
