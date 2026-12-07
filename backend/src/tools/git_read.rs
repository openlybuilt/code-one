//! Fixed read-only Git operations; model arguments are never forwarded as commands.
use super::{Result, policy::Grant};
use serde_json::Value;
use std::{ffi::OsString, time::Duration};

pub(super) fn default_limit() -> u16 {
    20
}
pub(super) fn validate(
    op: &str,
    reference: Option<&str>,
    path: Option<&str>,
    limit: u16,
) -> Result<()> {
    if !matches!(op, "log" | "show" | "status" | "diff") || !(1..=100).contains(&limit) {
        return Err("Use git_read log, show, status, or diff with a limit from 1 to 100".into());
    }
    if reference.is_some_and(|s| {
        s.is_empty()
            || s.len() > 128
            || s.starts_with('-')
            || s.contains("@{")
            || !s
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._/~^-".contains(&c))
    }) {
        return Err("Use an ordinary Git revision such as HEAD, main, or a commit SHA".into());
    }
    if let Some(path) = path {
        super::policy::relative(path)?;
    }
    Ok(())
}

pub(super) fn from_args(args: &[String]) -> Result<(&str, Option<&str>, u16)> {
    let op = args.get(1).map(String::as_str).unwrap_or("");
    let mut reference = None;
    let mut limit = default_limit();
    let mut i = 2;
    while i < args.len() {
        let arg = args[i].as_str();
        if op == "log" && arg == "--oneline" || op == "status" && arg == "--short" {
            i += 1;
            continue;
        }
        if op == "log" && arg == "-n" {
            i += 1;
            limit = args
                .get(i)
                .and_then(|v| v.parse().ok())
                .ok_or("Invalid Git log limit")?;
        } else if op == "log"
            && arg.starts_with('-')
            && arg[1..].bytes().all(|c| c.is_ascii_digit())
        {
            limit = arg[1..].parse().map_err(|_| "Invalid Git log limit")?;
        } else if matches!(op, "show" | "diff" | "log")
            && reference.is_none()
            && !arg.starts_with('-')
        {
            reference = Some(arg);
        } else {
            return Err("Manual supports read-only Git inspection only. Use git_read for log, show, status, or diff; mutating Git commands remain disabled.".into());
        }
        i += 1;
    }
    validate(op, reference, None, limit)?;
    Ok((op, reference, limit))
}

pub(super) fn run(
    grant: &Grant,
    op: &str,
    reference: Option<&str>,
    path: Option<&str>,
    limit: u16,
) -> Result<Value> {
    validate(op, reference, path, limit)?;
    // Do not let Git discover a parent repository outside the selected folder.
    if !grant
        .workspace
        .list(0, "")
        .map_err(super::e)?
        .iter()
        .any(|e| e.name == ".git" && e.kind == "directory")
    {
        return Err("This selected folder has no local Git repository directory. Inspect the original repository through inspect_path in Manual, or open/add its folder. Linked worktrees can inspect the original repository directory.".into());
    }
    let (_pin, cwd) = grant.workspace.shell_directory(0, "").map_err(super::e)?;
    let mut args = vec![
        super::read_command::executable("git")?,
        "--no-pager".into(),
        "--literal-pathspecs".into(),
        "--no-optional-locks".into(),
        "--no-replace-objects".into(),
        "-c".into(),
        "core.fsmonitor=false".into(),
        "-c".into(),
        "core.hooksPath=".into(),
        "-c".into(),
        "color.ui=false".into(),
        op.into(),
    ];
    match op {
        "log" => args.extend([
            format!("-{limit}"),
            "--format=%H %aI %s".into(),
            "--no-show-signature".into(),
            "--no-ext-diff".into(),
            "--no-textconv".into(),
            reference.unwrap_or("HEAD").into(),
        ]),
        "show" => args.extend([
            "--no-show-signature".into(),
            "--no-ext-diff".into(),
            "--no-textconv".into(),
            "--submodule=short".into(),
            "--format=fuller".into(),
            reference.unwrap_or("HEAD").into(),
        ]),
        "diff" => {
            args.extend([
                "--no-ext-diff".into(),
                "--no-textconv".into(),
                "--ignore-submodules=all".into(),
            ]);
            if let Some(r) = reference {
                args.push(r.into());
            }
        }
        "status" => args.extend([
            "--short".into(),
            "--untracked-files=no".into(),
            "--ignore-submodules=all".into(),
        ]),
        _ => unreachable!(),
    }
    args.extend(["--".into(), path.unwrap_or(".").into()]);
    let env: Vec<(OsString, OsString)> = [
        ("GIT_DIR", ".git"),
        ("GIT_WORK_TREE", "."),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        (
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        ),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_OPTIONAL_LOCKS", "0"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect();
    super::command::configured(&cwd, &args, &env, Duration::from_secs(15))
}
