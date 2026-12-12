//! Execute already authorized read-only or unrestricted proposals through the same audited host path.
use super::*;

impl Jobs {
    pub fn enqueue_automatic(
        &self,
        store: Db,
        logs: Arc<std::path::PathBuf>,
        tools: Arc<tools::Host>,
        task: String,
        run: String,
        review: String,
    ) {
        let jobs = self.clone();
        std::thread::spawn(move || jobs.automatic(&store, &logs, &tools, &task, &run, &review));
    }

    pub(super) fn automatic(
        &self,
        store: &Db,
        logs: &Arc<std::path::PathBuf>,
        tools: &Arc<tools::Host>,
        task: &str,
        run: &str,
        review: &str,
    ) {
        let result = (|| -> Result<(), String> {
            let execution = {
                let mut db = store.lock().map_err(|_| "Storage unavailable")?;
                let execution = tools.begin_automatic(&mut db, task, review)?;
                let _ = crate::activity::sync(&db, logs, task);
                execution
            };
            self.1.notify_waiters();
            if let Some(execution) = execution {
                let result = execution.execute_with_db(store);
                let db = store.lock().map_err(|_| "Storage unavailable")?;
                tools::finish(&db, &result)?;
                let _ = crate::activity::sync(&db, logs, task);
            }
            self.after_tool(store, logs, tools, task, review)
        })();
        if let Err(error) = result
            && let Ok(db) = store.lock()
        {
            // Revocation/cancellation cannot leave the run stuck waiting for a hidden card.
            let _ = db.execute("UPDATE agent_run SET state='interrupted',error=?2 WHERE id=?1 AND state='awaiting_approval'", params![run,error]);
            let _ = crate::activity::sync(&db, logs, task);
        }
        self.1.notify_waiters();
    }
}
