use super::*;
use code_one_backend::tools::{self, Mode};
use serde_json::Value;

impl Store {
    pub(super) fn review(&self, r: Value, native: bool) -> Result<Reply, Failure> {
        let task = r["task"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| invalid("Select a task"))?;
        let action = r["action"].as_str().unwrap_or_default();
        let snapshot = || {
            let db = self.0.lock().map_err(|_| invalid("Storage unavailable"))?;
            let mut state = self.5.snapshot(&db, task).map_err(|e| invalid(&e))?;
            if let Some(reviews) = state["reviews"].as_array_mut() {
                for row in reviews.iter_mut().filter(|r| r["state"] == "pending") {
                    let connection: Option<(String,Option<String>,Option<String>)> = db.query_row(
                        "SELECT c.provider,a.model,c.host FROM tool_review r JOIN agent_run a ON a.id=r.run JOIN run_connection c ON c.id=r.run
                         WHERE r.id=?1 AND r.task=?2 AND a.task_id=r.task",params![row["id"].as_str(),task],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(db_error)?;
                    if let Some((provider, model, host)) = connection {
                        let provider = match provider.as_str() {
                            "codex" => "Codex",
                            "ollama" => "Ollama",
                            "anthropic" => "Anthropic",
                            "google" => "Google",
                            "xai" => "xAI",
                            "openai-api" => "OpenAI API",
                            other => other,
                        };
                        let mut label = format!(
                            "{provider} · {}",
                            model.as_deref().unwrap_or("default model")
                        );
                        if provider == "Ollama"
                            && let Some(host) = host
                        {
                            label.push_str(" · ");
                            label.push_str(&host);
                        }
                        row["destination"] = Value::String(label);
                    }
                }
            }
            Ok(Reply::Permissions(state))
        };
        match action {
            "tools.list" => return snapshot(),
            "tools.plan_read" => {
                let db = self.0.lock().map_err(|_| invalid("Storage unavailable"))?;
                if !db
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM task WHERE id=?)",
                        [task],
                        |r| r.get::<_, bool>(0),
                    )
                    .map_err(db_error)?
                {
                    return Err(invalid("Session does not exist"));
                }
                return tools::read_plan(
                    task,
                    r["provider"].as_str().unwrap_or_default(),
                    r["path"].as_str().unwrap_or_default(),
                )
                .map(Reply::Permissions)
                .map_err(|e| invalid(&e));
            }
            "tools.preview" => {
                let id = r["id"]
                    .as_str()
                    .ok_or_else(|| invalid("Choose a pending edit"))?;
                let db = self.0.lock().map_err(|_| invalid("Storage unavailable"))?;
                return self
                    .5
                    .preview_edit(&db, task, id, native)
                    .map(Reply::Permissions)
                    .map_err(|e| invalid(&e));
            }
            "tools.set_mode" | "tools.arm" => {
                if action == "tools.arm" && !native {
                    return Err(invalid("Use the native app to enable unrestricted mode"));
                }
                // A confirmed native-app modal is the consent UI in current clients.
                // Older native clients retain the OS-dialog fallback.
                if action == "tools.arm"
                    && r["confirmed"] != true
                    && !confirm(
                        "Enable Build: Unrestricted for this session? Actions will run automatically without further approval and can access this computer with your OS account. Switching modes or restarting Code: One revokes this permission.",
                    )?
                {
                    return snapshot();
                }
                let mut db = self.0.lock().map_err(|_| invalid("Storage unavailable"))?;
                let automatic_review = if action == "tools.arm" {
                    self.5.enable_after_native_confirmation(&mut db, task)
                } else {
                    self.5.set_mode(
                        &mut db,
                        task,
                        Mode::parse(r["mode"].as_str().unwrap_or("")).map_err(|e| invalid(&e))?,
                    )
                }
                .map_err(|e| invalid(&e))?;
                if let Some((run, review)) = automatic_review {
                    self.2.enqueue_automatic(
                        self.0.clone(),
                        self.4.clone(),
                        self.5.clone(),
                        task.to_owned(),
                        run,
                        review,
                    );
                }
                resolve_expired(&db, task).map_err(|e| invalid(&e))?;
                crate::activity::sync(&db, &self.4, task).map_err(|e| invalid(&e))?;
            }
            "tools.approve" | "tools.refuse" => {
                let id = r["id"]
                    .as_str()
                    .ok_or_else(|| invalid("Missing proposal ID"))?;
                let approve = action == "tools.approve";
                {
                    let db = self.0.lock().map_err(|_| invalid("Storage unavailable"))?;
                    if approve
                        && db
                            .query_row("SELECT archived FROM task WHERE id=?1", [task], |r| {
                                r.get::<_, bool>(0)
                            })
                            .map_err(db_error)?
                    {
                        return Err(invalid("Restore this task before approving an action"));
                    }

                    db.query_row(
                        "SELECT 1 FROM tool_review WHERE id=?1 AND task=?2 AND state='pending'",
                        params![id, task],
                        |r| r.get::<_, i64>(0),
                    )
                    .optional()
                    .map_err(db_error)?
                    .ok_or_else(|| invalid("No pending review"))?
                };
                let execution = {
                    let mut db = self.0.lock().map_err(|_| invalid("Storage unavailable"))?;
                    let exec = self
                        .5
                        .begin(&mut db, task, id, approve, native)
                        .map_err(|e| invalid(&e))?;
                    let _ = crate::activity::sync(&db, &self.4, task);
                    exec
                };
                if let Some(exec) = execution {
                    let result = exec.execute_with_db(&self.0);
                    let db = self.0.lock().map_err(|_| invalid("Storage unavailable"))?;
                    tools::finish(&db, &result).map_err(|e| invalid(&e))?;
                    let _ = crate::activity::sync(&db, &self.4, task);
                }
                self.2
                    .after_tool(&self.0, &self.4, &self.5, task, id)
                    .map_err(|e| invalid(&e))?;
            }
            _ => return Err(invalid("Unknown permission action")),
        }
        snapshot()
    }
}
pub(super) fn resolve_expired(db: &Connection, task: &str) -> Result<(), String> {
    db.execute("UPDATE tool_review SET state='expired',updated=unixepoch() WHERE task=?1 AND state='pending' AND created<=unixepoch()-900",[task]).map_err(|e|e.to_string())?;
    db.execute("UPDATE agent_run SET state='interrupted',error='The tool approval expired' WHERE task_id=?1 AND state='awaiting_approval' AND EXISTS(SELECT 1 FROM tool_review WHERE run=agent_run.id AND state IN ('expired','interrupted') AND rowid=(SELECT max(rowid) FROM tool_review WHERE run=agent_run.id))",[task]).map_err(|e|e.to_string())?;
    Ok(())
}
fn confirm(detail: &str) -> Result<bool, Failure> {
    #[cfg(target_os = "macos")]
    {
        let script = "on run argv\ntry\nset a to display dialog (item 1 of argv) with title \"Code: One permissions\" buttons {\"Cancel\", \"Allow\"} default button \"Cancel\" cancel button \"Cancel\" giving up after 60\nreturn (button returned of a is \"Allow\" and not gave up of a)\non error number -128\nreturn false\nend try\nend run";
        let r = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", script, "--", detail])
            .output()
            .map_err(|e| invalid(&e.to_string()))?;
        Ok(r.status.success() && r.stdout.strip_suffix(b"\n") == Some(b"true"))
    }
    #[cfg(target_os = "linux")]
    {
        let r = std::process::Command::new("/usr/bin/zenity")
            .args([
                "--question",
                "--default-cancel",
                "--timeout=60",
                "--title=Code: One permissions",
                "--no-markup",
                "--text",
                detail,
            ])
            .status()
            .map_err(|e| invalid(&e.to_string()))?;
        Ok(r.success())
    }
    #[cfg(windows)]
    {
        use winsafe::{
            HWND,
            co::{DLGID, MB},
        };
        let answer = HWND::DESKTOP
            .MessageBox(
                detail,
                "Code: One permissions",
                MB::YESNOCANCEL | MB::DEFBUTTON2 | MB::ICONWARNING | MB::SETFOREGROUND,
            )
            .map_err(|e| invalid(&format!("Windows permission dialog failed ({e})")))?;
        Ok(answer == DLGID::YES)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = detail;
        Err(invalid(
            "Native unrestricted approval is unavailable on this host",
        ))
    }
}

#[cfg(all(test, windows))]
mod windows_tests;
