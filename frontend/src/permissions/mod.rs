//! The host routes these requests exclusively as authenticated human UI commands. Only
//! the local desktop can request a second, native confirmation for unrestricted access.
use crate::Workspace;
use rune::{Cx, El, ScrollSpec, col, icon, row, text, tok};
use rune_theme_opencode::icons as glyph;
use serde_json::{Value, json};
mod confirm;
mod plans;
pub(crate) use confirm::dialog;

pub struct Permissions {
    task: Option<String>,
    mode: String,
    expanded: bool,
    confirm_unrestricted: Option<String>,
    editor_guarded: bool,
    busy: bool,
    reviews: Vec<Value>,
    diff: Option<(String, crate::editor::diff::ChangeSet, usize)>,
    error: String,
    plans: plans::Files,
}
impl Default for Permissions {
    fn default() -> Self {
        Self {
            task: None,
            mode: "build".into(),
            expanded: false,
            confirm_unrestricted: None,
            editor_guarded: false,
            busy: false,
            reviews: vec![],
            diff: None,
            error: String::new(),
            plans: Default::default(),
        }
    }
}
impl Permissions {
    pub(crate) fn set_waker(&mut self, wake: rune::Waker) {
        self.plans.images = Some(rune::ImageCache::new(wake));
    }
    pub(crate) fn choose_mode(&mut self) {
        self.expanded = true;
    }
    /// Capture this when creating a task; persist it through host.set_mode before starting its run.
    pub fn draft_mode(&self) -> &str {
        &self.mode
    }
    pub(crate) fn automatic(&self) -> bool {
        automatic_mode(&self.mode)
    }
    pub fn new_task(&mut self) {
        let images = self.plans.images.take();
        *self = Self::default();
        self.plans.images = images;
    }
    pub fn open(&mut self, task: &str) -> Value {
        self.editor_guarded = false;
        self.confirm_unrestricted = None;
        self.task = Some(task.to_owned());
        self.mode = "build".into();
        self.reviews.clear();
        self.plans.clear();
        self.diff = None;
        self.error.clear();
        self.expanded = false;
        self.busy = true;
        json!({"action":"tools.list","task":task})
    }
    pub fn receive(&mut self, v: Value) {
        if v["task"]
            .as_str()
            .is_some_and(|t| Some(t) != self.task.as_deref())
        {
            return;
        }
        self.busy = false;
        if let Some(e) = v["error"].as_str() {
            self.error = e.to_owned();
            return;
        }
        if v["task"].as_str() != self.task.as_deref() {
            return;
        }
        self.error.clear();
        if v["action"] == "tools.plan_read" {
            self.plans.document = Some(v);
            self.plans.source = false;
            return;
        }
        if v["action"] == "tools.preview" {
            if let (Some(id), Some(before), Some(after)) =
                (v["id"].as_str(), v["before"].as_str(), v["after"].as_str())
                && self
                    .reviews
                    .iter()
                    .any(|r| r["id"] == id && r["state"] == "pending")
            {
                self.diff = Some((
                    id.into(),
                    crate::editor::diff::ChangeSet::new(before, after),
                    0,
                ));
            }
            return;
        }
        self.plans.files = v["plans"].as_array().cloned().unwrap_or_default();
        self.mode = v["mode"].as_str().unwrap_or("build").into();
        self.reviews = v["reviews"].as_array().cloned().unwrap_or_default();
    }
    pub fn mode_view(&self, _cx: &mut Cx<Workspace>, editor: bool) -> El {
        let mut c = col().gap(4.).child(
            crate::composer::picker("agent-mode", None, mode_label(&self.mode), false)
                .disabled(self.busy)
                .on_press(|s: &mut Workspace| s.permissions.expanded = !s.permissions.expanded),
        );
        if self.expanded {
            let mut menu = crate::composer::menu("agent-mode", 200.)
                .role("menu")
                .modal(true, |s: &mut Workspace| s.permissions.expanded = false)
                .focus_return("agent-mode");
            for m in [
                "plan",
                "manual",
                "manual_no_approval",
                "build",
                "build_unrestricted",
            ] {
                let detail = mode_label(m);
                let selected = self.mode == m;
                let disabled = self.busy
                    || (editor && matches!(m, "build" | "build_unrestricted"))
                    || (m == "build_unrestricted"
                        && (cfg!(target_arch = "wasm32") || self.task.is_none()));
                let choice = crate::composer::choice(detail, &format!("agent-mode-{m}"), selected)
                    .disabled(disabled)
                    .opacity(if disabled { 0.4 } else { 1. });
                let choice = if m == "manual_no_approval" {
                    choice.help("Read any files and folders your OS account can access, without approvals. File writes remain disabled.")
                } else if editor && matches!(m, "build" | "build_unrestricted") {
                    choice.help("ai coding is disabled in editor mode. do it yourself!")
                } else {
                    choice
                };
                let choice = if disabled {
                    choice
                        .hover(rune::Color::TRANSPARENT)
                        .press(rune::Color::TRANSPARENT)
                } else {
                    choice.on_press(move |s: &mut Workspace| {
                        s.permissions.expanded = false;
                        if selected {
                            return;
                        }
                        if let Some(task) = s.permissions.task.clone() {
                            if m == "build_unrestricted" {
                                s.permissions.confirm_unrestricted = Some(task);
                            } else {
                                send(s, json!({"action":"tools.set_mode","task":task,"mode":m}));
                            }
                        } else if m != "build_unrestricted" {
                            s.permissions.mode = m.into();
                        }
                    })
                };
                menu = menu.child(choice);
            }
            c = c.child(menu);
        }
        c
    }
    pub fn review_view(&self, _cx: &mut Cx<Workspace>, editor: bool) -> El {
        let p = crate::appearance::palette();
        let mut area = col().w_full().min_w(0.).gap(12.);
        if !self.error.is_empty() {
            area = area.child(
                text(self.error.clone())
                    .role("alert")
                    .font(tok::type_::LABEL)
                    .color(p.text),
            );
        }
        for r in self
            .reviews
            .iter()
            .filter(|r| r["state"] == "pending" || r["state"] == "executing")
        {
            let id = r["id"].as_str().unwrap_or_default().to_owned();
            let task = self.task.clone();
            let name = match r["kind"].as_str() {
                Some("read_file") => "Read file",
                Some("inspect_path") => "Inspect local path",
                Some("edit_file") => "Replace file contents",
                Some("run_command") => "Run command",
                Some("git_read") => "Inspect Git",
                Some("web_search") => "Search the web",
                Some("fetch_url") => "Read webpage",
                Some("github_read") => "Read GitHub",
                Some("save_skill") => "Save project skill",
                Some("read_plan") => "Read plan document",
                Some("write_plan") => "Save plan document",
                _ => "Agent action",
            };
            let k = crate::appearance::kit();
            let mut card = col()
                .key(format!("approval-{id}"))
                .w_full()
                .min_w(0.)
                .padding(14.)
                .gap(10.)
                .radius(10.)
                .fill(k.c.layer_01)
                .border(1., k.c.border_base)
                .child(
                    row()
                        .gap(8.)
                        .items_center()
                        .child(
                            icon(
                                if r["kind"] == "run_command" {
                                    &glyph::TERMINAL
                                } else {
                                    &glyph::EDIT
                                },
                                16.,
                            )
                            .color(k.c.icon_accent),
                        )
                        .child(text(name).font(tok::type_::BODY).color(p.text)),
                )
                .child(note(mode_label(r["mode"].as_str().unwrap_or_default())))
                .child(
                    note(r["root"].as_str().unwrap_or_default())
                        .w_full()
                        .wrap_anywhere(),
                );
            if r["state"] == "executing" || automatic_mode(r["mode"].as_str().unwrap_or_default()) {
                area = area.child(card.child(note("Running…")));
                continue;
            }
            if let Some(destination) = r["destination"].as_str() {
                card = card.child(
                    note(format!("Result shared with {destination}"))
                        .w_full()
                        .wrap_anywhere(),
                );
            }
            let op = &r["proposal"];
            for field in ["query", "url", "endpoint", "operation", "reference"] {
                if let Some(value) = op[field].as_str() {
                    card = card.child(note(value).w_full().wrap_anywhere());
                }
            }
            if let Some(name) = op["name"].as_str() {
                card = card.child(note(format!(".opencode/skills/{name}/SKILL.md")));
            }
            if let Some(path) = op["path"].as_str() {
                card = card.child(note(path).w_full().wrap_anywhere());
            }
            if let Some(args) = op["args"].as_array() {
                let command = args
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|arg| {
                        if arg.chars().any(char::is_whitespace) || arg.contains(['\'', '\"']) {
                            serde_json::to_string(arg).unwrap_or_default()
                        } else {
                            arg.to_owned()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                card = card.child(
                    col()
                        .w_full()
                        .min_w(0.)
                        .max_h(144.)
                        .padding(10.)
                        .radius(6.)
                        .fill(k.c.bg_deep)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(
                            text(command)
                                .font(tok::type_::MONO_CAPTION)
                                .color(p.text)
                                .w_full()
                                .wrap_anywhere()
                                .selectable(true),
                        ),
                );
                if r["mode"] == "build_unrestricted" {
                    card=card.child(note("This command runs with your OS account and can access files outside this project."));
                }
            }
            if let Some(content) = op["content"].as_str() {
                if let Some(rev) = op["expected_revision"].as_str() {
                    card = card.child(note(format!("Revision {rev}")).w_full().wrap_anywhere());
                }
                card = card
                    .child(note(format!("New file contents • {} bytes", content.len())))
                    .child(
                        col()
                            .w_full()
                            .h(120.)
                            .scroll(ScrollSpec {
                                stick_bottom: false,
                            })
                            .child(
                                text(content.to_owned())
                                    .font(tok::type_::MONO_CAPTION)
                                    .color(p.text)
                                    .w_full()
                                    .wrap_anywhere()
                                    .selectable(true),
                            ),
                    );
            }
            if op["tool"] == "edit_file"
                && let Some(task) = &task
            {
                if let Some((current, diff, page)) = &self.diff
                    && current == &id
                {
                    card = card.child(col().h(250.).w_full().child(diff.view(
                        "Saved → Agent proposal",
                        *page,
                        |s, n| {
                            if let Some((_, _, page)) = &mut s.permissions.diff {
                                *page = n;
                            }
                        },
                    )));
                } else {
                    let task = task.clone();
                    let review = id.clone();
                    card = card.child(
                        btn("Review changes", &format!("review-changes/{id}"))
                            .disabled(self.busy)
                            .on_press(move |s: &mut Workspace| {
                                send(s, json!({"action":"tools.preview","task":task,"id":review}))
                            }),
                    );
                }
            }
            let allow = self.busy
                || (editor && matches!(r["mode"].as_str(), Some("build" | "build_unrestricted")))
                || (r["mode"] == "build_unrestricted" && cfg!(target_arch = "wasm32"));
            let mut actions = row().w_full().gap(8.).justify_end();
            for (a, caption, disabled) in [
                ("tools.refuse", "Decline", self.busy),
                ("tools.approve", "Approve once", allow),
            ] {
                let req = json!({"action":a,"task":task,"id":id});
                actions = actions.child(
                    rune_kit::Button::new(caption)
                        .variant(if a == "tools.approve" {
                            rune_kit::ButtonVariant::Submit
                        } else {
                            rune_kit::ButtonVariant::Neutral
                        })
                        .build(k)
                        .key(format!("{a}-{id}"))
                        .disabled(disabled)
                        .on_press(move |s: &mut Workspace| send(s, req.clone())),
                );
            }
            area = area.child(card.child(actions));
        }
        area.child(self.plans.view(self.task.as_deref(), self.busy))
    }
}
/// Layout changes, startup restoration, and opening another session all pass here.
/// Switching away from Build also invalidates old proposals in the host.
pub(crate) fn enforce_editor(s: &mut Workspace) -> bool {
    if !s.editor_layout {
        s.permissions.editor_guarded = false;
        return false;
    }
    s.permissions.confirm_unrestricted = None;
    if s.permissions.busy
        || s.permissions.editor_guarded
        || !matches!(s.permissions.mode.as_str(), "build" | "build_unrestricted")
    {
        return false;
    }
    s.permissions.editor_guarded = true;
    if let Some(task) = s.permissions.task.clone() {
        send(
            s,
            json!({"action":"tools.set_mode","task":task,"mode":"manual"}),
        );
    } else {
        s.permissions.mode = "manual".into();
    }
    true
}
fn send(s: &mut Workspace, r: Value) {
    if !s.permissions.busy {
        s.permissions.busy = true;
        s.permissions.error.clear();
        s.permissions_request(r);
    }
}
fn automatic_mode(mode: &str) -> bool {
    matches!(mode, "manual_no_approval" | "build_unrestricted")
}
fn mode_label(mode: &str) -> &'static str {
    match mode {
        "manual" => "Manual",
        "manual_no_approval" => "Manual: No approval",
        "plan" => "Plan",
        "build_unrestricted" => "Build: Unrestricted",
        _ => "Build",
    }
}
fn note(s: impl Into<String>) -> El {
    text(s.into())
        .font(tok::type_::LABEL)
        .color(crate::appearance::palette().text_secondary)
}
fn btn(label: &str, key: &str) -> El {
    rune_kit::Button::new(label)
        .variant(rune_kit::ButtonVariant::Neutral)
        .control_size(rune_kit::ControlSize::Regular)
        .build(crate::appearance::kit())
        .key(key)
}
