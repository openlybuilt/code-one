use super::{
    Mode, Proposal, Result, e,
    policy::{Grant, MAX_CONTENT},
};
use crate::workspace::SaveResult;
use serde_json::{Value, json};

pub struct Execution {
    pub(super) id: String,
    pub(super) proposal: Proposal,
    pub(super) grant: Option<Grant>,
    pub(super) mode: Mode,
}
pub struct Completed {
    pub id: String,
    pub ok: bool,
    pub output: Value,
}
impl Execution {
    pub fn execute_with_db(self, db: &std::sync::Mutex<rusqlite::Connection>) -> Completed {
        if let (Proposal::SaveSkill { name, content, .. }, Some(grant)) =
            (&self.proposal, &self.grant)
        {
            let result = db.lock().map_err(e).and_then(|mut db| {
                crate::skills::save_at_handle(
                    &mut db,
                    &grant.path,
                    grant.handle.try_clone().map_err(e)?,
                    name,
                    content,
                )
                .map_err(e)
            });
            return match result {
                Ok(skill) => Completed {
                    id: self.id,
                    ok: true,
                    output: json!(skill),
                },
                Err(error) => Completed {
                    id: self.id,
                    ok: false,
                    output: json!({"error":error}),
                },
            };
        }
        self.execute()
    }
    pub fn execute(self) -> Completed {
        let result = self.perform();
        let (ok, output) = match result {
            Ok(v) => (true, v),
            Err(reason) => (false, json!({"error":reason})),
        };
        Completed {
            id: self.id,
            ok,
            output,
        }
    }
    fn perform(&self) -> Result<Value> {
        if self.proposal.online() {
            return super::research::run(&self.proposal);
        }
        let grant = self
            .grant
            .as_ref()
            .ok_or("A local folder grant is required")?;
        let ws = &grant.workspace;
        match &self.proposal {
            Proposal::InspectPath {
                path,
                operation,
                reference,
                limit,
            } => super::inspect_path::run(grant, path, operation, reference.as_deref(), *limit),
            Proposal::ReadPlan { path } => Ok(json!(
                ws.read_bounded(0, path, MAX_CONTENT as u64).map_err(e)?
            )),
            Proposal::WritePlan {
                path,
                content,
                expected_revision,
            } => {
                let revision = if let Some(revision) = expected_revision {
                    match ws.save(0, path, revision, content).map_err(e)? {
                        SaveResult::Saved { revision } => revision,
                        SaveResult::Conflict { .. } => {
                            return Err("Plan file changed since it was read".into());
                        }
                    }
                } else {
                    ws.create(0, path, content.as_bytes()).map_err(e)?;
                    ws.read_bounded(0, path, MAX_CONTENT as u64)
                        .map_err(e)?
                        .revision
                };
                Ok(json!({"path":grant.path.join(path),"revision":revision,"bytes":content.len()}))
            }
            Proposal::SaveSkill { .. } => {
                Err("Skill registration requires an authenticated store".into())
            }
            Proposal::ReadFile { path, .. } => Ok(json!(
                ws.read_bounded(0, path, MAX_CONTENT as u64).map_err(e)?
            )),
            Proposal::EditFile {
                path,
                expected_revision,
                content,
                ..
            } => {
                let current = ws.read_bounded(0, path, MAX_CONTENT as u64).map_err(e)?;
                if current.revision != *expected_revision {
                    return Err("File changed since the reviewed revision".into());
                }
                match ws.save(0, path, expected_revision, content).map_err(e)? {
                    SaveResult::Saved { revision } => {
                        Ok(json!({"revision":revision,"bytes":content.len()}))
                    }
                    SaveResult::Conflict { .. } => Err("File changed while saving".into()),
                }
            }
            Proposal::GitRead {
                operation,
                reference,
                path,
                limit,
                ..
            } => super::git_read::run(
                grant,
                operation,
                reference.as_deref(),
                path.as_deref(),
                *limit,
            ),
            Proposal::RunCommand { args, .. } if self.mode == Mode::BuildUnrestricted => {
                super::command::run(&grant.path, args)
            }
            Proposal::RunCommand { args, .. } if self.mode == Mode::Build => {
                super::command::scoped(grant, args)
            }
            Proposal::WebSearch { .. }
            | Proposal::FetchUrl { .. }
            | Proposal::GithubRead { .. } => unreachable!("handled before filesystem access"),
            Proposal::RunCommand { args, .. } => match args[0].as_str() {
                "git" => {
                    let (operation, reference, limit) = super::git_read::from_args(args)?;
                    super::git_read::run(grant, operation, reference, None, limit)
                }
                "pwd" => Ok(json!({"directory":grant.path})),
                "ls" => {
                    let list = ws
                        .list(0, args.get(1).map(String::as_str).unwrap_or(""))
                        .map_err(e)?;
                    let total = list.len();
                    let shown = list
                        .into_iter()
                        .take(128)
                        .map(|f| json!({"name":f.name,"kind":f.kind}))
                        .collect::<Vec<_>>();
                    Ok(json!({"entries":shown,"total":total}))
                }
                "wc" => {
                    let d = ws
                        .read_bounded(0, &args[2], MAX_CONTENT as u64)
                        .map_err(e)?;
                    Ok(json!({"lines":d.text.bytes().filter(|b|*b==b'\n').count(),"path":args[2]}))
                }
                _ => Err("Unsupported scoped command".into()),
            },
        }
    }
}
