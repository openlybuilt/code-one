//! Host-owned actions. Unrestricted execution requires an independently armed session.
//! The model/provider interface never has access to begin, set_mode or native confirmation.
mod command;
mod git_read;
mod inspect_path;
mod read_command;
mod response;
pub use response::assistant_text;
pub use response::text as response_text;
mod research;
mod updates;
mod web_read;
pub use updates::preview as progress_update;
mod execute;
mod plans;
mod policy;
pub use plans::read as read_plan;
mod preview;
mod scope;
pub use execute::{Completed, Execution};
pub use policy::{Mode, Proposal};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
pub use scope::editor_context;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Mutex};
pub type Result<T> = std::result::Result<T, String>;
fn e(v: impl std::fmt::Display) -> String {
    v.to_string()
}
#[derive(Default)]
pub struct Host {
    armed: Mutex<HashSet<String>>,
}
#[derive(Serialize)]
pub struct Review {
    pub id: String,
    pub task: String,
    pub run: String,
    pub mode: Mode,
    pub root: String,
    pub proposal: Proposal,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    #[serde(default)]
    code_one_update: Option<String>,
    code_one_proposal: Proposal,
}
/// Only protocol syntax/argument errors are safe to regenerate. Grant, identity and
/// storage errors must stop the run rather than invite permission changes.
pub fn repairable_request(error: &str) -> bool {
    error.starts_with("Invalid tool request: ")
}
/// Startup only. Side effects cannot be retried following a backend interruption.
pub fn schema(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS task_tool_mode(task TEXT PRIMARY KEY REFERENCES task(id) ON DELETE CASCADE,mode TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS tool_run_policy(run TEXT PRIMARY KEY,task TEXT NOT NULL REFERENCES task(id) ON DELETE CASCADE,mode TEXT NOT NULL,project TEXT,valid INTEGER NOT NULL DEFAULT 1);
 DROP TRIGGER IF EXISTS changed_checkout_grants;
 DROP TRIGGER IF EXISTS removed_checkout_grants;
 CREATE TRIGGER changed_checkout_grants AFTER UPDATE OF position,enabled,identity,path ON project_folder
 WHEN OLD.position IS NOT NEW.position OR OLD.enabled IS NOT NEW.enabled OR OLD.identity IS NOT NEW.identity OR OLD.path IS NOT NEW.path BEGIN
 UPDATE tool_run_policy SET valid=0 WHERE project=OLD.project AND valid=1 AND task IN(SELECT task FROM task_checkout WHERE folder=OLD.id); END;
 CREATE TRIGGER removed_checkout_grants AFTER DELETE ON project_folder BEGIN
 UPDATE tool_run_policy SET valid=0 WHERE project=OLD.project AND valid=1 AND task IN(SELECT task FROM task_checkout WHERE folder=OLD.id); END;
 CREATE TABLE IF NOT EXISTS tool_review(id TEXT PRIMARY KEY,task TEXT NOT NULL REFERENCES task(id) ON DELETE CASCADE,run TEXT NOT NULL,project TEXT NOT NULL,root TEXT NOT NULL,identity TEXT NOT NULL,mode TEXT NOT NULL,proposal TEXT NOT NULL,state TEXT NOT NULL,output TEXT,created INTEGER NOT NULL DEFAULT(unixepoch()),updated INTEGER NOT NULL DEFAULT(unixepoch()));
 CREATE UNIQUE INDEX IF NOT EXISTS tool_one_pending ON tool_review(task) WHERE state IN ('pending','executing');
 CREATE TABLE IF NOT EXISTS tool_commentary(run TEXT PRIMARY KEY REFERENCES agent_run(id) ON DELETE CASCADE,at INTEGER NOT NULL,body TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS tool_event(sequence INTEGER PRIMARY KEY,review TEXT NOT NULL REFERENCES tool_review(id) ON DELETE CASCADE,at INTEGER NOT NULL DEFAULT(unixepoch()),state TEXT NOT NULL);
 CREATE TRIGGER IF NOT EXISTS tool_event_insert AFTER INSERT ON tool_review BEGIN INSERT INTO tool_event(review,state)VALUES(new.id,new.state); END;
 CREATE TRIGGER IF NOT EXISTS tool_event_update AFTER UPDATE OF state ON tool_review WHEN new.state!=old.state BEGIN INSERT INTO tool_event(review,state)VALUES(new.id,new.state); END;
 ").map_err(e)
}
/// Mark interrupted work only at actual backend startup, never during an offline import.
pub fn recover(db: &Connection) -> Result<()> {
    db.execute_batch("
 UPDATE tool_run_policy SET valid=0 WHERE valid=1;
 UPDATE tool_review SET state='interrupted',updated=unixepoch() WHERE state IN ('pending','executing');
 UPDATE task_tool_mode SET mode='build' WHERE mode='build_unrestricted';").map_err(e)
}
pub fn init(db: &Connection) -> Result<()> {
    schema(db)?;
    recover(db)
}
fn task_exists(db: &Connection, task: &str) -> Result<()> {
    if db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM task WHERE id=?1)",
            [task],
            |r| r.get::<_, bool>(0),
        )
        .map_err(e)?
    {
        Ok(())
    } else {
        Err("Task does not exist".into())
    }
}
pub fn mode_for_task(db: &Connection, task: &str) -> Result<Mode> {
    task_exists(db, task)?;
    db.query_row(
        "SELECT mode FROM task_tool_mode WHERE task=?1",
        [task],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .map_err(e)?
    .as_deref()
    .map(Mode::parse)
    .transpose()
    .map(Option::unwrap_or_default)
}
fn change_mode(db: &mut Connection, task: &str, mode: Mode) -> Result<()> {
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(e)?;
    task_exists(&tx, task)?;
    if tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM tool_review WHERE task=?1 AND state='executing')",
            [task],
            |r| r.get::<_, bool>(0),
        )
        .map_err(e)?
    {
        return Err("Wait for the approved action to finish before changing modes.".into());
    }
    tx.execute("INSERT INTO task_tool_mode(task,mode)VALUES(?1,?2) ON CONFLICT(task)DO UPDATE SET mode=excluded.mode",params![task,mode.value()]).map_err(e)?;
    tx.execute("UPDATE tool_review SET state='expired',updated=unixepoch() WHERE task=?1 AND state='pending'",[task]).map_err(e)?;
    tx.execute(
        "UPDATE tool_run_policy SET valid=0 WHERE task=?1 AND valid=1",
        [task],
    )
    .map_err(e)?;
    tx.commit().map_err(e)
}
fn expire(db: &Connection) -> Result<()> {
    db.execute("UPDATE tool_review SET state='expired',updated=unixepoch() WHERE state='pending' AND created<=unixepoch()-900",[]).map_err(e)?;
    Ok(())
}
impl Host {
    pub fn forget_task(&self, task: &str) {
        if let Ok(mut armed) = self.armed.lock() {
            armed.remove(task);
        }
    }

    pub fn set_mode(&self, db: &mut Connection, task: &str, next: Mode) -> Result<()> {
        if next == Mode::BuildUnrestricted {
            return Err("Unrestricted mode requires confirmation in the local desktop app".into());
        }
        change_mode(db, task, next)?;
        self.armed.lock().map_err(e)?.remove(task);
        Ok(())
    }
    /// Human operation only. The caller must present an independent native-app confirmation,
    /// verify a local-desktop origin, and call only after the user explicitly accepts.
    pub fn enable_after_native_confirmation(&self, db: &mut Connection, task: &str) -> Result<()> {
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (db, task);
            Err("Unrestricted execution is unavailable on this host".into())
        }
        #[cfg(any(unix, windows))]
        {
            change_mode(db, task, Mode::BuildUnrestricted)?;
            self.armed.lock().map_err(e)?.insert(task.to_owned());
            Ok(())
        }
    }
    fn authorized_mode(&self, db: &Connection, task: &str) -> Result<Mode> {
        let mode = mode_for_task(db, task)?;
        if mode == Mode::BuildUnrestricted && !self.armed.lock().map_err(e)?.contains(task) {
            return Err("Unrestricted permission expired".into());
        }
        Ok(mode)
    }
    /// Call inside the same transaction that inserts a new agent_run. Never rebind a run
    /// after a mode change, even when the next mode happens to have the same name.
    pub fn context_for_run(
        &self,
        db: &Connection,
        task: &str,
        run: &str,
    ) -> Result<Option<String>> {
        let m = self.authorized_mode(db, task)?;
        let project = scope::binding(db, task)?;
        db.execute(
            "INSERT INTO tool_run_policy(run,task,mode,project) VALUES(?1,?2,?3,?4)",
            params![run, task, m.value(), project],
        )
        .map_err(e)?;
        self.context(db, task)
    }
    /// Revalidate the frozen run policy before putting host permissions into a provider's
    /// system instructions. Conversation text can never supply or widen this policy.
    pub fn context_for_provider(
        &self,
        db: &Connection,
        task: &str,
        run: &str,
    ) -> Result<Option<String>> {
        let mode = self.authorized_mode(db, task)?;
        let project = scope::binding(db, task)?;
        let valid: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM tool_run_policy p JOIN agent_run a ON a.id=p.run AND a.task_id=p.task
             WHERE p.run=?1 AND p.task=?2 AND p.valid=1 AND p.mode=?3 AND p.project IS ?4 AND a.state='running')",
            params![run, task, mode.value(), project], |r| r.get(0),
        ).map_err(e)?;
        if !valid {
            return Err(
                "This run's mode or folder access changed. Send a new message to continue.".into(),
            );
        }
        let mut context = self.context(db, task)?;
        if let Some(instructions) = &mut context {
            instructions.push_str(&updates::instructions(db, run)?);
        }
        Ok(context)
    }
    pub fn context(&self, db: &Connection, task: &str) -> Result<Option<String>> {
        let mode = self.authorized_mode(db, task)?;
        let permissions = match mode {
            Mode::Manual | Mode::ManualNoApproval => {
                "Manual: explain, review, and show implementation code or complete examples in chat, including fenced code blocks. You may inspect local files, directory listings, Git history, status, and diffs with read-only tools, including paths outside project grants through inspect_path. Never require Build just to inspect Git history. Never request tools to write or edit files, save plans or skills, or run commands that modify the computer. The human applies any suggested code."
            }
            Mode::Plan => {
                "Planning: source folders remain read-only. Inspect granted files and directory listings; write design documents only with write_plan in the separate AI plans folder. Never edit project files or save skills."
            }
            Mode::BuildUnrestricted => {
                "Unrestricted: execute host actions automatically without asking for individual approval. The user has already enabled computer access for this session. Use the host tool bridge; its recorded results confirm execution."
            }
            Mode::Build => {
                "Read/write within granted folders: you CAN edit existing files with edit_file after reading their current revision. This session is NOT read-only. The host applies edits after human approval, independently of the provider's read-only scratch sandbox."
            }
        };
        let binding = scope::binding(db, task)?;
        let project = binding.unwrap_or_default();
        let start = if project.is_empty() {
            None
        } else {
            scope::start(db, task, &project)?
        };
        let roots = if project.is_empty() {
            vec![]
        } else {
            scope::roots(db, &project)?
        };
        let mut instructions = format!(
            "Current mode: {}. {permissions} To request exactly one tool, reply with a single JSON object matching {{\"code_one_update\":\"I’ll inspect the current files, then make the change.\",\"code_one_proposal\":{{\"tool\":\"read_file\",\"root\":0,\"path\":\"relative/file\"}}}}. {} Output only that JSON object for a tool request, with no prose or Markdown fences before or after it. Put code_one_update first when giving a brief progress message. It is optional between milestones; the next instruction says when an update is due. Describe actual work and findings in one or two sentences, without repeating a plan on every tool call. Never claim you executed an action before receiving its result. Root indexes and directories: {}. Reads and edits are limited to 64 KiB. ",
            mode.value(),
            if mode.automatic() {
                "Allowed host actions execute automatically without asking for approval. Never ask the user to approve them in chat. Manual: No approval retains all Manual read-only restrictions."
            } else {
                "Each action requires human approval."
            },
            serde_json::to_string(&roots).map_err(e)?
        );
        instructions.push_str("Use git_read with root, operation (log, show, status, diff), optional reference and path, and limit (1–100, default 20) to inspect Git without modifying it. Git history is available in Manual and Plan. If this folder has no .git directory, Manual can inspect the original repository through inspect_path; other scoped modes can ask the user to add the original repository. ");
        instructions.push_str(research::INSTRUCTIONS);
        if matches!(
            mode,
            Mode::Manual | Mode::ManualNoApproval | Mode::BuildUnrestricted
        ) {
            instructions.push_str(inspect_path::INSTRUCTIONS);
        }
        if roots.is_empty() {
            instructions.push_str(" No local source folder is granted. Online research is still available. Manual can use inspect_path for local inspection without opening a folder; other scoped modes need the user to open or add a source folder. ");
        }
        if mode == Mode::Plan {
            instructions.push_str(plans::instructions());
            instructions.push(' ');
        }
        if let Some(start) = start {
            let at = roots
                .iter()
                .position(|p| p == &start)
                .ok_or("The selected checkout is no longer available.")?;
            instructions.push_str(&format!("The user selected root {at} as this task's starting directory. Use root {at} for file and command requests unless the user requests a different granted root. "));
        }
        if matches!(mode, Mode::Build | Mode::BuildUnrestricted) {
            instructions.push_str("When the user asks to save a skill, request tool save_skill with root 0, name and content (the complete SKILL.md). To edit an existing text file, use tool edit_file with root, path, expected_revision from a read, and content containing the entire new text. ");
        }
        if mode == Mode::BuildUnrestricted {
            instructions.push_str("For run_command provide root and args, an array beginning with an absolute executable followed by arguments. Commands can affect files outside the project and execute automatically under the already granted unrestricted permission.");
        } else if mode == Mode::Build {
            instructions.push_str("For run_command provide root and args, an array beginning with an executable followed by arguments, for example [\"cargo\",\"build\"], [\"cargo\",\"run\"], or [\"cargo\",\"test\"]. You CAN compile, run, test, create files, and install project dependencies in Build mode after human approval. Commands run in the selected root under an OS sandbox: workspace writes, normal toolchain reads, networking, and a separate build cache are allowed; unrelated personal files, credentials, and system changes are not. Use Build: Unrestricted only when the requested action actually requires access beyond this boundary. Commands have a five-minute timeout and bounded output. If the sandbox helper is missing or denies access, explain the specific issue; do not claim this session is read-only.");
        } else {
            instructions.push_str("For run_command provide root and args as one of [\"pwd\"], [\"ls\"], [\"ls\",\"relative-directory\"], [\"wc\",\"-l\",\"relative-file\"]. Read-only git log, git show <revision>, git status, and git diff are also supported; prefer git_read for bounded history and path filtering. Never recommend Build for these reads. Editing, compiling, running, or testing project code requires the Agent layout with Build selected. Build modes are disabled in the Editor layout.");
        }
        instructions.push_str(" For run_command the only fields are tool, root and args; never add timeout or other fields. Each argument is limited to 64 KiB and all arguments together to 128 KiB (24 KiB on Windows). Split larger work into successive actions. Foreground commands have a five-minute host timeout, and leftover child processes are cleaned up. This does NOT prohibit starting services managed by an existing external daemon. When this mode permits commands, use docker start NAME without --attach, docker run --detach ..., or docker compose up --detach to start persistent containers; these CLI commands return while Docker keeps the service running. Do not stop at docker create or tell the user to run a supported detached start manually. Inspect existing container state first, start the existing container rather than recreating it, then verify running state and readiness (for example docker inspect and docker exec NAME pg_isready for PostgreSQL) before claiming success. If Docker or its socket is outside the Build sandbox, report the actual denial and request Build: Unrestricted; never silently broaden permissions. Foreground servers such as cargo run are still bounded commands; do not try to keep them alive with shell backgrounding or nohup.");
        Ok(Some(instructions))
    }
    /// Call while the issuing run is still running. Ordinary text returns None. A model's
    /// approval-like words or embedded code block are never interpreted as a control message.
    pub fn propose(
        &self,
        db: &mut Connection,
        task: &str,
        run: &str,
        response: &str,
    ) -> Result<Option<Review>> {
        if !response.trim_start().starts_with('{') {
            if response::split(response, false).is_some() {
                return Err("Invalid tool request: output only the tool JSON object; put progress inside code_one_update, without surrounding prose or Markdown fences".into());
            }
            return Ok(None);
        }
        let candidate = response.trim_start().trim_start_matches('{').trim_start();
        let parsed = serde_json::from_str::<Value>(response);
        if !candidate.starts_with("\"code_one_proposal\"")
            && !candidate.starts_with("\"code_one_update\"")
            && !parsed
                .as_ref()
                .is_ok_and(|v| v.get("code_one_proposal").is_some())
        {
            return Ok(None);
        }
        if response.len() > 512 * 1024 {
            return Err("Tool proposal exceeds its size limit".into());
        }
        let envelope = serde_json::from_str::<Envelope>(response)
            .map_err(|e| format!("Invalid tool request: {e}"))?;
        let update = envelope
            .code_one_update
            .as_deref()
            .map(updates::validate)
            .transpose()?;
        let mut p = envelope.code_one_proposal;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(e)?;
        let m = self.authorized_mode(&tx, task)?;
        p.validate(m).map_err(|e| {
            if e == "Invalid command arguments" {
                format!("Invalid tool request: {e}; split large scripts into smaller actions")
            } else {
                e
            }
        })?;
        let binding = scope::binding(&tx, task)?;
        let valid:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM agent_run r JOIN tool_run_policy p ON p.run=r.id AND p.task=r.task_id WHERE r.id=?1 AND r.task_id=?2 AND r.state='running' AND p.valid=1 AND p.mode=?3 AND p.project IS ?4)",params![run,task,m.value(),binding],|r|r.get(0)).map_err(e)?;
        if !valid {
            return Err("The issuing run is no longer active".into());
        }
        let project = binding.unwrap_or_default();
        inspect_path::normalize(&mut p)?;
        let g = if let Proposal::InspectPath {
            path, operation, ..
        } = &p
        {
            Some(inspect_path::grant(path, operation)?)
        } else if p.online() {
            None
        } else if matches!(p, Proposal::ReadPlan { .. } | Proposal::WritePlan { .. }) {
            Some(plans::for_run(&tx, task, run)?)
        } else {
            Some(scope::grant(&tx, &project, p.root())?)
        };
        if matches!(p, Proposal::SaveSkill { .. })
            && scope::primary(&tx, &project)?.as_ref() != g.as_ref().map(|g| &g.path)
        {
            return Err("Choose the project primary folder to save a skill".into());
        }
        let root = g
            .as_ref()
            .map(|g| g.path.to_str().ok_or("Invalid grant"))
            .transpose()?
            .unwrap_or("Online research")
            .to_owned();
        let identity = g.as_ref().map(|g| g.identity.as_str()).unwrap_or("online");
        expire(&tx)?;
        let id = uuid::Uuid::new_v4().to_string();
        let body = serde_json::to_string(&p).map_err(e)?;
        tx.execute("INSERT INTO tool_review(id,task,run,project,root,identity,mode,proposal,state)VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'pending')",params![id,task,run,project,root,identity,m.value(),body]).map_err(e)?;
        if let Some(update) = update.filter(|text| !text.is_empty()) {
            updates::record(&tx, task, run, update)?;
        }
        tx.commit().map_err(e)?;
        Ok(Some(Review {
            id,
            task: task.into(),
            run: run.into(),
            mode: m,
            root,
            proposal: p,
        }))
    }
    pub fn snapshot(&self, db: &Connection, task: &str) -> Result<Value> {
        let mode = mode_for_task(db, task)?;
        expire(db)?;
        let mut q=db.prepare("SELECT id,mode,root,proposal,state,updated,output FROM tool_review WHERE task=?1 ORDER BY rowid DESC LIMIT 20").map_err(e)?;
        let rows = q
            .query_map([task], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            })
            .map_err(e)?;
        let mut reviews = vec![];
        for r in rows {
            let (id, m, root, body, state, time, output) = r.map_err(e)?;
            let p: Proposal = serde_json::from_str(&body).map_err(e)?;
            let reason = if state == "failed" {
                output
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .and_then(|s| s["error"].as_str().map(str::to_owned))
            } else {
                None
            };
            reviews.push(json!({"id":id,"mode":m,"root":root,"kind":p.kind(),"proposal":if state=="pending"{Some(p)}else{None},"state":state,"updated":time,"reason":reason}));
        }
        Ok(
            json!({"task":task,"mode":mode,"reviews":reviews,"plans":plans::list(task).unwrap_or_default()}),
        )
    }
    /// Backend worker only: reuse every immutable-proposal and grant check. No request
    /// payload can enable this path; the user must select an automatic mode first.
    pub fn begin_automatic(
        &self,
        db: &mut Connection,
        task: &str,
        id: &str,
    ) -> Result<Option<Execution>> {
        if !self.authorized_mode(db, task)?.automatic() {
            return Err("Select Manual: No approval or enable Build: Unrestricted first".into());
        }
        self.begin(db, task, id, true, true)
    }
    /// Approve/refuse a stored immutable proposal by ID, without supplying any new tool arguments.
    /// Persist the executing transition before returning an Execution. Release the DB lock before execute().
    pub fn begin(
        &self,
        db: &mut Connection,
        task: &str,
        id: &str,
        approve: bool,
        local_native: bool,
    ) -> Result<Option<Execution>> {
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(e)?;
        expire(&tx)?;
        let row=tx.query_row("SELECT mode,project,root,identity,proposal,run FROM tool_review WHERE id=?1 AND task=?2 AND state='pending'",params![id,task],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?))).optional().map_err(e)?;
        let Some((previous, project, root, identity, raw, issuing_run)) = row else {
            tx.commit().map_err(e)?;
            return Err("There is no pending approval for this action".into());
        };
        if !approve {
            tx.execute(
                "UPDATE tool_review SET state='refused',updated=unixepoch() WHERE id=?1",
                [id],
            )
            .map_err(e)?;
            tx.commit().map_err(e)?;
            return Ok(None);
        }
        let current: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM tool_review r
            JOIN agent_run a ON a.id=r.run AND a.task_id=r.task
            JOIN tool_run_policy p ON p.run=r.run AND p.task=r.task
            JOIN task t ON t.id=r.task WHERE r.id=?1 AND t.archived=0 AND p.valid=1
            AND p.mode=r.mode AND coalesce(p.project,'')=r.project AND a.state='awaiting_approval')",
                [id],
                |r| r.get(0),
            )
            .map_err(e)?;
        if !current {
            return Err(
                "Restore the task and verify the issuing run is still awaiting approval.".into(),
            );
        }
        let m = self.authorized_mode(&tx, task)?;
        if m == Mode::BuildUnrestricted && !local_native {
            return Err("Approve unrestricted actions in the local desktop app".into());
        }
        let p: Proposal = serde_json::from_str(&raw).map_err(e)?;
        let grant = (|| {
            if m.value() != previous || scope::binding(&tx, task)?.unwrap_or_default() != project {
                return Err("Task mode or folder access changed".into());
            }
            p.validate(m)?;
            if p.online() {
                if root != "Online research" || identity != "online" {
                    return Err("Research scope changed".into());
                }
                return Ok(None);
            }
            let g = if let Proposal::InspectPath {
                path, operation, ..
            } = &p
            {
                inspect_path::grant(path, operation)?
            } else if matches!(p, Proposal::ReadPlan { .. } | Proposal::WritePlan { .. }) {
                plans::for_run(&tx, task, &issuing_run)?
            } else {
                scope::grant(&tx, &project, p.root())?
            };
            if matches!(p, Proposal::SaveSkill { .. })
                && scope::primary(&tx, &project)?.as_ref() != Some(&g.path)
            {
                return Err("Choose the project primary folder to save a skill".into());
            }
            if g.path.to_str() != Some(&root) || g.identity != identity {
                return Err("The folder grant changed".into());
            }
            Ok(Some(g))
        })();
        let g = match grant {
            Ok(g) => g,
            Err(error) => {
                tx.execute(
                    "UPDATE tool_review SET state='expired',updated=unixepoch() WHERE id=?1",
                    [id],
                )
                .map_err(e)?;
                tx.commit().map_err(e)?;
                return Err(error);
            }
        };
        tx.execute(
            "UPDATE tool_review SET state='executing',updated=unixepoch() WHERE id=?1",
            [id],
        )
        .map_err(e)?;
        tx.commit().map_err(e)?;
        Ok(Some(Execution {
            id: id.to_owned(),
            proposal: p,
            grant: g,
            mode: m,
        }))
    }
}
pub fn finish(db: &Connection, result: &Completed) -> Result<()> {
    let n=db.execute("UPDATE tool_review SET state=?2,output=?3,updated=unixepoch() WHERE id=?1 AND state='executing'",params![result.id,if result.ok{"succeeded"}else{"failed"},result.output.to_string()]).map_err(e)?;
    if n == 1 {
        Ok(())
    } else {
        Err("This review is no longer executing".into())
    }
}
/// Ordered, redacted audit records for the host's activity log export. Full file contents,
/// command output and arguments remain out of the log.
pub fn events(db: &Connection, task: &str, after: i64) -> Result<Vec<Value>> {
    let mut q=db.prepare("SELECT e.sequence,e.at,e.state,r.id,r.run,r.mode,r.root,json_extract(r.proposal,'$.tool'),json_extract(r.proposal,'$.path') FROM tool_event e JOIN tool_review r ON r.id=e.review WHERE r.task=?1 AND e.sequence>?2 ORDER BY e.sequence LIMIT 256").map_err(e)?;
    q.query_map(params![task,after],|r|Ok(json!({"sequence":r.get::<_,i64>(0)?,"at":r.get::<_,i64>(1)?,"state":r.get::<_,String>(2)?,"review":r.get::<_,String>(3)?,"run":r.get::<_,String>(4)?,"mode":r.get::<_,String>(5)?,"root":r.get::<_,String>(6)?,"tool":r.get::<_,String>(7)?,"path":r.get::<_,Option<String>>(8)?}))).map_err(e)?.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
}

/// Call in the cancellation transaction to expire a pending approval and prevent a late model
/// response from creating one. An already executing action retains its recorded outcome.
pub fn cancel_run(db: &Connection, run: &str) -> Result<()> {
    db.execute("UPDATE tool_run_policy SET valid=0 WHERE run=?1", [run])
        .map_err(e)?;
    db.execute("UPDATE tool_review SET state='expired',updated=unixepoch() WHERE run=?1 AND state='pending'",[run]).map_err(e)?;
    Ok(())
}

pub(crate) fn mention_workspace(
    path: String,
    identity: String,
) -> Result<(std::path::PathBuf, crate::workspace::Workspace)> {
    let path = crate::projects::verified(path, identity.clone())?;
    let grant = policy::open_verified(path, identity)?;
    Ok((grant.path, grant.workspace))
}
