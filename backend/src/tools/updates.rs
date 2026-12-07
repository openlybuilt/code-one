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
    let elapsed: Option<i64> = db
        .query_row(
            "SELECT max(0,unixepoch()-at) FROM tool_commentary WHERE run=?1",
            [run],
            |r| r.get(0),
        )
        .optional()
        .map_err(e)?;
    Ok(if elapsed.is_none() {
        " Progress update due: begin your next action with code_one_update explaining what you will do. Continue working after that action; a progress message is not your final answer."
    } else if elapsed.is_some_and(|seconds| seconds >= 45) {
        " Progress update due: about 45 seconds or more have passed since your last update. Include code_one_update before the next action, describing what you learned, what is working, and the next step. Continue working."
    } else {
        " Keep working. Include code_one_update at a meaningful milestone or changed approach; otherwise omit it to keep the conversation concise."
    }.into())
}

pub(super) fn record(db: &Connection, task: &str, run: &str, text: &str) -> Result<()> {
    db.execute(
        "INSERT INTO message(task_id,role,body) VALUES(?1,'assistant',?2)",
        params![task, text],
    )
    .map_err(e)?;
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
