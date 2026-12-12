//! Local project identities and revocable directory grants. Only a trusted native-picker
//! callback may call grant_selected. The settings dispatcher accepts project/folder IDs.
pub mod checkouts;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;
pub type Result<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS local_project(id TEXT PRIMARY KEY,name TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS project_folder(id TEXT PRIMARY KEY, project TEXT NOT NULL REFERENCES local_project(id) ON DELETE CASCADE,
 path TEXT NOT NULL, identity TEXT, enabled INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN(0,1)), position INTEGER NOT NULL,
 UNIQUE(project,path));
 CREATE TEMP TABLE IF NOT EXISTS picked_project_source(id TEXT PRIMARY KEY,path TEXT NOT NULL,identity TEXT NOT NULL,picked INTEGER NOT NULL);
 CREATE INDEX IF NOT EXISTS project_folder_order ON project_folder(project,position,id);
 CREATE TABLE IF NOT EXISTS project_selection(slot INTEGER PRIMARY KEY CHECK(slot=1),project TEXT REFERENCES local_project(id) ON DELETE SET NULL);
 CREATE TABLE IF NOT EXISTS task_project(task TEXT PRIMARY KEY REFERENCES task(id) ON DELETE CASCADE,project TEXT NOT NULL REFERENCES local_project(id) ON DELETE CASCADE);
 CREATE TABLE IF NOT EXISTS task_checkout(task TEXT PRIMARY KEY REFERENCES task(id) ON DELETE CASCADE, folder TEXT NOT NULL, identity TEXT NOT NULL);
 CREATE INDEX IF NOT EXISTS task_project_by_project ON task_project(project);").map_err(err)
}
#[derive(Serialize)]
struct Folder {
    id: String,
    path: String,
    enabled: bool,
    approved: bool,
}
#[derive(Serialize)]
struct Project {
    id: String,
    name: String,
    folders: Vec<Folder>,
    skills: Vec<String>,
    tasks: i64,
}
fn validate_name(s: &str) -> Result<&str> {
    let s = s.trim();
    if s.is_empty() || s.len() > 256 {
        return Err("Enter a project name of up to 256 bytes".into());
    }
    Ok(s)
}
pub fn create(db: &Connection, name: &str) -> Result<String> {
    let id = Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO local_project(id,name) VALUES(?1,?2)",
        params![id, validate_name(name)?],
    )
    .map_err(err)?;
    Ok(id)
}
fn exists(db: &Connection, id: &str) -> Result<()> {
    let value: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM local_project WHERE id=?1)",
            [id],
            |r| r.get(0),
        )
        .map_err(err)?;
    if value {
        Ok(())
    } else {
        Err("Project no longer exists".into())
    }
}
pub fn selected(db: &Connection) -> Result<Option<String>> {
    db.query_row(
        "SELECT project FROM project_selection WHERE slot=1",
        [],
        |r| r.get(0),
    )
    .optional()
    .map(Option::flatten)
    .map_err(err)
}
pub fn select(db: &Connection, project: Option<&str>) -> Result<()> {
    if let Some(p) = project {
        exists(db, p)?;
    }
    db.execute("INSERT INTO project_selection(slot,project)VALUES(1,?1) ON CONFLICT(slot)DO UPDATE SET project=excluded.project",[project]).map_err(err)?;
    Ok(())
}
pub fn bound_project(db: &Connection, task: &str) -> Result<Option<String>> {
    db.query_row(
        "SELECT project FROM task_project WHERE task=?1",
        [task],
        |r| r.get(0),
    )
    .optional()
    .map_err(err)
}
/// Bind in the transaction that inserts the task, so selection changes cannot redirect a running task.
pub fn bind_task(db: &Connection, task: &str, project: Option<&str>) -> Result<()> {
    if let Some(p) = project {
        exists(db, p)?;
        db.execute("INSERT INTO task_project(task,project)VALUES(?1,?2) ON CONFLICT(task)DO UPDATE SET project=excluded.project", params![task,p]).map_err(err)?;
    } else {
        db.execute("DELETE FROM task_project WHERE task=?1", [task])
            .map_err(err)?;
    }
    Ok(())
}
pub fn checkout_id(db: &Connection, task: &str) -> Result<Option<String>> {
    db.query_row(
        "SELECT folder FROM task_checkout WHERE task=?",
        [task],
        |r| r.get(0),
    )
    .optional()
    .map_err(err)
}
pub fn set_checkout(db: &Connection, task: &str, folder: Option<&str>) -> Result<()> {
    let Some(folder) = folder else {
        db.execute("DELETE FROM task_checkout WHERE task=?", [task])
            .map_err(err)?;
        return Ok(());
    };
    let (path,id):(String,String)=db.query_row("SELECT f.path,f.identity FROM project_folder f JOIN task_project p ON p.project=f.project WHERE p.task=?1 AND f.id=?2 AND f.enabled=1 AND f.identity IS NOT NULL",params![task,folder],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(err)?.ok_or("The chosen folder is no longer approved for this project.")?;
    verified(path, id.clone())?;
    db.execute("INSERT INTO task_checkout(task,folder,identity)VALUES(?1,?2,?3) ON CONFLICT(task) DO UPDATE SET folder=excluded.folder,identity=excluded.identity",params![task,folder,id]).map_err(err)?;
    Ok(())
}
pub fn checkout_root(db: &Connection, task: &str) -> Result<Option<PathBuf>> {
    let row:Option<(Option<String>,String)>=db.query_row("SELECT f.path,c.identity FROM task_checkout c LEFT JOIN task_project p ON p.task=c.task LEFT JOIN project_folder f ON f.id=c.folder AND f.project=p.project AND f.enabled=1 AND f.identity=c.identity WHERE c.task=?",[task],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(err)?;
    row.map(|(p, i)| {
        verified(
            p.ok_or("The chosen starting folder is no longer granted.")?,
            i,
        )
    })
    .transpose()
}
fn identity(p: &Path) -> Result<String> {
    let meta = fs::metadata(p).map_err(err)?;
    if !meta.is_dir() {
        return Err("Choose a directory".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(format!("{}:{}", meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        let dir =
            cap_std::fs::Dir::open_ambient_dir(p, cap_std::ambient_authority()).map_err(err)?;
        windows_identity(&dir.into_std_file())
    }
}
/// Called only with a directory returned by the host folder picker.
pub fn start_in_folder(db: &mut Connection, picked: &Path) -> Result<Value> {
    let path = picked.canonicalize().map_err(err)?;
    let tx = db.transaction().map_err(err)?;
    let current = selected(&tx)?;
    let prior=tx.query_row("SELECT f.project FROM project_folder f WHERE f.path=?1 AND f.identity IS NOT NULL
         AND f.id=(SELECT id FROM project_folder WHERE project=f.project ORDER BY position,id LIMIT 1)
         ORDER BY (f.project IS ?2) DESC,f.id LIMIT 1",
        params![path.to_str().ok_or("Choose a UTF-8 directory")?,current],|r|r.get::<_,String>(0)).optional().map_err(err)?;
    let id = match prior {
        Some(id) => id,
        None => create(
            &tx,
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Workspace"),
        )?,
    };
    grant_selected(&tx, &id, &path)?;
    select(&tx, Some(&id))?;
    let mut value = snapshot(&tx)?;
    value["action"] = json!("projects.select");
    tx.commit().map_err(err)?;
    Ok(value)
}

#[cfg(windows)]
pub(crate) fn windows_identity(file: &fs::File) -> Result<String> {
    let id = winx::winapi_util::file::information(file).map_err(err)?;
    if id.volume_serial_number() == 0 || id.file_index() == 0 {
        return Err("This filesystem does not report a stable directory identity".into());
    }
    Ok(format!(
        "win:{}:{}",
        id.volume_serial_number(),
        id.file_index()
    ))
}
/// Stage only host-picked directories. Creation consumes opaque receipts inside its transaction.
pub fn picked_source(db: &Connection, picked: Option<&Path>) -> Result<Value> {
    let mut value = json!({"action":"projects.pick_source"});
    if let Some(path) = picked {
        let path = path.canonicalize().map_err(err)?;
        let identity = identity(&path)?;
        let path = path
            .to_str()
            .ok_or("Choose a directory with a UTF-8 path")?;
        let id = Uuid::new_v4().to_string();
        db.execute(
            "DELETE FROM picked_project_source WHERE picked < unixepoch()-86400",
            [],
        )
        .map_err(err)?;
        db.execute(
            "INSERT INTO picked_project_source VALUES (?1,?2,?3,unixepoch())",
            params![id, path, identity],
        )
        .map_err(err)?;
        value["id"] = json!(id);
        value["path"] = json!(path);
    }
    Ok(value)
}
pub fn grant_selected(db: &Connection, project: &str, picked: &Path) -> Result<()> {
    exists(db, project)?;
    let p = picked.canonicalize().map_err(err)?;
    let identity = identity(&p)?;
    let path = p.to_str().ok_or("Choose a directory with a UTF-8 path")?;
    db.execute(
        "INSERT INTO project_folder(id,project,path,identity,enabled,position)
 SELECT ?1,?2,?3,?4,1,COALESCE(MAX(position)+1,0) FROM project_folder WHERE project=?2
 ON CONFLICT(project,path)DO UPDATE SET identity=excluded.identity,enabled=1",
        params![Uuid::new_v4().to_string(), project, path, identity],
    )
    .map_err(err)?;
    Ok(())
}
/// Snapshots contain only locations to show the user until they choose the matching directory.
pub(crate) fn import_folder_hint(db: &Connection, project: &str, path: &str) -> Result<()> {
    if path.is_empty() {
        return Ok(());
    }
    db.execute(
        "INSERT INTO project_folder(id,project,path,identity,enabled,position)
 SELECT ?1,?2,?3,NULL,0,COALESCE(MAX(position)+1,0) FROM project_folder WHERE project=?2
 ON CONFLICT(project,path)DO NOTHING",
        params![Uuid::new_v4().to_string(), project, path],
    )
    .map_err(err)?;
    Ok(())
}
pub(crate) fn verified(path: String, saved: String) -> Result<PathBuf> {
    let p = PathBuf::from(path);
    let current = p
        .canonicalize()
        .map_err(|_| "A project folder changed. Choose it again before using it.")?;
    if current != p || identity(&p)? != saved {
        return Err("A project folder changed. Choose it again before using it.".into());
    }
    Ok(p)
}
/// List the enabled roots in stable order without requiring every grant to still exist.
/// Callers that use a root must validate that specific root with `scope_at`.
pub fn roots(db: &Connection, project: &str) -> Result<Vec<PathBuf>> {
    exists(db, project)?;
    let mut q = db
        .prepare("SELECT path FROM project_folder WHERE project=?1 AND enabled=1 AND identity IS NOT NULL ORDER BY position,id")
        .map_err(err)?;
    let rows = q
        .query_map([project], |r| r.get::<_, String>(0))
        .map_err(err)?;
    rows.map(|r| r.map(PathBuf::from).map_err(err)).collect()
}
/// Verify only the indexed grant the current operation is about to access.
pub fn scope_at(db: &Connection, project: &str, index: usize) -> Result<PathBuf> {
    exists(db, project)?;
    let offset = i64::try_from(index).map_err(err)?;
    let row: Option<(String, String)> = db
        .query_row(
            "SELECT path,identity FROM project_folder WHERE project=?1 AND enabled=1 AND identity IS NOT NULL ORDER BY position,id LIMIT 1 OFFSET ?2",
            params![project, offset],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(err)?;
    let (path, identity) = row.ok_or("Folder has no active project grant")?;
    verified(path, identity)
}
pub fn scope(db: &Connection, project: &str) -> Result<Vec<PathBuf>> {
    exists(db, project)?;
    let mut q = db
        .prepare("SELECT path,identity FROM project_folder WHERE project=?1 AND enabled=1 AND identity IS NOT NULL ORDER BY position,id")
        .map_err(err)?;
    let rows = q
        .query_map([project], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(err)?;
    rows.map(|r| {
        r.map_err(err)
            .and_then(|(path, identity)| verified(path, identity))
    })
    .collect()
}
/// Agent-requested writes to project-owned settings must only use a currently approved primary.
pub fn primary_root(db: &Connection, project: &str) -> Result<Option<PathBuf>> {
    exists(db, project)?;
    let primary:Option<(String,Option<String>,bool)>=db.query_row("SELECT path,identity,enabled FROM project_folder WHERE project=?1 ORDER BY position,id LIMIT 1",[project],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(err)?;
    match primary {
        Some((p, Some(i), true)) => verified(p, i).map(Some),
        _ => Ok(None),
    }
}
pub fn snapshot(db: &Connection) -> Result<Value> {
    let mut q=db.prepare("SELECT p.id,p.name,(SELECT count(*) FROM task_project t WHERE t.project=p.id AND NOT EXISTS (SELECT 1 FROM new_draft d WHERE d.task=t.task)) FROM local_project p ORDER BY name COLLATE NOCASE,id").map_err(err)?;
    let mut f=db.prepare("SELECT id,path,enabled,identity IS NOT NULL FROM project_folder WHERE project=?1 ORDER BY position,id").map_err(err)?;
    let mut projects = vec![];
    for row in q
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(err)?
    {
        let (id, name, tasks) = row.map_err(err)?;
        let folders = f
            .query_map([&id], |r| {
                Ok(Folder {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    enabled: r.get(2)?,
                    approved: r.get(3)?,
                })
            })
            .map_err(err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(err)?;
        projects.push(Project {
            skills: crate::skills::project_skills(db, &id).map_err(err)?,
            id,
            name,
            folders,
            tasks,
        });
    }
    Ok(json!({"selected":selected(db)?,"projects":projects}))
}
pub fn dispatch(db: &mut Connection, r: Value) -> Result<Value> {
    let get = |k: &str| r[k].as_str().ok_or_else(|| format!("Missing {k}"));
    let action = get("action")?;
    let mut created = None;
    let tx = db.transaction().map_err(err)?;
    match action {
        "projects.list" => {}
        "projects.create" => {
            let id = create(&tx, get("name")?)?;
            if let Some(sources) = r.get("sources") {
                for receipt in sources.as_array().ok_or("Invalid source folders")? {
                    let receipt = receipt.as_str().ok_or("Choose the folder again")?;
                    let (path, identity) = tx.query_row(
                        "DELETE FROM picked_project_source WHERE id=?1 AND picked >= unixepoch()-86400 RETURNING path,identity",
                        [receipt], |r| Ok((r.get(0)?, r.get(1)?))
                    ).optional().map_err(err)?.ok_or("Choose the source folder again")?;
                    grant_selected(&tx, &id, &verified(path, identity)?)?;
                }
            }
            select(&tx, Some(&id))?;
            created = Some(id);
        }
        "projects.select" => {
            let project = r.get("project").ok_or("Missing project")?;
            if !project.is_null() && !project.is_string() {
                return Err("Invalid project".into());
            }
            select(&tx, project.as_str())?;
        }
        "projects.skill" => {
            let id = get("project")?;
            exists(&tx, id)?;
            crate::skills::update_project_skill(
                &tx,
                id,
                get("name")?,
                r["enabled"].as_bool().ok_or("Missing enabled flag")?,
            )
            .map_err(err)?;
        }
        "projects.move_session" => {
            let task = get("task")?;
            let target = match r.get("project") {
                Some(Value::Null) => None,
                Some(Value::String(id)) => {
                    exists(&tx, id)?;
                    Some(id.as_str())
                }
                _ => return Err("Choose a project".into()),
            };
            let available: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM task WHERE id=? AND archived=0)",
                    [task],
                    |r| r.get(0),
                )
                .map_err(err)?;
            if !available {
                return Err("Session is no longer available".into());
            }
            if bound_project(&tx, task)?.as_deref() != target {
                let active: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM agent_run WHERE task_id=? AND state IN ('running','awaiting_approval'))", [task], |r|r.get(0)).map_err(err)?;
                if active {
                    return Err("Finish or stop the current run before moving this session.".into());
                }
                tx.execute("DELETE FROM task_checkout WHERE task=?", [task])
                    .map_err(err)?;
                tx.execute(
                    "UPDATE tool_run_policy SET valid=0 WHERE task=? AND valid=1",
                    [task],
                )
                .map_err(err)?;
                bind_task(&tx, task, target)?;
            }
        }
        "projects.rename" => {
            let id = get("project")?;
            exists(&tx, id)?;
            tx.execute(
                "UPDATE local_project SET name=?2 WHERE id=?1",
                params![id, validate_name(get("name")?)?],
            )
            .map_err(err)?;
        }
        "projects.delete" => {
            let id = get("project")?;
            exists(&tx, id)?;
            tx.execute("DELETE FROM project_skills WHERE project=?1", [id])
                .map_err(err)?;
            tx.execute("DELETE FROM local_project WHERE id=?1", [id])
                .map_err(err)?;
        }
        "projects.folder.remove" | "projects.folder.primary" | "projects.folder.enable" => {
            let id = get("folder")?;
            let project = get("project")?;
            exists(&tx, project)?;
            let (sql, require_grant) = match action {
                "projects.folder.remove" => (
                    "DELETE FROM project_folder WHERE id=?1 AND project=?2",
                    false,
                ),
                "projects.folder.primary" => (
                    "UPDATE project_folder SET position=(SELECT MIN(position)-1 FROM project_folder WHERE project=?2) WHERE id=?1 AND project=?2",
                    false,
                ),
                _ => (
                    "UPDATE project_folder SET enabled=?3 WHERE id=?1 AND project=?2 AND identity IS NOT NULL",
                    true,
                ),
            };
            let n = if require_grant {
                tx.execute(
                    sql,
                    params![
                        id,
                        project,
                        r["enabled"].as_bool().ok_or("Missing enabled flag")?
                    ],
                )
            } else {
                tx.execute(sql, params![id, project])
            }
            .map_err(err)?;
            if n == 0 {
                return Err(
                    "Choose the folder with the native picker first, or refresh the project."
                        .into(),
                );
            }
        }
        _ => return Err("Unknown project action".into()),
    }
    let mut value = snapshot(&tx)?;
    value["action"] = json!(action);
    value["created"] = json!(created);
    tx.commit().map_err(err)?;
    Ok(value)
}
