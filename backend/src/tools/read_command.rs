//! Resolve installed inspection tools without searching the selected project.
use super::Result;
use std::path::PathBuf;

pub(super) fn executable(name: &str) -> Result<String> {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.into()
    };
    let mut dirs = vec![
        PathBuf::from("/usr/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/bin"));
    }
    if let Some(programs) = std::env::var_os("ProgramFiles") {
        let programs = PathBuf::from(programs);
        dirs.extend([programs.join("Git/cmd"), programs.join("GitHub CLI")]);
    }
    dirs.extend(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|p| p.is_absolute()),
    );
    dirs.into_iter()
        .map(|p| p.join(&file))
        .find(|p| p.is_file())
        .and_then(|p| p.to_str().map(str::to_owned))
        .ok_or_else(|| format!("Install {name} to use this read-only inspection tool"))
}
