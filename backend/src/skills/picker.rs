//! Host dialogs for the authenticated settings UI, never an agent tool.
use std::{io, path::PathBuf};

pub(crate) fn pick(folder: bool) -> io::Result<Option<PathBuf>> {
    if folder {
        return crate::editor_api::choose_folder();
    }
    file()
}

#[cfg(windows)]
fn file() -> io::Result<Option<PathBuf>> {
    Ok(rfd::FileDialog::new()
        .set_title("Choose a skill file (SKILL.md)")
        .add_filter("Skill file", &["md"])
        .pick_file())
}

#[cfg(unix)]
fn file() -> io::Result<Option<PathBuf>> {
    #[cfg(target_os = "macos")]
    let (program, args): (&str, &[&str]) = (
        "/usr/bin/osascript",
        &[
            "-e",
            "POSIX path of (choose file with prompt \"Choose a skill file (SKILL.md)\")",
        ],
    );
    #[cfg(target_os = "linux")]
    let (program, args): (&str, &[&str]) = (
        "/usr/bin/zenity",
        &["--file-selection", "--title=Choose a skill file (SKILL.md)"],
    );
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .map_err(|_| io::Error::other("The host file picker is unavailable."))?;
    if !out.status.success() {
        if String::from_utf8_lossy(&out.stderr).contains("(-128)")
            || (cfg!(target_os = "linux") && out.status.code() == Some(1))
        {
            return Ok(None);
        }
        return Err(io::Error::other("The host file picker could not open."));
    }
    let raw = String::from_utf8(out.stdout).map_err(io::Error::other)?;
    Ok(Some(PathBuf::from(raw.strip_suffix('\n').unwrap_or(&raw))))
}
