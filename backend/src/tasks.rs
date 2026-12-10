mod changes;
mod deletion;
mod find;
mod fork;
mod markdown_import;
mod parked;
mod review;
mod sent_attachments;
#[cfg(test)]
mod tests;
mod time;
use axum::{Json, extract::State, http::StatusCode};
use code_one_protocol::tasks::{Command, Conversation, Message, Reply, Task};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub struct Store(
    Arc<Mutex<Connection>>,
    Arc<code_one_backend::editor_api::EditorApi>,
    crate::runs::Jobs,
    Arc<std::sync::OnceLock<std::sync::mpsc::SyncSender<()>>>,
    Arc<std::path::PathBuf>,
    Arc<code_one_backend::tools::Host>,
    std::sync::mpsc::SyncSender<()>,
);
type Failure = (StatusCode, String);
fn db_error(e: rusqlite::Error) -> Failure {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}
fn invalid(msg: &str) -> Failure {
    (StatusCode::BAD_REQUEST, msg.to_owned())
}
fn missing() -> Failure {
    (StatusCode::NOT_FOUND, "Task does not exist".into())
}

impl Store {
    pub fn open_database(
        root: &Path,
    ) -> Result<Connection, Box<dyn std::error::Error + Send + Sync>> {
        let mut db = Connection::open(root.join("code-one.sqlite"))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.execute_batch("PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS task(id TEXT PRIMARY KEY,title TEXT NOT NULL,draft TEXT NOT NULL DEFAULT '',archived INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS message(sequence INTEGER PRIMARY KEY,task_id TEXT NOT NULL REFERENCES task(id) ON DELETE CASCADE,role TEXT NOT NULL,body TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS app_view(slot INTEGER PRIMARY KEY CHECK(slot=1), selected TEXT REFERENCES task(id) ON DELETE SET NULL,editor INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS app_panel(slot INTEGER PRIMARY KEY CHECK(slot=1),open INTEGER NOT NULL,width INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS task_inbox(task TEXT PRIMARY KEY REFERENCES task(id) ON DELETE CASCADE, pinned INTEGER NOT NULL DEFAULT 0, unread INTEGER NOT NULL DEFAULT 0);
            CREATE INDEX IF NOT EXISTS message_task ON message(task_id,sequence);
            CREATE INDEX IF NOT EXISTS sent_message_recent ON message(sequence DESC,task_id) WHERE role='user';")?;
        sent_attachments::upgrade(&mut db)?;
        code_one_backend::todos::init(&db)?;
        code_one_backend::skills::init(&db)?;
        code_one_backend::automations::init(&db)?;
        code_one_backend::projects::init(&db)?;
        code_one_backend::migration::init(&db)?;
        code_one_backend::tools::schema(&db)?;
        code_one_backend::images::init(&db)?;
        parked::init(&db)?;
        fork::init(&db)?;
        time::schema(&mut db)?;
        deletion::init(&db)?;
        Ok(db)
    }
    pub fn open(root: &Path) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let db = Self::open_database(root)?;
        crate::runs::init(&db)?;
        changes::init(&db)?;
        let ms = chrono::Utc::now().timestamp_millis();
        code_one_backend::automations::recover_interrupted(&db, i64::MAX, ms)?;
        code_one_backend::tools::recover(&db)?;
        let logs = root.join("activity");
        let dirty = crate::activity::init(&db, &logs)?;
        time::record(&db)?;
        let db = Arc::new(Mutex::new(db));
        if !dirty.is_empty() {
            let storage = db.clone();
            let folder = logs.clone();
            std::thread::spawn(move || {
                for id in dirty {
                    let Ok(db) = storage.lock() else { break };
                    if let Err(e) = crate::activity::sync(&db, &folder, &id) {
                        eprintln!("Activity export remains pending: {e}");
                    }
                }
            });
        }
        let jobs = crate::runs::Jobs::default();
        let logs = Arc::new(logs);
        let tools = Arc::new(code_one_backend::tools::Host::default());
        let deletion = deletion::worker(db.clone(), jobs.clone(), logs.clone(), tools.clone());
        Ok(Self(
            db,
            Arc::default(),
            jobs,
            Arc::default(),
            logs,
            tools,
            deletion,
        ))
    }

    pub fn start_scheduler(&self) {
        self.3
            .get_or_init(|| crate::scheduler::start(self.0.clone()));
    }
    fn run_from(&self, command: Command, native: bool) -> Result<Reply, Failure> {
        if matches!(command, Command::Bootstrap) {
            return code_one_protocol::tasks::bootstrap_requests()
                .into_iter()
                .map(|request| self.run_from(request, native))
                .collect::<Result<Vec<_>, _>>()
                .map(Reply::Bootstrap);
        }
        if let Command::FindText {
            id,
            query,
            after,
            reverse,
            ..
        } = &command
        {
            return find::find(
                &self.4.with_file_name("code-one.sqlite"),
                id,
                query,
                *after,
                *reverse,
            )
            .map(Reply::TextMatch);
        }
        if let Command::PutPicture { task, picture } = &command {
            code_one_backend::images::put(&self.0, task, picture).map_err(|e| invalid(&e))?;
            return Ok(Reply::PictureSaved);
        }
        if let Command::ExportSession { id } = &command {
            return export_session(&self.4.with_file_name("code-one.sqlite"), id);
        }
        if let Command::Checkouts { project } = &command {
            return code_one_backend::projects::checkouts::list(&self.0, project)
                .map(Reply::Checkouts)
                .map_err(|e| invalid(&e));
        }
        if let Command::FileMention { request } = command {
            return code_one_backend::file_mentions::handle(&self.0, &self.1, &request)
                .map(Reply::FileMention)
                .map_err(|e| invalid(&e));
        }
        if let Command::Permissions { request } = command {
            return self.review(request, native);
        }
        if let Command::Editor { request } = command {
            return self
                .1
                .dispatch(request)
                .map(Reply::Editor)
                .map_err(|e| invalid(&e));
        }
        if let Command::Providers { request } = command {
            return code_one_backend::providers_api::dispatch(request)
                .map(Reply::Providers)
                .map_err(|e| invalid(&e));
        }
        if let Command::StartRun { request } = command {
            return self
                .2
                .start(&self.0, &self.4, &self.5, &request)
                .map(Reply::Run)
                .map_err(|e| invalid(&e));
        }
        if let Command::Management { request } = &command
            && matches!(
                request["action"].as_str(),
                Some("skills.pick_file" | "skills.pick_folder" | "skills.inspect")
            )
        {
            return code_one_backend::management_api::pick_skill(request)
                .map(Reply::Management)
                .map_err(|e| invalid(&e));
        }
        let folder = if let Command::Projects { request } = &command
            && matches!(
                request["action"].as_str(),
                Some("projects.pick_folder" | "projects.start_in_folder" | "projects.pick_source")
            ) {
            code_one_backend::editor_api::choose_folder().map_err(|e| invalid(&e.to_string()))?
        } else {
            None
        };
        let mut db = self.0.lock().map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Storage lock failed".into(),
            )
        })?;
        match command {
            Command::ImportMarkdown {
                id,
                name,
                markdown,
                project,
            } => markdown_import::save(&mut db, &id, &name, &markdown, project.as_deref()),
            Command::ForkPoints {
                source,
                query,
                before,
            } => fork::list(&db, &source, &query, before),
            Command::ForkSession { source, id, point } => {
                let result = fork::create(&mut db, &source, &id, point)?;
                crate::activity::sync(&db, &self.4, &id).map_err(|e| invalid(&e))?;
                Ok(result)
            }
            Command::GetPicture { id } => code_one_backend::images::get(&db, &id)
                .map(Reply::Picture)
                .map_err(|e| invalid(&e)),
            Command::PromptHistory { project, .. } => {
                let mut q = db.prepare("SELECT m.body FROM message m LEFT JOIN task_project p ON p.task=m.task_id
                    LEFT JOIN fork_request f ON f.id=m.task_id WHERE m.role='user' AND m.sequence>coalesce(f.copied_through,0) AND p.project IS ?1 AND length(CAST(m.body AS BLOB)) BETWEEN 1 AND ?2
                    ORDER BY m.sequence DESC LIMIT 200").map_err(db_error)?;
                let rows = q
                    .query_map(
                        params![project, code_one_protocol::pastes::MAX_DRAFT_BYTES as i64],
                        |r| r.get::<_, String>(0),
                    )
                    .map_err(db_error)?;
                let mut prompts = Vec::new();
                let mut bytes = 0;
                for row in rows {
                    let body = row.map_err(db_error)?;
                    if body.trim().is_empty() || prompts.last() == Some(&body) {
                        continue;
                    }
                    bytes += body.len();
                    if bytes > code_one_protocol::pastes::MAX_DRAFT_BYTES {
                        break;
                    }
                    prompts.push(body);
                }
                Ok(Reply::PromptHistory(prompts))
            }
            Command::FileMention { .. } | Command::Permissions { .. } => unreachable!(),
            Command::Activity { id } => {
                let text = crate::activity::read(&db, &id).map_err(|e| invalid(&e))?;
                let mut details = crate::runs::latest(&db, &id)
                    .map_err(db_error)?
                    .map(|(_, details)| details);
                if let Some(details) = &mut details {
                    details.session = Some(crate::runs_usage::session(&db, &id).map_err(db_error)?);
                }
                let file = self.4.join(crate::activity::filename(&id));
                let dirty: bool = db
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM activity_dirty WHERE task_id=?)",
                        [&id],
                        |r| r.get(0),
                    )
                    .map_err(db_error)?;
                if dirty || (!file.is_file() && !text.is_empty()) {
                    crate::activity::sync(&db, &self.4, &id).map_err(|e| invalid(&e))?;
                }
                let path = file.is_file().then(|| file.to_string_lossy().into_owned());
                let stats = crate::activity::stats(&db, &id).map_err(db_error)?;
                Ok(Reply::Activity {
                    stats: Some(stats),
                    id,
                    text,
                    path,
                    details: details.map(Box::new),
                })
            }
            Command::ExportSession { .. }
            | Command::FindText { .. }
            | Command::PutPicture { .. } => unreachable!(),
            Command::Home => {
                let skills = code_one_backend::skills::list(&db)
                    .map_err(|e| invalid(&e.to_string()))?
                    .into_iter()
                    .map(|s| s.name)
                    .collect();
                let mut q=db.prepare("SELECT id,json_extract(spec,'$.name') FROM automation_runs WHERE finished_ms IS NOT NULL AND seen=0 ORDER BY started_ms DESC LIMIT 30").map_err(db_error)?;
                let list = q
                    .query_map([], |r| {
                        Ok(Task {
                            id: r.get(0)?,
                            title: r.get(1)?,
                            ..Default::default()
                        })
                    })
                    .map_err(db_error)?
                    .collect::<rusqlite::Result<_>>()
                    .map_err(db_error)?;
                Ok(Reply::Home {
                    skills,
                    unread: list,
                })
            }
            Command::Providers { .. } | Command::StartRun { .. } => unreachable!(),
            Command::Projects { request } => {
                let result = if request["action"] == "projects.start_in_folder" {
                    match folder {
                        Some(path) => code_one_backend::projects::start_in_folder(&mut db, &path),
                        None => code_one_backend::projects::snapshot(&db),
                    }
                } else if request["action"] == "projects.pick_source" {
                    code_one_backend::projects::picked_source(&db, folder.as_deref())
                } else if request["action"] == "projects.pick_folder" {
                    if let Some(path) = folder {
                        let id = request["project"]
                            .as_str()
                            .ok_or_else(|| invalid("Select a project"))?;
                        code_one_backend::projects::grant_selected(&db, id, &path)
                            .map_err(|e| invalid(&e))?;
                    }
                    code_one_backend::projects::snapshot(&db)
                } else {
                    code_one_backend::projects::dispatch(&mut db, request)
                };
                result.map(Reply::Projects).map_err(|e| invalid(&e))
            }
            Command::WatchRun { .. } | Command::Bootstrap => unreachable!(),
            Command::ReadRun { id } => {
                let run = crate::runs::snapshot(&db, &id).map_err(|e| invalid(&e))?;
                if run.state == "awaiting_approval" {
                    review::resolve_expired(&db, &run.task).map_err(|e| invalid(&e))?;
                    return crate::runs::snapshot(&db, &id)
                        .map(Reply::Run)
                        .map_err(|e| invalid(&e));
                }
                Ok(Reply::Run(run))
            }
            Command::CancelRun { id } => {
                self.2.cancel(&id);
                code_one_backend::tools::cancel_run(&db, &id).map_err(|e| invalid(&e))?;
                db.execute("UPDATE agent_run SET state='cancelled' WHERE id=?1 AND state='awaiting_approval' AND NOT EXISTS(SELECT 1 FROM tool_review WHERE run=?1 AND state='executing')",[&id]).map_err(db_error)?;
                crate::runs::snapshot(&db, &id)
                    .map(Reply::Run)
                    .map_err(|e| invalid(&e))
            }
            Command::Checkouts { .. } => unreachable!(),
            Command::DraftCheckout {
                id,
                previous,
                folder,
            } => {
                let tx = db.transaction().map_err(db_error)?;
                let parked=tx.query_row("SELECT EXISTS(SELECT 1 FROM new_draft d JOIN task t ON t.id=d.task WHERE d.task=? AND t.archived=0)",[&id],|r|r.get::<_,bool>(0)).map_err(db_error)?;
                let saved =
                    code_one_backend::projects::checkout_id(&tx, &id).map_err(|e| invalid(&e))?;
                if !parked || (saved != previous && saved != folder) {
                    return Err(invalid(
                        "The draft location changed. Reopen the draft and try again.",
                    ));
                }
                code_one_backend::projects::set_checkout(&tx, &id, folder.as_deref())
                    .map_err(|e| invalid(&e))?;
                tx.commit().map_err(db_error)?;
                conversation(&db, &id, None)
            }
            Command::Park {
                folder,
                id,
                text,
                mode,
                project,
            } => parked::park(
                &mut db,
                &id,
                &text,
                &mode,
                project.as_deref(),
                folder.as_deref(),
            ),
            Command::Promote { id, previous, text } => {
                let reply = parked::promote(&mut db, &id, &previous, &text)?;
                crate::activity::sync(&db, &self.4, &id).map_err(|e| invalid(&e))?;
                Ok(reply)
            }
            Command::DiscardParked { id } => {
                let reply = parked::discard(&mut db, &id)?;
                crate::activity::sync(&db, &self.4, &id).map_err(|e| invalid(&e))?;
                Ok(reply)
            }
            Command::Organize { id, edit } => {
                use code_one_protocol::tasks::InboxEdit;
                let tx = db.transaction().map_err(db_error)?;
                if !tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM task WHERE id=? AND archived=0)",
                        [&id],
                        |r| r.get::<_, bool>(0),
                    )
                    .map_err(db_error)?
                {
                    return Err(missing());
                }
                match edit {
                    InboxEdit::Rename(name) => {
                        let title = name.trim();
                        if title.is_empty() || title.chars().count() > 512 {
                            return Err(invalid("Use a session name between 1 and 512 characters"));
                        }
                        tx.execute(
                            "UPDATE task SET title=?2 WHERE id=?1 AND title<>?2",
                            params![id, title],
                        )
                        .map_err(db_error)?;
                    }
                    InboxEdit::Pin(pinned) => {
                        tx.execute("INSERT INTO task_inbox(task,pinned) VALUES(?1,?2) ON CONFLICT(task) DO UPDATE SET pinned=excluded.pinned WHERE pinned<>excluded.pinned",params![id,pinned]).map_err(db_error)?;
                    }
                    InboxEdit::Unread(unread) => {
                        tx.execute("INSERT INTO task_inbox(task,unread) VALUES(?1,?2) ON CONFLICT(task) DO UPDATE SET unread=excluded.unread WHERE unread<>excluded.unread",params![id,unread]).map_err(db_error)?;
                    }
                }
                tx.commit().map_err(db_error)?;
                Ok(Reply::Saved)
            }
            Command::DeleteSession { id, token } => {
                let reply = deletion::stage(&mut db, &id, &token)?;
                let _ = self.6.try_send(());
                Ok(reply)
            }
            Command::UndoDeleteSession { id, token } => deletion::undo(&mut db, &id, &token),
            Command::Archive { id } => {
                let tx = db.transaction().map_err(db_error)?;
                if tx
                    .execute(
                        "UPDATE task SET archived=1 WHERE id=?1 AND archived IN (0,1)",
                        [&id],
                    )
                    .map_err(db_error)?
                    == 0
                {
                    return Err(missing());
                }
                tx.execute("UPDATE app_view SET selected=NULL WHERE selected=?1", [&id])
                    .map_err(db_error)?;
                tx.commit().map_err(db_error)?;
                crate::activity::sync(&db, &self.4, &id).map_err(|e| invalid(&e))?;
                Ok(Reply::Saved)
            }
            Command::RestoreArchive { id } => {
                let mut q = db.prepare("UPDATE task SET archived=0 WHERE archived=1 AND (?1 IS NULL OR id=?1) RETURNING id").map_err(db_error)?;
                let restored = q
                    .query_map([id], |r| r.get::<_, String>(0))
                    .map_err(db_error)?
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(db_error)?;
                drop(q);
                for id in restored {
                    crate::activity::sync(&db, &self.4, &id).map_err(|e| invalid(&e))?;
                }
                Ok(Reply::Saved)
            }
            Command::DeleteArchived { id } => {
                let mut jobs=db.prepare("SELECT r.id FROM agent_run r JOIN task t ON t.id=r.task_id WHERE t.archived=1 AND (?1 IS NULL OR t.id=?1) AND r.state IN ('running','awaiting_approval')").map_err(db_error)?;
                let jobs = jobs
                    .query_map([&id], |r| r.get::<_, String>(0))
                    .map_err(db_error)?
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(db_error)?;
                for job in jobs {
                    self.2.cancel(&job);
                }
                let mut q = db
                    .prepare("SELECT id FROM task WHERE archived=1 AND (?1 IS NULL OR id=?1)")
                    .map_err(db_error)?;
                let removed = q
                    .query_map([&id], |r| r.get::<_, String>(0))
                    .map_err(db_error)?
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(db_error)?;
                drop(q);
                db.execute(
                    "DELETE FROM task WHERE archived=1 AND (?1 IS NULL OR id=?1)",
                    [&id],
                )
                .map_err(db_error)?;
                for id in removed {
                    crate::activity::sync(&db, &self.4, &id).map_err(|e| invalid(&e))?;
                }
                Ok(Reply::Saved)
            }
            Command::Editor { .. } => unreachable!(),
            Command::Management { request } => {
                let result = code_one_backend::management_api::dispatch(&mut db, request)
                    .map(Reply::Management)
                    .map_err(|e| invalid(&e));
                if let Some(wake) = self.3.get() {
                    let _ = wake.try_send(());
                }
                result
            }
            Command::Restore => {
                let (selected, editor) = db
                    .query_row(
                        "SELECT selected,editor FROM app_view WHERE slot=1",
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .map_err(db_error)?
                    .unwrap_or_default();
                let pane = db
                    .query_row("SELECT open,width FROM app_panel WHERE slot=1", [], |r| {
                        Ok(code_one_protocol::tasks::Pane {
                            open: r.get(0)?,
                            width: r.get(1)?,
                        })
                    })
                    .optional()
                    .map_err(db_error)?;
                Ok(Reply::View {
                    selected,
                    editor,
                    pane,
                })
            }
            Command::Remember {
                selected,
                editor,
                pane,
            } => {
                let tx = db.transaction().map_err(db_error)?;
                if let Some(id) = selected.as_ref()
                    && !tx
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM task WHERE id=?1 AND archived=0)",
                            [id],
                            |r| r.get::<_, bool>(0),
                        )
                        .map_err(db_error)?
                {
                    return Err((
                        StatusCode::CONFLICT,
                        "The selected task closed in another client".into(),
                    ));
                }
                tx.execute("INSERT INTO app_view(slot,selected,editor) VALUES(1,?1,?2) ON CONFLICT(slot) DO UPDATE SET selected=excluded.selected, editor=excluded.editor",params![selected,editor]).map_err(db_error)?;
                if let Some(pane) = pane {
                    tx.execute("INSERT INTO app_panel VALUES(1,?1,?2) ON CONFLICT(slot) DO UPDATE SET open=excluded.open,width=excluded.width",params![pane.open,pane.width.max(220)]).map_err(db_error)?;
                }
                tx.commit().map_err(db_error)?;
                Ok(Reply::Saved)
            }
            Command::List { archived } => {
                let mut query = db
                    .prepare("SELECT t.id,t.title,p.project,coalesce(i.pinned,0),coalesce(i.unread,0),EXISTS(SELECT 1 FROM new_draft d WHERE d.task=t.id),EXISTS(SELECT 1 FROM agent_run a WHERE a.task_id=t.id AND a.state='awaiting_approval' AND NOT EXISTS(SELECT 1 FROM task_tool_mode m WHERE m.task=t.id AND m.mode IN ('manual_no_approval','build_unrestricted'))) AS needs_attention,t.updated_ms,r.created*1000 FROM task t LEFT JOIN agent_run r ON r.task_id=t.id AND r.state='running' LEFT JOIN task_project p ON p.task=t.id LEFT JOIN task_inbox i ON i.task=t.id WHERE t.archived=?1 ORDER BY needs_attention DESC,coalesce(i.pinned,0) DESC,t.rowid DESC")
                    .map_err(db_error)?;
                let rows = query
                    .query_map([archived], |row| {
                        Ok(Task {
                            id: row.get(0)?,
                            title: row.get(1)?,
                            project: row.get(2)?,
                            pinned: row.get(3)?,
                            unread: row.get(4)?,
                            parked: row.get(5)?,
                            needs_attention: row.get(6)?,
                            updated_ms: row.get(7)?,
                            running_since_ms: row.get(8)?,
                        })
                    })
                    .map_err(db_error)?;
                Ok(Reply::Tasks(
                    rows.collect::<rusqlite::Result<_>>().map_err(db_error)?,
                ))
            }
            Command::Changes { since, current } => {
                changes::read(&db, since, current.as_deref()).map_err(db_error)
            }
            Command::Create {
                id,
                prompt,
                mode,
                scope,
            } => {
                let mode = code_one_backend::tools::Mode::parse(mode.as_deref().unwrap_or("build"))
                    .map_err(|e| invalid(&e))?;
                if mode == code_one_backend::tools::Mode::BuildUnrestricted {
                    return Err(invalid(
                        "Choose unrestricted mode in the native app after creating a task",
                    ));
                }
                if uuid::Uuid::parse_str(&id).is_err()
                    || prompt.trim().is_empty()
                    || prompt.len() > code_one_protocol::pastes::MAX_DRAFT_BYTES
                {
                    return Err(invalid("Invalid task ID or prompt"));
                }
                let title: String = prompt
                    .trim()
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(80)
                    .collect();
                let tx = db.transaction().map_err(db_error)?;
                if tx
                    .execute(
                        "INSERT INTO task(id,title) VALUES(?1,?2) ON CONFLICT(id) DO NOTHING",
                        params![id, title],
                    )
                    .map_err(db_error)?
                    == 1
                {
                    tx.execute(
                        "INSERT INTO task_tool_mode(task,mode) VALUES(?1,?2)",
                        params![id, serde_json::to_value(mode).unwrap().as_str()],
                    )
                    .map_err(db_error)?;
                    let project = match &scope {
                        Some(scope) => scope.project.clone(),
                        None => {
                            code_one_backend::projects::selected(&tx).map_err(|e| invalid(&e))?
                        }
                    };
                    code_one_backend::projects::bind_task(&tx, &id, project.as_deref())
                        .map_err(|e| invalid(&e))?;
                    code_one_backend::projects::set_checkout(
                        &tx,
                        &id,
                        scope.as_ref().and_then(|s| s.folder.as_deref()),
                    )
                    .map_err(|e| invalid(&e))?;
                    tx.execute(
                        "INSERT INTO message(task_id,role,body) VALUES(?1,'user',?2)",
                        params![id, prompt],
                    )
                    .map_err(db_error)?;
                } else {
                    let original: String = tx
                        .query_row(
                            "SELECT body FROM message WHERE task_id=?1 ORDER BY sequence LIMIT 1",
                            [&id],
                            |r| r.get(0),
                        )
                        .map_err(db_error)?;
                    let same_scope = match &scope {
                        Some(s) => {
                            code_one_backend::projects::bound_project(&tx, &id)
                                .map_err(|e| invalid(&e))?
                                == s.project
                        }
                        None => true,
                    };
                    if original != prompt || !same_scope {
                        return Err((
                            StatusCode::CONFLICT,
                            "Task ID already belongs to another message".into(),
                        ));
                    }
                }
                tx.commit().map_err(db_error)?;
                crate::activity::sync(&db, &self.4, &id).map_err(|e| invalid(&e))?;
                conversation(&db, &id, None)
            }
            Command::Open { id } => {
                db.execute(
                    "UPDATE task_inbox SET unread=0 WHERE task=? AND unread<>0",
                    [&id],
                )
                .map_err(db_error)?;
                conversation(&db, &id, None)
            }
            Command::RefreshTask { id } => conversation(&db, &id, None),
            Command::History { id, anchor, older } => conversation(&db, &id, Some((anchor, older))),
            Command::Draft {
                id,
                previous,
                text,
                parked,
            } => {
                if !code_one_protocol::pastes::draft_fits(&text) {
                    return Err(invalid("Draft is too large"));
                }
                if db
                    .execute(
                        "UPDATE task SET draft=?3 WHERE id=?1 AND archived=0 AND draft IN (?2,?3) AND EXISTS(SELECT 1 FROM new_draft WHERE task=?1)=?4",
                        params![id, previous, text, parked],
                    )
                    .map_err(db_error)?
                    == 0
                {
                    if !db
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM task WHERE id=?1 AND archived=0)",
                            [&id],
                            |r| r.get::<_, bool>(0),
                        )
                        .map_err(db_error)?
                    {
                        return Err((
                            StatusCode::CONFLICT,
                            "The task closed in another client".into(),
                        ));
                    }
                    return Err((
                        StatusCode::CONFLICT,
                        "The draft changed on another client".into(),
                    ));
                }
                Ok(Reply::Saved)
            }
        }
    }
}
// A read snapshot on its own WAL connection keeps large exports off the chat writer lock.
fn export_session(path: &Path, id: &str) -> Result<Reply, Failure> {
    let mut db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(db_error)?;
    let tx = db.transaction().map_err(db_error)?;
    let info = tx.query_row("SELECT t.title,p.project,t.archived FROM task t LEFT JOIN task_project p ON p.task=t.id WHERE t.id=? AND t.archived<>2", [&id], |r| Ok(serde_json::json!({"id":id,"title":r.get::<_,String>(0)?,"project":r.get::<_,Option<String>>(1)?,"archived":r.get::<_,bool>(2)?}))).optional().map_err(db_error)?.ok_or_else(missing)?;
    let mut q = tx
        .prepare(
            "SELECT sequence,role,body,attachments FROM message WHERE task_id=? ORDER BY sequence",
        )
        .map_err(db_error)?;
    let messages = q
        .query_map([&id], |r| {
            let mut message = serde_json::json!(read_message(r)?);
            message["sequence"] = r.get::<_, i64>(0)?.into();
            Ok(message)
        })
        .map_err(db_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db_error)?;
    let mut images = std::collections::BTreeMap::new();
    let mut total = 0;
    for m in &messages {
        if m["role"] != "user" {
            continue;
        }
        for id in code_one_protocol::images::split(m["text"].as_str().unwrap_or_default()).1 {
            if images.contains_key(&id) {
                continue;
            }
            let image = code_one_backend::images::get(&tx, &id).map_err(|e| invalid(&e))?;
            total += image.data.len();
            if total > 96 * 1024 * 1024 {
                return Err(invalid(
                    "The session images exceed the 96 MiB export limit.",
                ));
            }
            images.insert(id, image);
        }
    }
    Ok(Reply::SessionExport(
        serde_json::json!({"info":info,"messages":messages,"images":images}),
    ))
}
fn read_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    let role: String = row.get(1)?;
    let body: String = row.get(2)?;
    let text = if role == "assistant" {
        code_one_backend::tools::response_text(&body, false).unwrap_or(body)
    } else {
        body
    };
    Ok(Message {
        sequence: Some(row.get(0)?),
        role,
        text,
        attachments: sent_attachments::read(row, 3)?,
    })
}
fn history_page(
    db: &Connection,
    id: &str,
    page: Option<(i64, bool)>,
) -> Result<code_one_protocol::transcript::Page, Failure> {
    let (anchor, older_direction) = page.unwrap_or((i64::MAX, true));
    let sql = if older_direction {
        "SELECT sequence,role,body,attachments FROM message WHERE task_id=?1 AND sequence<?2 ORDER BY sequence DESC LIMIT 60"
    } else {
        "SELECT sequence,role,body,attachments FROM message WHERE task_id=?1 AND sequence>?2 ORDER BY sequence LIMIT 60"
    };
    let mut query = db.prepare_cached(sql).map_err(db_error)?;
    let mut rows = query
        .query_map(params![id, anchor], |r| {
            Ok((r.get::<_, i64>(0)?, read_message(r)?))
        })
        .map_err(db_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db_error)?;
    if older_direction {
        rows.reverse();
    }
    let (mut older, mut newer) = (None, None);
    if let (Some((first, _)), Some((last, _))) = (rows.first(), rows.last()) {
        let (prior,next):(bool,bool)=db.query_row("SELECT EXISTS(SELECT 1 FROM message WHERE task_id=?1 AND sequence<?2),EXISTS(SELECT 1 FROM message WHERE task_id=?1 AND sequence>?3)",params![id,first,last],|r| Ok((r.get(0)?,r.get(1)?))).map_err(db_error)?;
        older = prior.then_some(*first);
        newer = next.then_some(*last);
    }
    let messages = rows.into_iter().map(|(_, m)| m).collect();
    Ok(code_one_protocol::transcript::Page {
        messages,
        older,
        newer,
    })
}
fn conversation(db: &Connection, id: &str, page: Option<(i64, bool)>) -> Result<Reply, Failure> {
    let (title, draft, pinned, unread, parked, needs_attention, updated_ms, running_since_ms) = db
        .query_row("SELECT t.title,t.draft,coalesce(i.pinned,0),coalesce(i.unread,0),EXISTS(SELECT 1 FROM new_draft d WHERE d.task=t.id),EXISTS(SELECT 1 FROM agent_run a WHERE a.task_id=t.id AND a.state='awaiting_approval' AND NOT EXISTS(SELECT 1 FROM task_tool_mode m WHERE m.task=t.id AND m.mode IN ('manual_no_approval','build_unrestricted'))),t.updated_ms,r.created*1000 FROM task t LEFT JOIN agent_run r ON r.task_id=t.id AND r.state='running' LEFT JOIN task_inbox i ON i.task=t.id WHERE t.id=?1 AND t.archived<>2", [id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))
        })
        .optional()
        .map_err(db_error)?
        .ok_or_else(missing)?;
    let code_one_protocol::transcript::Page {
        messages,
        older,
        newer,
    } = history_page(db, id, page)?;
    let (latest_run, response) = crate::runs::latest(db, id)
        .map_err(db_error)?
        .map(|(id, details)| (Some(id), details.response))
        .unwrap_or_default();
    let project = code_one_backend::projects::bound_project(db, id).map_err(|e| invalid(&e))?;
    let last_user = db
        .query_row(
            "SELECT max(sequence) FROM message WHERE task_id=?1 AND role='user'",
            [id],
            |r| r.get(0),
        )
        .map_err(db_error)?;
    Ok(Reply::Conversation(Box::new(Conversation {
        checkout: code_one_backend::projects::checkout_id(db, id).map_err(|e| invalid(&e))?,
        last_user,
        previous_usage: if latest_run.is_some()
            && response
                .as_ref()
                .is_none_or(|r| r.total.is_none() && r.input.is_none())
        {
            crate::runs::previous_usage(db, id).map_err(db_error)?
        } else {
            None
        },
        latest_run,
        response,
        project: project.clone(),
        task: Task {
            updated_ms,
            running_since_ms,
            needs_attention,
            pinned,
            unread,
            parked,
            project,
            id: id.to_owned(),
            title,
        },
        draft,
        messages,
        older,
        newer,
    })))
}
pub async fn command(
    State(store): State<Store>,
    headers: axum::http::HeaderMap,
    Json(cmd): Json<Command>,
) -> Result<Json<Reply>, Failure> {
    let native = !headers.contains_key("origin") && !headers.contains_key("sec-fetch-site");
    if !native && let Command::Editor { request } = &cmd {
        match request["op"].as_str() {
            Some("grant") => {
                return Err((StatusCode::FORBIDDEN, "Use the host folder picker".into()));
            }
            Some("reveal" | "openExternal") => {
                return Err((
                    StatusCode::FORBIDDEN,
                    "Open this file action in the Code: One desktop app".into(),
                ));
            }
            _ => (),
        }
    }
    if let Command::WatchRun { id, revision } = cmd {
        // Register before reading SQLite so an intervening commit cannot be missed.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let change = store.2.1.notified();
            tokio::pin!(change);
            change.as_mut().enable();
            let reader = store.clone();
            let key = id.clone();
            let reply = tokio::task::spawn_blocking(move || {
                reader.run_from(Command::ReadRun { id: key }, false)
            })
            .await
            .map_err(|_| invalid("Run observer stopped"))??;
            if !matches!(&reply,Reply::Run(r) if r.revision==revision && matches!(r.state.as_str(),"running"|"awaiting_approval"))
                || tokio::time::timeout_at(deadline, change).await.is_err()
            {
                return Ok(Json(reply));
            }
        }
    }
    let notify = matches!(
        cmd,
        Command::Permissions { .. } | Command::CancelRun { .. } | Command::DeleteArchived { .. }
    )
    .then(|| store.2.1.clone());
    let reply = tokio::task::spawn_blocking(move || store.run_from(cmd, native))
        .await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Storage worker stopped".into(),
            )
        })?
        .map(Json);
    if let Some(notify) = notify {
        notify.notify_waiters();
    }
    reply
}
