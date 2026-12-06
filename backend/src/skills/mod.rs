//! Explicit skill references and project defaults share the same durable registry.
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
};
use thiserror::Error;

mod files;
pub(crate) mod picker;

#[derive(Debug, Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error("Unknown skill: {0}")]
    Missing(String),
    #[error("Skill name or file is already registered with another binding")]
    Conflict,
    #[error(transparent)]
    File(#[from] io::Error),
    #[error(transparent)]
    Database(#[from] rusqlite::Error),
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub path: PathBuf,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResolvedSkill {
    pub name: String,
    pub path: PathBuf,
    pub markdown: String,
}

pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS skills (
            name TEXT PRIMARY KEY NOT NULL, path TEXT NOT NULL UNIQUE
        );
        CREATE TABLE IF NOT EXISTS project_skills (
            project TEXT NOT NULL, name TEXT NOT NULL REFERENCES skills(name),
            position INTEGER NOT NULL, PRIMARY KEY(project, name)
        );",
    )?;
    Ok(())
}

pub(crate) fn valid_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 100
        || !name.starts_with(char::is_alphanumeric)
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(Error::Invalid("A skill name must start with a letter or digit and use letters, digits, dots, underscores or hyphens".into()));
    }
    Ok(())
}

fn lookup(db: &Connection, name: &str) -> Result<Skill> {
    db.query_row("SELECT path FROM skills WHERE name=?1", [name], |row| {
        Ok(Skill {
            name: name.to_owned(),
            path: PathBuf::from(row.get::<_, String>(0)?),
        })
    })
    .optional()?
    .ok_or_else(|| Error::Missing(name.to_owned()))
}

fn bind(db: &Connection, name: &str, path: &Path) -> Result<Skill> {
    let value = path
        .to_str()
        .ok_or_else(|| Error::Invalid("Skill file path must be UTF-8".into()))?;
    db.execute(
        "INSERT INTO skills(name,path) VALUES(?1,?2) ON CONFLICT DO NOTHING",
        params![name, value],
    )?;
    match lookup(db, name) {
        Ok(s) if s.path == path => Ok(s),
        Ok(_) | Err(Error::Missing(_)) => Err(Error::Conflict),
        Err(e) => Err(e),
    }
}

/// Register the exact selected SKILL.md. After registration, symlink replacements are rejected.
pub fn register(db: &mut Connection, name: &str, path: &Path) -> Result<Skill> {
    register_for_project(db, name, path, None)
}

pub fn register_for_project(
    db: &mut Connection,
    name: &str,
    path: &Path,
    project: Option<&str>,
) -> Result<Skill> {
    valid_name(name)?;
    let path = source_path(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(project) = project
        && !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM local_project WHERE id=?1)",
            [project],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(Error::Invalid(
            "The selected project no longer exists.".into(),
        ));
    }
    let skill = bind(&tx, name, &path)?;
    if let Some(project) = project {
        update_project_skill(&tx, project, name, true)?;
    }
    tx.commit()?;
    Ok(skill)
}

/// Resolve one selected skill folder or file without registering it.
pub(crate) fn source_path(path: &Path) -> Result<PathBuf> {
    let path = if path.is_dir() {
        path.join("SKILL.md")
    } else {
        path.to_owned()
    };
    if !path.is_absolute() || path.file_name() != Some("SKILL.md".as_ref()) {
        return Err(Error::Invalid(
            "Choose a SKILL.md file or a folder containing SKILL.md.".into(),
        ));
    }
    let parent = path.parent().unwrap().canonicalize()?;
    let path = parent.join("SKILL.md");
    files::read(&path)?;
    Ok(path)
}

pub fn list(db: &Connection) -> Result<Vec<Skill>> {
    let mut q = db.prepare("SELECT name,path FROM skills ORDER BY name")?;
    let rows = q.query_map([], |r| {
        Ok(Skill {
            name: r.get(0)?,
            path: PathBuf::from(r.get::<_, String>(1)?),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn project_skills(db: &Connection, project: &str) -> Result<Vec<String>> {
    let mut q = db.prepare("SELECT name FROM project_skills WHERE project=?1 ORDER BY position")?;
    Ok(q.query_map([project], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn set_project_skills(db: &mut Connection, project: &str, names: &[String]) -> Result<()> {
    if project.trim().is_empty() {
        return Err(Error::Invalid("Select a project".into()));
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("DELETE FROM project_skills WHERE project=?1", [project])?;
    for (pos, name) in names.iter().enumerate() {
        lookup(&tx, name)?;
        tx.execute("INSERT INTO project_skills(project,name,position) VALUES(?1,?2,?3) ON CONFLICT(project,name) DO NOTHING", params![project,name,pos as i64])?;
    }
    tx.commit()?;
    Ok(())
}

/// Loads project defaults followed by explicit references, once each. A missing or unreadable
/// explicitly named skill is an error so a caller can retain the draft and explain the failure.
pub fn resolve(db: &Connection, project: Option<&str>, text: &str) -> Result<Vec<ResolvedSkill>> {
    let mut names = match project {
        Some(p) => project_skills(db, p)?,
        None => Vec::new(),
    };
    for segment in text.split_inclusive('}') {
        let Some(closed) = segment.strip_suffix('}') else {
            continue;
        };
        let Some((prefix, name)) = closed.rsplit_once("${") else {
            continue;
        };
        if prefix.chars().rev().take_while(|c| *c == '\\').count() % 2 == 0
            && valid_name(name).is_ok()
        {
            names.push(name.to_owned());
        }
    }
    let mut used = HashSet::new();
    let mut bytes = 0usize;
    let mut out = Vec::new();
    for name in names {
        if !used.insert(name.clone()) {
            continue;
        }
        let skill = lookup(db, &name)?;
        let markdown = files::read(&skill.path)?;
        bytes += markdown.len();
        if bytes > 512 * 1024 {
            return Err(Error::Invalid("Attached skills exceed 512 KiB".into()));
        }
        out.push(ResolvedSkill {
            name,
            path: skill.path,
            markdown,
        });
    }
    Ok(out)
}

/// The host supplies a trusted existing skills directory. The agent supplies only a name and
/// Markdown. Repeating an identical save succeeds. Existing different content is never replaced.
pub fn save_requested(
    db: &mut Connection,
    skills_root: &Path,
    name: &str,
    markdown: &str,
) -> Result<Skill> {
    valid_name(name)?;
    files::check(markdown)?;
    if !skills_root.is_absolute() {
        return Err(Error::Invalid("Select an absolute skills directory".into()));
    }
    let root = skills_root.canonicalize()?;
    save_to(db, &root, name, markdown)
}

/// The selected project primary directory is the authority boundary. Create its standard
/// skill library using directory handles, even when this is the project's first skill.
pub fn save_in_project(
    db: &mut Connection,
    project_root: &Path,
    name: &str,
    markdown: &str,
) -> Result<Skill> {
    valid_name(name)?;
    files::check(markdown)?;
    if !project_root.is_absolute() {
        return Err(Error::Invalid(
            "Select an absolute project directory".into(),
        ));
    }
    let root = project_root.canonicalize()?;
    files::ensure_project_library(&root)?;
    save_to(db, &root.join(".opencode").join("skills"), name, markdown)
}

/// Use the same directory handle whose identity was verified at human approval.
pub(crate) fn save_at_handle(
    db: &mut Connection,
    root: &Path,
    handle: std::fs::File,
    name: &str,
    markdown: &str,
) -> Result<Skill> {
    valid_name(name)?;
    files::check(markdown)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let skill = bind(
        &tx,
        name,
        &root.join(".opencode/skills").join(name).join("SKILL.md"),
    )?;
    files::save_project_handle(handle, name, markdown)?;
    tx.commit()?;
    Ok(skill)
}
fn save_to(db: &mut Connection, root: &Path, name: &str, markdown: &str) -> Result<Skill> {
    let path = root.join(name).join("SKILL.md");
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let skill = bind(&tx, name, &path)?;
    files::save(root, name, markdown)?;
    tx.commit()?;
    Ok(skill)
}

/// Remove a library entry and its project defaults, leaving the selected file on disk.
pub fn unregister(db: &mut Connection, name: &str) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    lookup(&tx, name)?;
    tx.execute("DELETE FROM project_skills WHERE name=?1", [name])?;
    tx.execute("DELETE FROM skills WHERE name=?1", [name])?;
    tx.commit()?;
    Ok(())
}

/// Update one project default without replacing concurrent changes to other defaults.
/// An empty selection keeps the global skill available for explicit attachment.
pub fn set_skill_projects(db: &mut Connection, name: &str, projects: &[String]) -> Result<()> {
    if projects.len() > 1024 {
        return Err(Error::Invalid("Choose up to 1024 projects.".into()));
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    lookup(&tx, name)?;
    for project in projects {
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM local_project WHERE id=?1)",
            [project],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::Invalid(
                "A selected project no longer exists.".into(),
            ));
        }
    }
    tx.execute("DELETE FROM project_skills WHERE name=?1", [name])?;
    for project in projects {
        update_project_skill(&tx, project, name, true)?;
    }
    tx.commit()?;
    Ok(())
}

pub fn enable_for_project(
    db: &mut Connection,
    project: &str,
    name: &str,
    enabled: bool,
) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    update_project_skill(&tx, project, name, enabled)?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn update_project_skill(
    tx: &Connection,
    project: &str,
    name: &str,
    enabled: bool,
) -> Result<()> {
    if project.trim().is_empty() || project.len() > 4096 {
        return Err(Error::Invalid("Select a project".into()));
    }
    lookup(tx, name)?;
    if enabled {
        tx.execute(
            "INSERT INTO project_skills(project,name,position)
            SELECT ?1,?2,COALESCE(MAX(position)+1,0) FROM project_skills WHERE project=?1
            ON CONFLICT(project,name) DO NOTHING",
            params![project, name],
        )?;
    } else {
        tx.execute(
            "DELETE FROM project_skills WHERE project=?1 AND name=?2",
            params![project, name],
        )?;
    }
    Ok(())
}
