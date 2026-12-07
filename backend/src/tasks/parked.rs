//! Unsent sessions share the existing task's project, mode and conflict-checked draft.
//! Promotion creates the first user message atomically. Discard keeps only a replay guard.
use super::{Connection, Failure, Reply, StatusCode, conversation, db_error, invalid};
use rusqlite::{OptionalExtension, params};

pub(super) fn init(db: &Connection) -> rusqlite::Result<()> {
    let upgrade = !db.table_exists(None, "new_draft")?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS new_draft(task TEXT PRIMARY KEY REFERENCES task(id) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS promoted_draft(task TEXT PRIMARY KEY REFERENCES task(id) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS discarded_draft(id TEXT PRIMARY KEY);
        DROP TRIGGER IF EXISTS new_draft_title;
        CREATE TRIGGER IF NOT EXISTS new_draft_title_with_images AFTER UPDATE OF draft ON task
        WHEN NEW.draft IS NOT OLD.draft AND EXISTS(SELECT 1 FROM new_draft WHERE task=NEW.id) BEGIN
            UPDATE task SET title=(SELECT coalesce(nullif(substr(body,1,min(80,instr(body||char(10),char(10))-1)),''),fallback)
            FROM (SELECT trim(CASE WHEN NEW.draft LIKE '[[image:%]]'||char(10)||'%' THEN substr(NEW.draft,instr(NEW.draft,char(10))+1) ELSE NEW.draft END) AS body,
            CASE WHEN NEW.draft LIKE '[[image:%]]'||char(10)||'%' THEN 'Image attachment' ELSE 'New session' END AS fallback)) WHERE id=NEW.id;
        END;")?;
    if upgrade {
        db.execute("INSERT OR IGNORE INTO new_draft SELECT t.id FROM legacy_import l JOIN task t ON t.id=l.local_id WHERE l.kind='draft-text' AND t.archived=0 AND NOT EXISTS(SELECT 1 FROM message WHERE task_id=t.id)", [])?;
    }
    Ok(())
}

fn title(text: &str) -> String {
    let (text, ids) = code_one_protocol::images::split(text);
    if !ids.is_empty() && text.trim().is_empty() {
        return "Image attachment".into();
    }
    text.trim()
        .lines()
        .next()
        .unwrap_or("New session")
        .chars()
        .take(80)
        .collect()
}

pub(super) fn park(
    db: &mut Connection,
    id: &str,
    text: &str,
    mode: &str,
    project: Option<&str>,
    folder: Option<&str>,
) -> Result<Reply, Failure> {
    if uuid::Uuid::parse_str(id).is_err()
        || text.is_empty()
        || !code_one_protocol::pastes::draft_fits(text)
        || !matches!(mode, "manual" | "manual_no_approval" | "plan" | "build")
    {
        return Err(invalid("Invalid new session draft"));
    }
    let tx = db.transaction().map_err(db_error)?;
    let discarded: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM discarded_draft WHERE id=?)",
            [id],
            |r| r.get(0),
        )
        .map_err(db_error)?;
    if discarded {
        return Err(invalid("This draft was discarded"));
    }
    if tx
        .execute(
            "INSERT INTO task(id,title,draft) VALUES(?1,?2,?3) ON CONFLICT(id) DO NOTHING",
            params![id, title(text), text],
        )
        .map_err(db_error)?
        == 1
    {
        tx.execute("INSERT INTO new_draft VALUES(?1)", [id])
            .map_err(db_error)?;
        tx.execute(
            "INSERT INTO task_tool_mode(task,mode) VALUES(?1,?2)",
            params![id, mode],
        )
        .map_err(db_error)?;
        code_one_backend::projects::bind_task(&tx, id, project).map_err(|e| invalid(&e))?;
        code_one_backend::projects::set_checkout(&tx, id, folder).map_err(|e| invalid(&e))?;
    } else {
        let existing: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM new_draft WHERE task=?)",
                [id],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if !existing {
            return Err(invalid("This session is already active"));
        }
    }
    tx.commit().map_err(db_error)?;
    conversation(db, id, None)
}

pub(super) fn promote(
    db: &mut Connection,
    id: &str,
    previous: &str,
    text: &str,
) -> Result<Reply, Failure> {
    if text.trim().is_empty() || !code_one_protocol::pastes::draft_fits(text) {
        return Err(invalid("Invalid first message"));
    }
    let tx = db.transaction().map_err(db_error)?;
    let saved:Option<String>=tx.query_row("SELECT draft FROM task JOIN new_draft ON new_draft.task=task.id WHERE id=? AND archived=0",[id],|r|r.get(0)).optional().map_err(db_error)?;
    let (message, parts) = code_one_protocol::pastes::render(text);
    if let Some(saved) = saved {
        if saved != previous && saved != text {
            return Err((
                StatusCode::CONFLICT,
                "The draft changed on another client".into(),
            ));
        }
        tx.execute("INSERT INTO promoted_draft VALUES(?)", [id])
            .map_err(db_error)?;
        tx.execute("DELETE FROM new_draft WHERE task=?", [id])
            .map_err(db_error)?;
        tx.execute(
            "UPDATE task SET draft='',title=?2 WHERE id=?1",
            params![id, title(&message)],
        )
        .map_err(db_error)?;
        tx.execute(
            "INSERT INTO message(task_id,role,body,attachments) VALUES(?1,'user',?2,?3)",
            params![id, message.as_ref(), serde_json::json!(parts).to_string()],
        )
        .map_err(db_error)?;
    } else {
        // A retry after an interrupted reply must resolve to the same first message.
        let sent=tx.query_row("SELECT body,attachments FROM message JOIN task ON task.id=message.task_id JOIN promoted_draft p ON p.task=task.id WHERE task.id=? AND task.archived=0 AND role='user' ORDER BY sequence LIMIT 1",[id],|r|Ok((r.get::<_,String>(0)?,super::sent_attachments::read(r,1)?))).optional().map_err(db_error)?;
        if !sent.is_some_and(|(body, stored)| body == message && stored.is_none_or(|p| p == parts))
        {
            return Err((
                StatusCode::CONFLICT,
                "The draft closed in another client".into(),
            ));
        }
    }
    tx.commit().map_err(db_error)?;
    conversation(db, id, None)
}

pub(super) fn discard(db: &mut Connection, id: &str) -> Result<Reply, Failure> {
    let tx = db.transaction().map_err(db_error)?;
    if tx
        .execute(
            "DELETE FROM task WHERE id=?1 AND EXISTS(SELECT 1 FROM new_draft WHERE task=?1)",
            [id],
        )
        .map_err(db_error)?
        == 1
    {
        tx.execute("INSERT OR IGNORE INTO discarded_draft VALUES(?)", [id])
            .map_err(db_error)?;
    } else if !tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM discarded_draft WHERE id=?)",
            [id],
            |r| r.get::<_, bool>(0),
        )
        .map_err(db_error)?
    {
        return Err((
            StatusCode::CONFLICT,
            "Only an unsent session can be discarded".into(),
        ));
    }
    tx.commit().map_err(db_error)?;
    Ok(Reply::Saved)
}
