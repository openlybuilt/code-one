//! Authenticated settings UI commands. Never register this dispatcher as an agent tool.
//! Each request includes `action`, optional `project` (a stored project key), and optional
//! `before` (run-history cursor). Replies echo the page, action, project and cursor.
//! Skills: list, register {name,path}, unregister {name}, project {name,enabled}.
//! Automations: list, create {name,prompt,skills,trigger}, pause/resume/delete/result {id}.
//! Actions use the `skills.` or `automations.` prefix. Opening a finished result marks it seen.
use crate::{automations, skills};
use chrono::{DateTime, Utc};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Deserialize)]
struct Request {
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    before: Option<i64>,
    #[serde(flatten)]
    command: Action,
}

#[derive(Deserialize)]
#[serde(tag = "action")]
enum Action {
    #[serde(rename = "skills.list")]
    Skills,
    #[serde(rename = "skills.register")]
    Register {
        name: String,
        path: PathBuf,
        #[serde(default)]
        attach_project: Option<String>,
    },
    #[serde(rename = "skills.unregister")]
    Unregister { name: String },
    #[serde(rename = "skills.project")]
    ProjectSkill { name: String, enabled: bool },
    #[serde(rename = "skills.projects")]
    SkillProjects { name: String, projects: Vec<String> },
    #[serde(rename = "automations.list")]
    Automations,
    #[serde(rename = "automations.create")]
    Create {
        #[serde(default)]
        model: Option<automations::Model>,
        name: String,
        prompt: String,
        #[serde(default)]
        skills: Vec<String>,
        trigger: When,
    },
    #[serde(rename = "automations.pause")]
    Pause { id: String },
    #[serde(rename = "automations.resume")]
    Resume { id: String },
    #[serde(rename = "automations.delete")]
    Delete { id: String },
    #[serde(rename = "automations.result")]
    Result { id: String },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum When {
    Cron {
        expression: String,
        timezone: String,
    },
    Interval {
        every: String,
    },
    Once {
        at: String,
    },
    Daily {
        time: String,
        timezone: String,
    },
    Weekly {
        weekday: u8,
        time: String,
        timezone: String,
    },
}

impl When {
    fn into_trigger(self, now: i64) -> Result<automations::Trigger, String> {
        use automations::Trigger;
        fn time(s: &str) -> Result<(u8, u8), String> {
            use chrono::Timelike;
            let t = chrono::NaiveTime::parse_from_str(s, "%H:%M")
                .map_err(|_| "Enter a time in 24-hour HH:MM format")?;
            Ok((t.hour() as u8, t.minute() as u8))
        }
        match self {
            Self::Cron {
                expression,
                timezone,
            } => Trigger::cron(&expression, &timezone, now).map_err(|e| e.to_string()),
            Self::Interval { every } => Trigger::interval(&every).map_err(|e| e.to_string()),
            Self::Once { at } => {
                let at_ms = DateTime::parse_from_rfc3339(&at)
                    .map(|t| t.timestamp_millis())
                    .or_else(|_| {
                        chrono::NaiveDateTime::parse_from_str(&at, "%Y-%m-%d %H:%M")
                            .map(|t| t.and_utc().timestamp_millis())
                    })
                    .map_err(|_| "Enter a UTC date and time such as 2027-01-31 14:30")?;
                if at_ms <= now {
                    return Err("Choose a future date and time".into());
                }
                Ok(Trigger::Once { at_ms })
            }
            Self::Daily { time: s, timezone } => {
                let (hour, minute) = time(&s)?;
                Ok(Trigger::Daily {
                    hour,
                    minute,
                    timezone,
                })
            }
            Self::Weekly {
                time: s,
                timezone,
                weekday,
            } => {
                let (hour, minute) = time(&s)?;
                Ok(Trigger::Weekly {
                    weekday,
                    hour,
                    minute,
                    timezone,
                })
            }
        }
    }
}
fn stamp(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_default()
}

/// Run before taking the database lock: a user may leave the dialog open.
pub fn pick_skill(request: &Value) -> Result<Value, String> {
    let path = match request["action"].as_str() {
        Some("skills.pick_file") => skills::picker::pick(false).map_err(|e| e.to_string())?,
        Some("skills.pick_folder") => skills::picker::pick(true).map_err(|e| e.to_string())?,
        Some("skills.inspect") => Some(PathBuf::from(
            request["path"]
                .as_str()
                .ok_or("Missing selected skill path")?,
        )),
        _ => return Err("Unknown skill picker".into()),
    };
    let selected = path
        .map(|path| {
            let path = skills::source_path(&path).map_err(|e| e.to_string())?;
            let name = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|p| p.to_str())
                .unwrap_or("skill")
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                        c
                    } else {
                        '-'
                    }
                })
                .collect::<String>();
            let name = name.trim_matches(|c: char| !c.is_alphanumeric());
            let name = if name.is_empty() {
                "skill"
            } else {
                &name[..name.floor_char_boundary(100.min(name.len()))]
            };
            Ok::<_, String>(json!({"name":name,"path":path}))
        })
        .transpose()?;
    Ok(json!({"page":"skills","action":request["action"],
        "project":request["project"],"picked":selected}))
}

pub fn dispatch(db: &mut Connection, request: Value) -> Result<Value, String> {
    let action = request["action"].as_str().unwrap_or_default().to_owned();
    if action.starts_with("tasks.") {
        let mut reply = crate::todos::dispatch(db, &request)?;
        reply["action"] = json!(action);
        reply["project"] = request["project"].clone();
        return Ok(reply);
    }
    let Request {
        command,
        project,
        before,
    } = serde_json::from_value(request).map_err(|e| e.to_string())?;
    if project
        .as_ref()
        .is_some_and(|p| p.trim().is_empty() || p.len() > 4096)
    {
        return Err("Invalid project".into());
    }
    let now = Utc::now().timestamp_millis();
    let mut result = Value::Null;
    let mut reply = match command {
        Action::Skills
        | Action::Register { .. }
        | Action::Unregister { .. }
        | Action::SkillProjects { .. }
        | Action::ProjectSkill { .. } => {
            match command {
                Action::Register {
                    name,
                    path,
                    attach_project,
                } => {
                    skills::register_for_project(db, &name, &path, attach_project.as_deref())
                        .map_err(|e| e.to_string())?;
                }
                Action::Unregister { name } => {
                    skills::unregister(db, &name).map_err(|e| e.to_string())?;
                }
                Action::ProjectSkill { name, enabled } => {
                    skills::enable_for_project(
                        db,
                        project.as_deref().ok_or("Select a project")?,
                        &name,
                        enabled,
                    )
                    .map_err(|e| e.to_string())?;
                }
                Action::SkillProjects { name, projects } => {
                    skills::set_skill_projects(db, &name, &projects).map_err(|e| e.to_string())?;
                }
                _ => {}
            }
            let selected = match project.as_deref() {
                Some(p) => skills::project_skills(db, p).map_err(|e| e.to_string())?,
                None => vec![],
            };
            json!({"page":"skills","skills":skills::list(db).map_err(|e|e.to_string())?, "selected":selected,
                "projects":crate::projects::snapshot(db).map_err(|e|e.to_string())?["projects"]})
        }
        _ => {
            match command {
                Action::Create {
                    model,
                    name,
                    prompt,
                    skills: attached,
                    trigger,
                } => {
                    let known = skills::list(db).map_err(|e| e.to_string())?;
                    if let Some(missing) = attached
                        .iter()
                        .find(|n| !known.iter().any(|s| &s.name == *n))
                    {
                        return Err(format!("Unknown skill: {missing}"));
                    }
                    // Validate explicit prompt references before persisting the schedule.
                    skills::resolve(db, project.as_deref(), &prompt).map_err(|e| e.to_string())?;
                    let spec = automations::ScheduleSpec {
                        model,
                        name,
                        project: project.clone(),
                        prompt,
                        skills: attached,
                        trigger: trigger.into_trigger(now)?,
                    };
                    automations::create(db, &spec, now).map_err(|e| e.to_string())?;
                }
                Action::Pause { id } => automations::pause(db, &id).map_err(|e| e.to_string())?,
                Action::Resume { id } => {
                    automations::resume(db, &id, now).map_err(|e| e.to_string())?;
                }
                Action::Delete { id } => automations::delete(db, &id).map_err(|e| e.to_string())?,
                Action::Result { id } => {
                    let mut run = automations::get_run(db, &id).map_err(|e| e.to_string())?;
                    if run.finished_ms.is_some() {
                        automations::mark_seen(db, &id).map_err(|e| e.to_string())?;
                        run.seen = true;
                    }
                    result = json!({"name":run.spec.name,"prompt":run.spec.prompt,"started":stamp(run.started_ms),"outcome":run.outcome});
                }
                _ => {}
            }
            let schedules=automations::list(db).map_err(|e|e.to_string())?.into_iter().map(|s|json!({
                "id":s.id,"name":s.spec.name,"project":s.spec.project,"status":s.status,"trigger":s.spec.trigger,
                "next":s.next_due_ms.map(stamp),"model":s.spec.model,"skills":s.spec.skills,"prompt":s.spec.prompt
            })).collect::<Vec<_>>();
            let mut history =
                automations::recent_summaries(db, before, 21).map_err(|e| e.to_string())?;
            let has_more = history.len() > 20;
            history.truncate(20);
            for r in &mut history {
                r["started"] = json!(stamp(r["started_ms"].as_i64().unwrap_or_default()));
            }
            json!({"page":"automations","skills":skills::list(db).map_err(|e|e.to_string())?,"schedules":schedules,
                   "history":history,"has_more":has_more,"result":result,"before":before})
        }
    };
    reply["project"] = json!(project);
    reply["action"] = json!(action);
    Ok(reply)
}
