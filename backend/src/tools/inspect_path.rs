//! Read-only computer-wide inspection. Manual reviews each exact canonical path;
//! Manual: No approval authorizes these reads without expanding any write capability.
use super::{
    Mode, Proposal, Result, e,
    policy::{Grant, MAX_CONTENT},
};
use serde_json::{Value, json};
use std::path::{Component, Path};

pub(super) const INSTRUCTIONS: &str = "In Manual and Manual: No approval, you may inspect files and folders anywhere this OS account can read, including outside the opened project. Use inspect_path with an absolute path and operation read (text file), list (directory), git_log, git_show, git_status, or git_diff (repository directory). Git operations accept optional reference and limit (1–100). Ordinary Manual requests human approval for every exact path; Manual: No approval runs these read-only actions automatically. Do not ask the user to reopen folders or switch to Build just to inspect another local repository. This permission does not authorize file edits, configuration changes, arbitrary shell commands, or code execution. ";

pub(super) fn validate(
    mode: Mode,
    path: &str,
    operation: &str,
    reference: Option<&str>,
    limit: u16,
) -> Result<()> {
    if !matches!(
        mode,
        Mode::Manual | Mode::ManualNoApproval | Mode::BuildUnrestricted
    ) {
        return Err(
            "Computer-wide reads require Manual, Manual: No approval, or Build: Unrestricted"
                .into(),
        );
    }
    if path.len() > 4096
        || !Path::new(path).is_absolute()
        || !super::policy::valid_display(path)
        || Path::new(path)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("Use an absolute local file or directory path without parent traversal".into());
    }
    #[cfg(windows)]
    if Path::new(path).components().any(|c| matches!(c, Component::Prefix(p) if !matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))) {
        return Err("Use a local drive path, not a network share or device namespace".into());
    }
    if let Some(op) = operation.strip_prefix("git_") {
        super::git_read::validate(op, reference, None, limit)
    } else if matches!(operation, "read" | "list")
        && reference.is_none()
        && (1..=100).contains(&limit)
    {
        Ok(())
    } else {
        Err("Use inspect_path read, list, git_log, git_show, git_status, or git_diff".into())
    }
}
pub(super) fn normalize(proposal: &mut Proposal) -> Result<()> {
    if let Proposal::InspectPath { path, .. } = proposal {
        *path = std::fs::canonicalize(&*path)
            .map_err(e)?
            .to_str()
            .ok_or("Invalid local path")?
            .into();
    }
    Ok(())
}
pub(super) fn grant(path: &str, operation: &str) -> Result<Grant> {
    let canonical = std::fs::canonicalize(path).map_err(e)?;
    if canonical != Path::new(path) {
        return Err("The requested path changed. Request a fresh inspection.".into());
    }
    let directory = if operation == "read" {
        if !canonical.metadata().map_err(e)?.is_file() {
            return Err("Choose a regular text file to read".into());
        }
        canonical.parent().ok_or("File has no parent directory")?
    } else {
        canonical.as_path()
    };
    let workspace = crate::workspace::Workspace::open(&[directory.to_owned()]).map_err(e)?;
    let (handle, _) = workspace.shell_directory(0, "").map_err(e)?;
    super::policy::from_handle(directory.to_owned(), handle)
}
pub(super) fn run(
    grant: &Grant,
    path: &str,
    operation: &str,
    reference: Option<&str>,
    limit: u16,
) -> Result<Value> {
    match operation {
        "read" => {
            let name = Path::new(path)
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or("Choose a file")?;
            Ok(
                json!({"path":path,"document":grant.workspace.read_bounded(0,name,MAX_CONTENT as u64).map_err(e)?}),
            )
        }
        "list" => {
            let entries = grant.workspace.list(0, "").map_err(e)?;
            let total = entries.len();
            Ok(
                json!({"path":path,"entries":entries.into_iter().take(128).collect::<Vec<_>>(),"total":total}),
            )
        }
        _ => super::git_read::run(
            grant,
            operation
                .strip_prefix("git_")
                .ok_or("Unsupported inspection")?,
            reference,
            None,
            limit,
        ),
    }
}
