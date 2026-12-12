//! Recognize misplaced control messages for display and repair, never for execution.

/// Only a standalone, unfenced object beginning with a reserved field qualifies.
/// Partial reserved keys are held back while streaming so JSON cannot flash onscreen.
pub(super) fn split(response: &str, partial: bool) -> Option<(&str, &str)> {
    let mut fence = None;
    let mut offset = 0;
    for line in response.split_inclusive('\n') {
        let trimmed = line.trim_start_matches(' ');
        let indent = line.len() - trimmed.len();
        let marker = trimmed.as_bytes().first().copied();
        let width = trimmed
            .bytes()
            .take_while(|byte| Some(*byte) == marker)
            .count();
        if indent < 4 && matches!(marker, Some(b'`' | b'~')) && width >= 3 {
            match fence {
                None => fence = Some((marker, width)),
                Some((opened, length))
                    if marker == opened
                        && width >= length
                        && trimmed[width..].trim().is_empty() =>
                {
                    fence = None;
                }
                _ => {}
            }
        } else if fence.is_none() && indent < 4 && trimmed.starts_with('{') {
            let start = offset + indent;
            let control = &response[start..];
            let key = control[1..].trim_start();
            if ["\"code_one_update\"", "\"code_one_proposal\""]
                .iter()
                .any(|reserved| key.starts_with(reserved) || (partial && reserved.starts_with(key)))
            {
                return Some((&response[..start], control));
            }
        }
        offset += line.len();
    }
    None
}

/// A display projection only. Stored provider text remains available in traces.
pub fn text(response: &str, streaming: bool) -> Option<String> {
    if let Some((prefix, control)) = split(response, streaming) {
        return Some(if prefix.trim().is_empty() {
            super::progress_update(control).unwrap_or_default()
        } else {
            prefix.trim_end().to_owned()
        });
    }
    // Preserve the existing handling of object-first streams and envelopes whose
    // reserved fields aren't first. No embedded example is executed by this path.
    let body = response.trim_start();
    (body.starts_with('{')
        && (streaming
            || serde_json::from_str::<serde_json::Value>(body)
                .is_ok_and(|value| value.get("code_one_proposal").is_some())))
    .then(|| super::progress_update(body).unwrap_or_default())
}

/// Text authored for the user in this provider response, excluding reserved tool controls.
/// Progress updates are stored separately as transcript messages.
pub fn assistant_text(response: &str, partial: bool) -> String {
    if let Some((prefix, _)) = split(response, partial) {
        return prefix.trim_end().to_owned();
    }
    let body = response.trim_start();
    if body.starts_with('{')
        && (partial
            || serde_json::from_str::<serde_json::Value>(body)
                .is_ok_and(|value| value.get("code_one_proposal").is_some()))
    {
        String::new()
    } else {
        response.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assistant_text_excludes_control_objects_but_keeps_their_text_prefix() {
        assert_eq!(
            assistant_text("I found the issue.\n{\"code_one_proposal\":", true),
            "I found the issue."
        );
        assert_eq!(assistant_text("{\"code_one_proposal\":{}}", false), "");
        assert_eq!(
            assistant_text(
                "{\"code_one_update\":\"Checking the file\",\"code_one_proposal\":{}}",
                false
            ),
            ""
        );
        assert_eq!(
            assistant_text("The answer is 42.", false),
            "The answer is 42."
        );
    }
}
