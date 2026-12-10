//! Regenerate invalid control messages without executing or weakening their policy.
use rusqlite::{Connection, params};

pub(super) fn prepare(
    db: &mut Connection,
    run: &str,
    prompt: &str,
    error: &str,
    receipt: Option<&str>,
) -> rusqlite::Result<String> {
    // The next delivery rechecks the frozen host policy and original account.
    let next = format!(
        "{prompt}\n\nHost protocol correction: Your previous tool request was rejected before execution: {error}. No action from that request executed. Regenerate exactly one valid JSON object with code_one_proposal. Put progress in code_one_update inside that object; do not write any prose or Markdown fences before or after it. For run_command use only tool, root and args, without timeout. Escape JSON strings correctly and close the object without extra brackets. Split long scripts into smaller successive actions. Do not claim success before receiving tool results."
    );
    let tx = db.transaction()?;
    let changed = tx.execute(
        "UPDATE agent_run SET body='',response_usage=COALESCE(?2,response_usage) WHERE id=?1 AND state='running'",
        params![run, receipt],
    )?;
    if changed != 1 {
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    crate::runs_usage::record(&tx, run, receipt)?;
    tx.execute(
        "UPDATE tool_prompt SET prompt=?2 WHERE run=?1",
        params![run, next],
    )?;
    tx.commit()?;
    Ok(next)
}
