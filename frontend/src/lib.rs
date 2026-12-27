mod activity;
mod appearance;
mod appearance_preferences;
mod composer;
mod editor;
mod error_dialog;
mod fork;
mod location;
mod management;
#[cfg(not(target_arch = "wasm32"))]
mod native;
mod new_drafts;
mod notice;
mod pasted_text;
mod permissions;
mod picked_file;
mod pictures;
mod projects;
mod providers;
mod reply_stream;
mod session_delete;
mod session_export;
mod session_import;
mod sessions;
mod settings;
mod shell;
mod sidebar;
mod terminal;
mod tool_groups;
mod transcript_find;
mod transcript_scroll;
#[cfg(target_arch = "wasm32")]
mod web;

use code_one_protocol::tasks::{Command, Conversation, Reply, Task};
use rune::{AppSpec, TextEdit, Tx, Waker};
use std::{
    collections::VecDeque,
    sync::mpsc::{self, Receiver, Sender},
    time::Duration,
};

enum Event {
    Redraw,
    #[cfg(target_os = "macos")]
    SkillPicked(Option<String>, Option<std::path::PathBuf>),
    FileContext(composer::PickedText),
    MarkdownFile(Result<Command, String>),
    ExportResult(Result<(), String>),
    #[cfg(not(target_arch = "wasm32"))]
    PreviewError(String),
    Connected(Result<Option<Reply>, String>),
    Reply(Box<Command>, Result<Reply, String>, bool),
}
#[derive(Default)]
pub struct Workspace {
    status: notice::Notice,
    blocking_error: Option<String>,
    sender: Option<Sender<Event>>,
    inbox: Option<Receiver<Event>>,
    wake: Option<Waker>,
    tasks: Vec<Task>,
    inbox_working: bool,
    location: location::Location,
    new_drafts: new_drafts::NewDrafts,
    inbox_offset: usize,
    project_offset: usize,
    recents_collapsed: bool,
    session_menu: Option<(String, Option<rune::PointerPress>)>,
    rename_session: Option<String>,
    deletion: session_delete::State,
    session_name: TextEdit,
    transcript_find: transcript_find::Find,
    transcript_scroll: transcript_scroll::Scroll,
    tool_groups: tool_groups::State,
    reveal_tail: bool,
    settings_filter: TextEdit,
    shortcuts: settings::shortcuts::Shortcuts,
    command_palette: Option<(TextEdit, usize)>,
    appearance: appearance_preferences::Preferences,
    settings_menu: bool,
    layout_menu: bool,
    compact_settings: bool,
    inbox_hidden: bool,
    narrow_window: bool,
    inbox_drawer: bool,
    archived: Vec<Task>,
    settings: Option<settings::Page>,
    providers: providers::Providers,
    permissions: permissions::Permissions,
    run: Option<code_one_protocol::tasks::Run>,
    reply_stream: reply_stream::Stream,
    now: f64,
    next_run_check: f64,
    watching: Option<(String, i64)>,
    management: management::Management,
    confirm_delete: Option<Option<String>>,
    current: Option<Conversation>,
    composer: TextEdit,
    composer_options: composer::Suggestions,
    file_mentions: composer::mentions::FileMentions,
    prompt_history: composer::history::History,
    fork: Option<fork::Fork>,
    pictures: pictures::Pictures,
    pasted: pasted_text::Pastes,
    saved_alternative: Option<String>,
    pending_archive: Option<String>,
    draft_retry_at: f64,
    #[cfg(not(target_arch = "wasm32"))]
    closing_for_draft: Option<bool>,
    #[cfg(target_arch = "wasm32")]
    draft_exit: web::DraftExit,
    session_revision: i64,
    exporting: bool,
    importing: bool,
    next_session_check: f64,
    editor_layout: bool,
    editor: editor::Editor,
    folders: editor::folders::Folders,
    terminal: terminal::Terminal,
    terminal_panel: bool,
    projects: projects::Projects,
    skill_names: Vec<String>,
    activity: Option<activity::Log>,
    unread: Vec<Task>,
    next_home: f64,
    agent_panel: bool,
    compact_agent_panel: bool,
    window_width: f32,
    panel_width: f32,
    compact_composer: bool,
    resizing_agent: bool,
    queue: VecDeque<Command>,
    busy: bool,
    connected: bool,
    navigation: Option<Option<String>>,
    intro: bool,
    intro_until: Option<f64>,
}
impl Workspace {
    fn permissions_request(&mut self, request: serde_json::Value) {
        self.request(Command::Permissions { request });
    }
    fn providers_request(&mut self, request: serde_json::Value) {
        self.send_command(Command::Providers { request }, false);
    }
    fn running(&self) -> bool {
        self.run.as_ref().is_some_and(|r| {
            matches!(r.state.as_str(), "running" | "awaiting_approval")
                && self.current.as_ref().is_some_and(|c| c.task.id == r.task)
        })
    }
    fn start_run(&mut self, task: String, message: Option<String>, id: String) {
        let Some((provider, model)) = self.providers.selection() else {
            self.status = "Choose a connected model to send this task.".into();
            return;
        };
        let observed = self
            .current
            .as_ref()
            .filter(|c| c.task.id == task && (message.is_some() || id != task))
            .map(|c| code_one_protocol::tasks::DraftVersion {
                draft: c.draft.clone(),
                last_user: c.last_user,
            });
        let request = code_one_protocol::tasks::RunRequest {
            editor_layout: self.editor_layout,
            observed,
            editor: self.agent_editor_context(&task),
            id,
            task,
            message,
            provider: Some(provider.into()),
            model: Some(model.into()),
            reasoning_effort: self.providers.reasoning_effort().map(str::to_owned),
            host: self.providers.selection_host().map(String::from),
        };
        self.request(Command::StartRun { request });
    }
    fn terminal_request(&mut self, action: serde_json::Value) {
        self.editor_request(serde_json::json!({"op":"terminal","action":action}));
    }
    fn editor_request(&mut self, request: serde_json::Value) {
        self.send_command(Command::Editor { request }, false);
    }
    fn projects_request(&mut self, request: serde_json::Value) {
        self.send_command(Command::Projects { request }, false);
    }
    fn management_request(&mut self, request: serde_json::Value) {
        self.request(Command::Management { request });
    }
    fn request(&mut self, cmd: Command) {
        self.queue.push_back(cmd);
        self.dispatch();
    }
    fn dispatch(&mut self) {
        if self.busy || !self.connected {
            return;
        }
        let Some(cmd) = self.queue.pop_front() else {
            return;
        };
        self.busy = true;
        self.send_command(cmd, true);
    }
    fn send_command(&self, cmd: Command, serial: bool) {
        let (Some(tx), Some(wake)) = (self.sender.clone(), self.wake.clone()) else {
            return;
        };
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::spawn(move || {
            let reply = native::command(&cmd).map_err(|e| e.to_string());
            let _ = tx.send(Event::Reply(Box::new(cmd), reply, serial));
            wake();
        });
        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            let reply = web::command(&cmd).await;
            let _ = tx.send(Event::Reply(Box::new(cmd), reply, serial));
            wake();
        });
    }
    fn create(&mut self) {
        if pictures::uploading(self) {
            self.status = "Finishing image attachment…".into();
            return;
        }
        composer::history::accept(self);
        if composer::mentions::pending(self) {
            return;
        }
        if self.saved_alternative.is_some() {
            return;
        }
        if !self.connected || self.wire().trim().is_empty() || self.running() {
            return;
        }
        if self.busy {
            if self.starting() {
                self.defer_new_send();
            }
            return;
        }
        if self.providers.selection().is_none() {
            self.status = "Select a connected model to send this task.".into();
            return;
        }
        self.status.clear();
        if let Some(task) = &self.current {
            if task.task.parked {
                self.request(Command::Promote {
                    id: task.task.id.clone(),
                    previous: task.draft.clone(),
                    text: self.wire().into_owned(),
                });
                return;
            }
            self.start_run(
                task.task.id.clone(),
                Some(self.wire().into_owned()),
                uuid::Uuid::new_v4().to_string(),
            );
            return;
        }
        self.defer_new_send();
        self.park();
    }
    fn save_draft(&mut self) {
        let Some(task) = self.current.as_ref() else {
            self.park();
            return;
        };
        if self.busy || self.saved_alternative.is_some() || task.draft == self.wire() {
            return;
        }
        self.request(Command::Draft {
            parked: task.task.parked,
            id: task.task.id.clone(),
            previous: task.draft.clone(),
            text: self.wire().into_owned(),
        });
    }
    fn panel_open(&self) -> bool {
        if self.narrow_window {
            self.compact_agent_panel
        } else {
            self.agent_panel
        }
    }
    fn show_panel(&mut self, open: bool) {
        if self.narrow_window {
            self.compact_agent_panel = open;
        } else {
            self.agent_panel = open;
        }
    }
    fn remember(&mut self) {
        let view = Command::Remember {
            pane: Some(code_one_protocol::tasks::Pane {
                open: self.agent_panel,
                width: if self.panel_width > 0. {
                    self.panel_width as u16
                } else {
                    400
                },
            }),
            selected: self.current.as_ref().map(|c| c.task.id.clone()),
            editor: self.editor_layout,
        };
        #[cfg(not(target_arch = "wasm32"))]
        self.request(view);
        #[cfg(target_arch = "wasm32")]
        if let Err(error) = web::remember_view(&view) {
            self.status = error.into();
        }
    }
    fn handle(&mut self, msg: Event) {
        match msg {
            Event::Redraw => {}
            #[cfg(target_os = "macos")]
            Event::SkillPicked(project, path) => {
                if let Some(request) = self.management.skill_picked(project, path) {
                    self.management_request(request);
                }
            }
            Event::FileContext(file) => {
                file.apply(self);
                self.finish_navigation();
            }
            Event::MarkdownFile(result) => match result {
                Ok(command) => self.send_command(command, false),
                Err(error) => {
                    self.importing = false;
                    self.status = error.into();
                }
            },
            Event::ExportResult(outcome) => {
                self.exporting = false;
                if let Err(error) = outcome {
                    self.status = error.into();
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Event::PreviewError(msg) => self.status = msg.into(),
            Event::Connected(Ok(initial)) => {
                self.connected = true;
                self.status.clear();
                self.next_home = self.now + 12.;
                if let Some(reply) = initial {
                    self.handle(Event::Reply(Box::new(Command::Bootstrap), Ok(reply), false));
                } else {
                    self.request(Command::Bootstrap);
                }
                let request = self.providers.refresh();
                self.providers_request(request);
            }
            Event::Connected(Err(e)) => self.status = e.into(),
            Event::Reply(cmd, reply, serial) => {
                if let Command::WatchRun { id, revision } = cmd.as_ref()
                    && self
                        .watching
                        .as_ref()
                        .is_some_and(|(key, n)| key == id && n == revision)
                {
                    self.watching = None;
                }
                if serial {
                    self.busy = false;
                }
                if let Command::ImportMarkdown { id, .. } = cmd.as_ref() {
                    self.importing = false;
                    match reply {
                        Ok(Reply::Saved) => {
                            self.inbox_drawer = false;
                            if self.editor_layout {
                                self.show_panel(true);
                            }
                            self.navigate(Some(id.clone()));
                            self.request(Command::List { archived: false });
                        }
                        Err(error) => self.status = error.into(),
                        _ => self.status = "Unexpected import response".into(),
                    }
                    return;
                }
                if let Command::Checkouts { project } = cmd.as_ref() {
                    location::receive(self, project, reply);
                    return;
                }
                if matches!(
                    cmd.as_ref(),
                    Command::DeleteSession { .. } | Command::UndoDeleteSession { .. }
                ) {
                    session_delete::receive(self, &cmd, reply);
                    return;
                }
                if matches!(
                    cmd.as_ref(),
                    Command::ForkSession { .. } | Command::ForkPoints { .. }
                ) {
                    fork::receive(self, &cmd, reply);
                    return;
                }
                if matches!(
                    cmd.as_ref(),
                    Command::PutPicture { .. } | Command::GetPicture { .. }
                ) {
                    pictures::receive(self, &cmd, reply);
                    self.finish_navigation();
                    return;
                }
                if let Command::FindText { id, ticket, .. } = cmd.as_ref() {
                    transcript_find::receive(self, id, *ticket, reply);
                    return;
                }
                if let Command::PromptHistory { ticket, .. } = cmd.as_ref() {
                    let data = reply.and_then(|r| match r {
                        Reply::PromptHistory(v) => Ok(v),
                        _ => Err("Unexpected prompt history response".into()),
                    });
                    composer::history::receive(self, *ticket, data);
                    return;
                }
                if let Command::FileMention { request } = cmd.as_ref() {
                    let value = reply.and_then(|r| match r {
                        Reply::FileMention(v) => Ok(v),
                        _ => Err("Unexpected file response".into()),
                    });
                    composer::mentions::receive(self, request, value);
                    return;
                }
                match reply {
                    Ok(
                        Reply::Checkouts(_)
                        | Reply::TextMatch(_)
                        | Reply::ForkPoints { .. }
                        | Reply::PictureSaved
                        | Reply::Picture(_)
                        | Reply::PromptHistory(_)
                        | Reply::FileMention(_),
                    ) => {}
                    Ok(Reply::SessionExport(_)) => {} // The export worker delivers ExportResult after writing the file.
                    Ok(Reply::Bootstrap(replies)) => {
                        for (request, reply) in code_one_protocol::tasks::bootstrap_requests()
                            .into_iter()
                            .zip(replies)
                        {
                            self.handle(Event::Reply(Box::new(request), Ok(reply), false));
                        }
                    }
                    Ok(Reply::Management(value)) => {
                        self.management.receive(value);
                        if let Some(request) = self.management.picked_registration() {
                            self.management_request(request);
                        }
                        self.request(Command::Home);
                    }
                    Ok(Reply::Permissions(value)) => {
                        let changed = matches!(cmd.as_ref(),Command::Permissions{request} if matches!(request["action"].as_str(),Some("tools.approve"|"tools.refuse"|"tools.set_mode"|"tools.arm")));
                        self.permissions.receive(value);
                        if changed && let Some(c) = &self.current {
                            self.request(Command::RefreshTask {
                                id: c.task.id.clone(),
                            });
                        }
                    }
                    Ok(Reply::Activity {
                        id,
                        text,
                        path,
                        details,
                        stats,
                    }) => activity::receive(self, &id, &text, path, details.map(|v| *v), stats),
                    Ok(Reply::Projects(value)) => {
                        let changed = value["action"] == "projects.select"
                            && value["selected"].as_str() != self.projects.selected().as_deref();
                        self.projects.receive(value);
                        self.location.invalidate();
                        if changed {
                            self.project_offset = 0;
                            self.navigate(None);
                        }
                    }
                    Ok(Reply::Home { skills, unread }) => {
                        self.skill_names = skills;
                        self.unread = unread;
                    }
                    Ok(Reply::Editor(value)) if value["domain"] == "terminal" => {
                        self.receive_terminal(value)
                    }
                    Ok(Reply::Editor(value)) => self.receive_editor(value),
                    Ok(Reply::Providers(value)) => self.providers.receive(value),
                    Ok(Reply::Run(run)) => {
                        let obsolete_watch = matches!(cmd.as_ref(),Command::WatchRun{id,..} if self.run.as_ref().is_none_or(|active|active.id!=*id));
                        if !obsolete_watch
                            && self.current.as_ref().is_some_and(|c| c.task.id == run.task)
                            && !self
                                .run
                                .as_ref()
                                .is_some_and(|r| r.id == run.id && r.revision > run.revision)
                        {
                            if let Command::StartRun { request } = cmd.as_ref()
                                && let Some(sent) = &request.message
                            {
                                if self.wire() == *sent {
                                    self.restore_wire("");
                                }
                                if let Some(c) = self.current.as_mut() {
                                    if c.draft == *sent {
                                        c.draft.clear();
                                    }
                                    let (text, parts) = code_one_protocol::pastes::render(sent);
                                    c.messages.push(code_one_protocol::tasks::Message {
                                        sequence: None,
                                        attachments: Some(parts),
                                        role: "user".into(),
                                        text: text.into_owned(),
                                    });
                                }
                            }
                            if (run.state == "awaiting_approval"
                                || self.run.as_ref().is_some_and(|r| {
                                    r.id == run.id && r.state == "awaiting_approval"
                                }))
                                && self
                                    .run
                                    .as_ref()
                                    .is_none_or(|r| r.id != run.id || r.state != run.state)
                            {
                                self.permissions_request(
                                    serde_json::json!({"action":"tools.list","task":run.task}),
                                );
                            }
                            let reload =
                                !matches!(run.state.as_str(), "running" | "awaiting_approval")
                                    && self.run.as_ref().is_some_and(|r| {
                                        r.id == run.id
                                            && matches!(
                                                r.state.as_str(),
                                                "running" | "awaiting_approval"
                                            )
                                    });
                            let task = run.task.clone();
                            self.reply_stream.receive(self.run.as_ref(), &run, self.now);
                            self.run = Some(run);
                            self.next_run_check = self.now;
                            if reload {
                                self.request(Command::RefreshTask { id: task });
                            }
                        }
                    }
                    Ok(Reply::Changes {
                        revision,
                        inbox,
                        current,
                    }) => self.receive_changes(cmd.as_ref(), revision, inbox, current),
                    Ok(Reply::Tasks(list)) => {
                        if matches!(cmd.as_ref(), Command::List { archived: true }) {
                            self.archived = list;
                        } else {
                            if let Some((id, _)) = &self.session_menu
                                && !list.iter().any(|t| &t.id == id)
                            {
                                self.session_menu = None;
                            }
                            if let Some(id) = &self.rename_session
                                && !list.iter().any(|t| &t.id == id)
                            {
                                self.rename_session = None;
                            }
                            if let Some(current) = &mut self.current
                                && let Some(task) = list.iter().find(|t| t.id == current.task.id)
                            {
                                current.task = task.clone();
                            }
                            self.inbox_working = list.iter().any(|t| t.running_since_ms.is_some());
                            self.tasks = list;
                        }
                    }
                    Ok(Reply::View {
                        selected,
                        editor,
                        pane,
                    }) => {
                        #[cfg(target_arch = "wasm32")]
                        let (selected, editor, pane) = match web::restore_view() {
                            Some(Command::Remember {
                                selected,
                                editor,
                                pane,
                            }) => (selected, editor, pane),
                            _ => (selected, editor, pane),
                        };
                        if let Some(pane) = pane {
                            self.agent_panel = pane.open;
                            self.panel_width = f32::from(pane.width);
                        }
                        self.editor_layout = editor;
                        if let Some(id) =
                            selected.filter(|id| self.tasks.iter().any(|t| &t.id == id))
                        {
                            self.request(Command::Open { id });
                        }
                    }
                    Ok(Reply::Conversation(conversation)) => {
                        let mut conversation = *conversation;
                        let parked = matches!(cmd.as_ref(), Command::Park { .. });
                        let promoted = matches!(cmd.as_ref(), Command::Promote { .. });
                        if promoted {
                            self.tasks.retain(|t| t.id != conversation.task.id);
                        }
                        if matches!(
                            cmd.as_ref(),
                            Command::Create { .. } | Command::Park { .. } | Command::Promote { .. }
                        ) && !self.tasks.iter().any(|t| t.id == conversation.task.id)
                        {
                            self.tasks.insert(0, conversation.task.clone());
                            if conversation.task.project.is_some() {
                                self.project_offset = 0;
                            } else {
                                self.inbox_offset = 0;
                            }
                        }
                        let same = self
                            .current
                            .as_ref()
                            .is_some_and(|c| c.task.id == conversation.task.id);
                        let created = matches!(
                            cmd.as_ref(),
                            Command::Create { .. } | Command::Promote { .. }
                        );
                        let passive = matches!(cmd.as_ref(), Command::RefreshTask { .. });
                        if passive && !same {
                            self.dispatch();
                            self.finish_navigation();
                            return;
                        }
                        if let Command::Promote { text, .. } = cmd.as_ref() {
                            if let Some(rest) = self.wire().strip_prefix(text).map(str::to_owned) {
                                self.restore_wire(&rest);
                            }
                            self.saved_alternative = None;
                        } else if same {
                            self.update_draft(&conversation.draft);
                            let before = self.current.as_ref().expect("same task");
                            conversation.draft = before.draft.clone();
                            if passive
                                && (before.newer.is_some() || self.transcript_find.shown(self))
                            {
                                conversation.messages = before.messages.clone();
                                conversation.older = before.older;
                                conversation.newer = before.newer;
                            }
                        } else {
                            self.transcript_scroll = Default::default();
                            if !parked {
                                self.restore_wire(&conversation.draft);
                            }
                            self.saved_alternative = None;
                            self.run = None;
                        }
                        self.folders.materialized(&conversation.task.id);
                        self.reset_new_id();
                        let latest = conversation.latest_run.clone();
                        let task = conversation.task.id.clone();
                        self.reveal_tail = !same
                            || matches!(
                                cmd.as_ref(),
                                Command::History {
                                    anchor: i64::MAX,
                                    older: true,
                                    ..
                                }
                            );
                        self.current = Some(conversation);
                        if !same {
                            let q = self.permissions.open(&task);
                            self.permissions_request(q);
                        }
                        if !same {
                            self.remember();
                        }
                        if created {
                            self.start_run(task.clone(), None, task);
                        } else if let Some(id) = latest
                            && self.run.as_ref().is_none_or(|r| r.id != id)
                        {
                            self.request(Command::ReadRun { id });
                        }
                    }
                    Ok(Reply::DeleteWindow { .. }) => {}
                    Ok(Reply::Saved) => {
                        match cmd.as_ref() {
                            Command::DiscardParked { id } => {
                                self.tasks.retain(|t| &t.id != id);
                                if self.current.as_ref().is_some_and(|t| &t.task.id == id) {
                                    self.restore_wire("");
                                    self.current = None;
                                    self.close_task();
                                }
                                self.request(Command::List { archived: false });
                            }
                            Command::Organize { .. } => {
                                self.request(Command::List { archived: false })
                            }
                            Command::Archive { id } => {
                                if self.current.as_ref().is_some_and(|c| c.task.id == *id) {
                                    self.close_task();
                                }
                                self.request(Command::List { archived: false });
                            }
                            Command::RestoreArchive { .. } | Command::DeleteArchived { .. } => {
                                self.confirm_delete = None;
                                self.request(Command::List { archived: true });
                                self.request(Command::List { archived: false });
                            }
                            _ => {}
                        }
                        if let Command::Draft { id, text, .. } = *cmd
                            && let Some(task) = self.current.as_mut()
                            && task.task.id == id
                        {
                            task.draft = text;
                        }
                    }
                    Err(e) => {
                        if matches!(
                            cmd.as_ref(),
                            Command::Park { .. } | Command::Promote { .. } | Command::Draft { .. }
                        ) {
                            self.cancel_new_send();
                        }
                        if let Command::StartRun { request } = cmd.as_ref()
                            && e == code_one_protocol::tasks::STALE_SEND
                        {
                            self.request(Command::RefreshTask {
                                id: request.task.clone(),
                            });
                        }
                        if let Command::Draft { id, .. } | Command::Promote { id, .. } =
                            cmd.as_ref()
                            && e == "The draft changed on another client"
                        {
                            self.request(Command::RefreshTask { id: id.clone() });
                            self.dispatch();
                            return;
                        }
                        if matches!(cmd.as_ref(), Command::Draft { .. } | Command::Park { .. }) {
                            self.draft_retry_at = self.now + 4.;
                        }
                        if matches!(cmd.as_ref(), Command::WatchRun { .. }) {
                            self.next_run_check = self.now + 2.;
                        }
                        if let Command::Permissions { request } = cmd.as_ref() {
                            self.permissions.receive(
                                serde_json::json!({"task":request["task"],"error":e.clone()}),
                            );
                        }
                        if matches!(cmd.as_ref(), Command::Projects { .. }) {
                            self.projects.receive(serde_json::json!({"error":e}));
                        }
                        if let Command::Editor { request } = cmd.as_ref() {
                            let mut failure = if request["op"] == "terminal" {
                                request["action"].clone()
                            } else {
                                request.clone()
                            };
                            failure["error"] = serde_json::json!(e);
                            if request["op"] == "terminal" {
                                self.receive_terminal(failure);
                            } else {
                                self.receive_editor(failure);
                            }
                        }
                        if matches!(cmd.as_ref(), Command::Providers { .. }) {
                            self.providers.failed();
                        }
                        if matches!(cmd.as_ref(), Command::Management { .. }) {
                            self.management.receive(serde_json::json!({"error":e}));
                        }
                        if e.starts_with("A project folder changed.")
                            || e.starts_with("Folder grant changed.")
                            || e.starts_with("The folder grant changed")
                        {
                            self.blocking_error = Some(e);
                            self.status.clear();
                        } else {
                            self.status = e.into();
                        }
                        self.navigation = None;
                        self.pending_archive = None;
                    }
                }
                self.dispatch();
                self.finish_navigation();
                self.finish_new_send();
            }
        }
    }
}

fn unix_seconds() -> u64 {
    #[cfg(target_arch = "wasm32")]
    {
        (web_sys::js_sys::Date::now() / 1000.) as u64
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| t.as_secs())
    }
}

fn setup(s: &mut Workspace, wake: Waker) {
    s.intro = true;
    s.agent_panel = true;
    s.appearance = appearance_preferences::Preferences::load();
    let (tx, rx) = mpsc::channel();
    s.inbox = Some(rx);
    s.sender = Some(tx.clone());
    s.wake = Some(wake.clone());
    // An image decoder can finish without another command or input event.
    // Tell poll that the view changed when a background editor surface wakes.
    let redraw: Waker = std::sync::Arc::new({
        let events = tx.clone();
        let wake = wake.clone();
        move || {
            if events.send(Event::Redraw).is_ok() {
                wake();
            }
        }
    });
    s.pictures.set_waker(redraw.clone());
    s.permissions.set_waker(redraw.clone());
    s.editor.set_waker(redraw);
    s.status = "Connecting…".into();
    #[cfg(not(target_arch = "wasm32"))]
    native::attach(tx, wake);
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move {
        let _ = tx.send(Event::Connected(web::connect().await.map(|()| None)));
        wake();
    });
}

fn poll(s: &mut Workspace, now: f64, tx: &mut Tx) -> bool {
    let interval = if s.inbox_working { 1. } else { 60. };
    let mut changed = !s.editor_layout
        && s.settings.is_none()
        && (s.now / interval).floor() != (now / interval).floor();
    if s.inbox_working && !s.editor_layout && s.settings.is_none() {
        tx.wake_after(Duration::from_secs(1));
    }
    s.now = now;
    if s.intro {
        let deadline = *s.intro_until.get_or_insert(now + 1.9);
        if now >= deadline {
            s.intro = false;
            s.intro_until = None;
            changed = true;
        } else {
            tx.wake_after(Duration::from_secs_f64((deadline - now).max(0.01)));
        }
    }
    changed |= session_delete::tick(s, tx);
    while let Some(event) = s.inbox.as_ref().and_then(|rx| rx.try_recv().ok()) {
        // Data wakes normally mount instantly. Fade only the first arriving reply,
        // leaving history refreshes, typing, and subsequent token updates undisturbed.
        if let Event::Reply(_, Ok(Reply::Run(run)), _) = &event
            && !run.text.is_empty()
            && s.current.as_ref().is_some_and(|c| c.task.id == run.task)
            && s.run
                .as_ref()
                .is_some_and(|before| before.id == run.id && before.text.is_empty() && s.running())
        {
            tx.animated();
        }
        s.handle(event);
        changed = true;
    }
    if let Some(run) = &s.run {
        changed |= s.reply_stream.tick(
            run,
            now,
            s.settings.is_none() && s.activity.is_none() && (!s.editor_layout || s.agent_panel),
            tx,
        );
    }
    tool_groups::remember_reply(s);
    changed |= s.status.tick(tx);
    changed |= s.editor.tick_notice(tx);
    if s.connected {
        changed |= projects::Projects::save_title(s);
    }
    if std::mem::take(&mut s.reveal_tail) {
        transcript_scroll::reveal(s, tx);
    }
    if changed && s.connected {
        pictures::refresh(s);
    }
    if s.connected {
        changed |= permissions::enforce_editor(s);
        changed |= s.sync_editor_folder(tx);
        location::tick(s);
        transcript_find::tick(s, tx);
        composer::history::tick(s, tx);
        composer::mentions::tick(s, tx);
    }
    let dirty = s.draft_dirty();
    #[cfg(target_arch = "wasm32")]
    let pending_pictures = pictures::uploading(s);
    #[cfg(target_arch = "wasm32")]
    s.draft_exit
        .update(dirty || pending_pictures || s.deletion.sending || s.folders.checkpoint_pending());
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(quit) = s.closing_for_draft {
        if s.saved_alternative.is_some() || s.draft_retry_at > now {
            s.closing_for_draft = None;
        } else if !dirty
            && !s.busy
            && !pictures::uploading(s)
            && !s.deletion.sending
            && !s.folders.checkpoint_pending()
        {
            s.closing_for_draft = None;
            if !s.editor.defer_exit(quit) {
                if quit {
                    tx.quit();
                } else {
                    tx.close_window();
                }
            }
        }
    }
    if dirty && s.saved_alternative.is_none() && now >= s.draft_retry_at {
        s.save_draft();
        if s.busy {
            tx.wake_after(Duration::from_millis(250));
        }
    }
    if s.connected && !s.busy && s.now >= s.next_session_check {
        s.next_session_check = s.now + 4.;
        s.request(Command::Changes {
            since: s.session_revision,
            current: s.current.as_ref().map(|c| c.task.id.clone()),
        });
    }
    tx.wake_after(Duration::from_secs(4));
    if s.connected && !s.busy && s.starting() && s.now >= s.next_home {
        s.next_home = s.now + 12.;
        s.request(Command::Home);
    }
    if s.starting() {
        tx.wake_after(Duration::from_secs(12));
    }
    s.editor.focus_opened_source(
        s.editor_layout && s.settings.is_none() && s.activity.is_none(),
        tx,
    );
    if s.connected
        && let Some(request) = s.editor.tick(
            tx,
            s.editor_layout
                && s.settings.is_none()
                && s.activity.is_none()
                && s.editor.shows_tree(),
        )
    {
        s.editor_request(request);
    }
    if s.connected && s.terminal_panel && s.editor_layout && s.settings.is_none() {
        changed |= s.terminal.cursor_tick(now, tx);
        if let Some(request) = s.terminal.tick(tx) {
            s.terminal_request(request);
        }
    }
    if let Some(request) = s.providers.monitor_if_due() {
        s.providers_request(request);
    }
    tx.wake_after(Duration::from_secs(60));
    if s.running()
        && let Some(run) = &s.run
    {
        let key = (run.id.clone(), run.revision);
        if s.watching.as_ref() != Some(&key) {
            if now >= s.next_run_check {
                s.watching = Some(key.clone());
                s.send_command(
                    Command::WatchRun {
                        id: key.0,
                        revision: key.1,
                    },
                    false,
                );
            } else {
                tx.wake_after(Duration::from_secs(2));
            }
        }
    }
    changed
}

pub fn app() -> AppSpec<Workspace> {
    AppSpec {
        fonts: appearance::FONTS,
        families: ("Manrope, Inter", "OpenMono"),
        setup: Some(setup),
        poll: Some(poll),
        // Modal dialogs block background previews; never let an unhandled Cmd+W close the window.
        on_key: Some(|_, event, _| event.edit_command() == Some('w')),
        ..AppSpec::new("Code: One", (1280., 800.), Workspace::default, shell::view)
    }
}

pub fn rune_app() -> rune::App<Workspace> {
    let smoothing = match rune::FontSmoothing::default() {
        // Match the reference's CoreText weight from the first frame on a Mac or its browser.
        rune::FontSmoothing::On => rune::FontSmoothing::Off,
        mode => mode,
    };
    rune::App::new(app()).font_smoothing(smoothing)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn run_desktop() {
    fn defer(s: &mut Workspace, quit: bool) -> bool {
        if s.deletion.sending || s.folders.checkpoint_pending() {
            s.closing_for_draft = Some(quit);
            return true;
        }
        if s.draft_dirty() || pictures::uploading(s) {
            s.settings = None;
            s.activity = None;
            if s.editor_layout {
                s.show_panel(true);
            }
            if s.saved_alternative.is_some() {
                s.status = "Choose which draft to keep before closing.".into();
            } else {
                s.closing_for_draft = Some(quit);
                s.save_draft();
            }
            return true;
        }
        let dirty = s.editor.defer_exit(quit);
        if dirty {
            s.settings = None;
            s.activity = None;
            s.editor_layout = true;
        }
        dirty
    }
    if std::env::args_os().len() == 1 {
        native::prefetch();
    }
    let mut app = rune_app()
        .titlebar(rune::Titlebar::new(shell::TITLEBAR_HEIGHT))
        .chrome(rune::Chrome {
            full_size_content: true,
            traffic_lights: Some((20., 25.)),
            drag_regions: true,
        })
        .tab_visits_controls(true);
    #[cfg(target_os = "macos")]
    {
        use rune::MenuItem;
        let shortcut = |key: &str| key.parse().expect("static macOS menu shortcut");
        app = app
            .menu_item(
                MenuItem::new("Save", editor::menu_save)
                    .id("code-one.save")
                    .menu("File")
                    .key_equivalent(shortcut("mod+s")),
            )
            .menu_item(
                MenuItem::new("Save a Copy…", editor::menu_save_copy)
                    .id("code-one.save-copy")
                    .menu("File")
                    .key_equivalent(shortcut("mod+shift+s")),
            )
            .menu_item(
                MenuItem::new("Find…", editor::menu_find)
                    .id("code-one.find")
                    .menu("Edit")
                    .key_equivalent(shortcut("mod+f")),
            )
            .menu_item(
                MenuItem::new("Review Edits", editor::menu_review_edits)
                    .id("code-one.review-edits")
                    .menu("Edit"),
            )
            .menu_item(
                MenuItem::new("Compare with Disk", editor::menu_compare_disk)
                    .id("code-one.compare-disk")
                    .menu("Edit"),
            )
            .menu_item(
                MenuItem::new("Show Terminal", editor::menu_show_terminal)
                    .id("code-one.show-terminal")
                    .menu("Terminal"),
            )
            .menu_item(
                MenuItem::new("New Terminal", editor::menu_new_terminal)
                    .id("code-one.new-terminal")
                    .menu("Terminal"),
            );
    }
    app.on_close_request(|s, _| {
        if defer(s, false) {
            rune::CloseResponse::Defer
        } else {
            rune::CloseResponse::Close
        }
    })
    .on_quit_request(|s, _| {
        if defer(s, true) {
            rune::QuitResponse::Defer
        } else {
            rune::QuitResponse::Quit
        }
    })
    .run();
}
