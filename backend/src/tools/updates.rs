//! Real model-authored progress, streamed separately from the host control object.
use super::{Result, e};
use rusqlite::{Connection, OptionalExtension, params};

pub(super) fn validate(text: &str) -> Result<&str> {
    if text.len() > 4096 || text.contains('\0') {
        return Err(
            "Invalid tool request: keep code_one_update under 4 KiB without null characters".into(),
        );
    }
    Ok(text.trim())
}

pub(super) fn instructions(db: &Connection, run: &str) -> Result<String> {
    let previous: Option<(i64, String)> = db
        .query_row(
            "SELECT max(0,unixepoch()-at),body FROM tool_commentary WHERE run=?1",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(e)?;
    let Some((elapsed, previous)) = previous else {
        return Ok(" Progress update due: begin your next action with code_one_update explaining what you will do. Continue working after that action; a progress message is not your final answer.".into());
    };
    let previous = serde_json::to_string(&previous).map_err(e)?;
    let cadence = if elapsed >= 45 {
        "Give a brief progress update before the next action, with a new finding and the next step."
    } else if elapsed < 20 {
        "OMIT code_one_update on the next action unless a new failure or change of approach needs explaining. Continue through tools without repeating an update."
    } else {
        "Omit code_one_update unless you have completed a meaningful step with a new result to share. Reading another file or preparing another edit is not a new milestone."
    };
    Ok(format!(
        " Your last progress update was {elapsed} seconds ago, already shown to the user as this quoted JSON string: {previous}. Do not repeat or paraphrase it. {cadence}"
    ))
}

pub(super) fn record(db: &Connection, task: &str, run: &str, text: &str) -> Result<()> {
    db.execute(
        "INSERT INTO message(task_id,role,body) VALUES(?1,'progress',?2)",
        params![task, text],
    )
    .map_err(e)?;
    let quoted = serde_json::to_string(text).map_err(e)?;
    db.execute("UPDATE tool_prompt SET prompt=prompt||?2 WHERE run=?1",
        params![run,format!("\n\nAssistant progress update already shown to the user (quoted JSON data): {quoted}")]).map_err(e)?;
    db.execute("INSERT INTO tool_commentary(run,at,body) VALUES(?1,unixepoch(),?2) ON CONFLICT(run) DO UPDATE SET at=excluded.at,body=excluded.body",params![run,text]).map_err(e)?;
    Ok(())
}

/// Decode only the first reserved update string. An incomplete escape stays hidden
/// until it is complete, so quotes, Unicode and surrogate pairs cannot flash raw JSON.
/// This is presentation only: complete envelopes still go through strict host validation.
pub fn preview(response: &str) -> Option<String> {
    let value = response
        .trim_start()
        .strip_prefix('{')?
        .trim_start()
        .strip_prefix("\"code_one_update\"")?
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    if !value.starts_with('"') {
        return None;
    }
    let bytes = value.as_bytes();
    let mut end = 1;
    while end < bytes.len() && end < 32 * 1024 {
        match bytes[end] {
            b'"' => {
                return serde_json::from_str::<String>(&value[..=end])
                    .ok()
                    .filter(|text| validate(text).is_ok());
            }
            b'\\' => {
                let Some(&escape) = bytes.get(end + 1) else {
                    break;
                };
                let width = if escape == b'u' {
                    let Some(digits) = value.get(end + 2..end + 6) else {
                        break;
                    };
                    let code = u16::from_str_radix(digits, 16).ok()?;
                    if (0xd800..=0xdbff).contains(&code) {
                        12
                    } else {
                        6
                    }
                } else if matches!(
                    escape,
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't'
                ) {
                    2
                } else {
                    return None;
                };
                if bytes.len() < end + width {
                    break;
                }
                if !value.is_char_boundary(end + width) {
                    return None;
                }
                end += width;
            }
            _ => end += value[end..].chars().next()?.len_utf8(),
        }
    }
    serde_json::from_str::<String>(&format!("{}\"", &value[..end]))
        .ok()
        .filter(|text| validate(text).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn records_progress_as_a_separate_status_message() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE message(task_id TEXT, role TEXT, body TEXT);
             CREATE TABLE tool_prompt(run TEXT, prompt TEXT);
             CREATE TABLE tool_commentary(run TEXT PRIMARY KEY, at INTEGER, body TEXT);
             INSERT INTO tool_prompt(run,prompt) VALUES('run','prompt');",
        )
        .unwrap();

        record(&db, "task", "run", "I’m checking the current file.").unwrap();

        let (role, body): (String, String) = db
            .query_row("SELECT role,body FROM message", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(role, "progress");
        assert_eq!(body, "I’m checking the current file.");
    }
}
