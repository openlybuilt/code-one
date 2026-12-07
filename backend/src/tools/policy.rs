use super::{Result, e};
use crate::{projects, workspace::Workspace};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

pub const MAX_CONTENT: usize = 64 * 1024;
#[cfg(windows)]
const MAX_COMMAND_BYTES: usize = 24 * 1024;
#[cfg(not(windows))]
const MAX_COMMAND_BYTES: usize = 128 * 1024;
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Manual,
    ManualNoApproval,
    Plan,
    #[default]
    Build,
    BuildUnrestricted,
}
impl Mode {
    pub(super) fn value(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::ManualNoApproval => "manual_no_approval",
            Self::Plan => "plan",
            Self::Build => "build",
            Self::BuildUnrestricted => "build_unrestricted",
        }
    }
    pub fn automatic(self) -> bool {
        matches!(self, Self::ManualNoApproval | Self::BuildUnrestricted)
    }
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "manual" => Ok(Self::Manual),
            "manual_no_approval" => Ok(Self::ManualNoApproval),
            "plan" => Ok(Self::Plan),
            "build" => Ok(Self::Build),
            "build_unrestricted" => Ok(Self::BuildUnrestricted),
            _ => Err("Unknown agent mode".into()),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum Proposal {
    ReadPlan {
        path: String,
    },
    WritePlan {
        path: String,
        content: String,
        #[serde(default)]
        expected_revision: Option<String>,
    },
    ReadFile {
        root: usize,
        path: String,
    },
    EditFile {
        root: usize,
        path: String,
        expected_revision: String,
        content: String,
    },
    SaveSkill {
        root: usize,
        name: String,
        content: String,
    },
    InspectPath {
        path: String,
        operation: String,
        #[serde(default)]
        reference: Option<String>,
        #[serde(default = "super::git_read::default_limit")]
        limit: u16,
    },
    WebSearch {
        query: String,
    },
    FetchUrl {
        url: String,
    },
    GithubRead {
        endpoint: String,
    },
    GitRead {
        root: usize,
        operation: String,
        #[serde(default)]
        reference: Option<String>,
        #[serde(default)]
        path: Option<String>,
        #[serde(default = "super::git_read::default_limit")]
        limit: u16,
    },
    RunCommand {
        root: usize,
        args: Vec<String>,
    },
}
impl Proposal {
    pub(super) fn root(&self) -> usize {
        match self {
            Self::InspectPath { .. }
            | Self::ReadPlan { .. }
            | Self::WritePlan { .. }
            | Self::WebSearch { .. }
            | Self::FetchUrl { .. }
            | Self::GithubRead { .. } => 0,
            Self::ReadFile { root, .. }
            | Self::EditFile { root, .. }
            | Self::SaveSkill { root, .. }
            | Self::RunCommand { root, .. }
            | Self::GitRead { root, .. } => *root,
        }
    }
    pub(super) fn online(&self) -> bool {
        matches!(
            self,
            Self::WebSearch { .. } | Self::FetchUrl { .. } | Self::GithubRead { .. }
        )
    }
    pub fn kind(&self) -> &'static str {
        match self {
            Self::InspectPath { .. } => "inspect_path",
            Self::ReadPlan { .. } => "read_plan",
            Self::WritePlan { .. } => "write_plan",
            Self::ReadFile { .. } => "read_file",
            Self::EditFile { .. } => "edit_file",
            Self::RunCommand { .. } => "run_command",
            Self::GitRead { .. } => "git_read",
            Self::WebSearch { .. } => "web_search",
            Self::FetchUrl { .. } => "fetch_url",
            Self::GithubRead { .. } => "github_read",
            Self::SaveSkill { .. } => "save_skill",
        }
    }
    pub(super) fn validate(&self, mode: Mode) -> Result<()> {
        match self {
            Self::InspectPath {
                path,
                operation,
                reference,
                limit,
            } => super::inspect_path::validate(mode, path, operation, reference.as_deref(), *limit),
            Self::WebSearch { query } => super::research::query(query),
            Self::FetchUrl { url } => super::web_read::validate(url).map(|_| ()),
            Self::GithubRead { endpoint } => super::research::endpoint(endpoint).map(|_| ()),
            Self::ReadPlan { path } | Self::WritePlan { path, .. } => {
                if mode != Mode::Plan {
                    return Err("Plan documents require Plan mode".into());
                }
                super::plans::filename(path)?;
                if let Self::WritePlan {
                    content,
                    expected_revision,
                    ..
                } = self
                {
                    if content.len() > MAX_CONTENT || content.contains('\0') {
                        return Err("Plan document exceeds the 64 KiB text limit".into());
                    }
                    if expected_revision
                        .as_ref()
                        .is_some_and(|r| r.len() != 64 || !r.bytes().all(|b| b.is_ascii_hexdigit()))
                    {
                        return Err("Read the current plan revision before replacing it".into());
                    }
                }
                Ok(())
            }
            Self::ReadFile { path, .. } => relative(path),
            Self::EditFile {
                path,
                expected_revision,
                content,
                ..
            } => {
                if matches!(mode, Mode::Manual | Mode::ManualNoApproval | Mode::Plan) {
                    return Err("Manual and Plan modes can only inspect".into());
                }
                relative(path)?;
                if expected_revision.len() != 64
                    || !expected_revision.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err("An exact read revision is required".into());
                }
                if content.len() > MAX_CONTENT || content.contains('\0') {
                    return Err("Edit exceeds the text limit".into());
                }
                Ok(())
            }
            Self::SaveSkill {
                root,
                name,
                content,
            } => {
                if matches!(mode, Mode::Manual | Mode::ManualNoApproval | Mode::Plan) || *root != 0
                {
                    return Err(
                        "Saving a skill requires Build mode and the approved primary folder".into(),
                    );
                }
                crate::skills::valid_name(name).map_err(e)?;
                if content.len() > MAX_CONTENT
                    || content.trim().is_empty()
                    || content.contains('\0')
                {
                    return Err("Supply valid skill instructions up to 64 KiB".into());
                }
                Ok(())
            }
            Self::GitRead {
                operation,
                reference,
                path,
                limit,
                ..
            } => {
                super::git_read::validate(operation, reference.as_deref(), path.as_deref(), *limit)
            }
            Self::RunCommand { args, .. } => {
                if args.is_empty()
                    || args.len() > 64
                    || args
                        .iter()
                        .any(|a| a.len() > 64 * 1024 || !a.split(['\n', '\t']).all(valid_display))
                    || args.iter().map(String::len).sum::<usize>() > MAX_COMMAND_BYTES
                {
                    return Err("Invalid command arguments".into());
                }
                if matches!(mode, Mode::Build | Mode::BuildUnrestricted) {
                    if mode == Mode::Build {
                        return Ok(());
                    }
                    if !Path::new(&args[0]).is_absolute() {
                        return Err("Use the absolute executable path in unrestricted mode".into());
                    }
                    #[cfg(windows)]
                    if !Path::new(&args[0])
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                    {
                        return Err("Select an absolute Windows .exe path for this command".into());
                    }
                    #[cfg(not(any(unix, windows)))]
                    return Err("Unrestricted execution is unavailable on this host".into());
                    #[cfg(any(unix, windows))]
                    return Ok(());
                }
                if args[0] == "git" {
                    return super::git_read::from_args(args).map(|_| ());
                }
                match args.as_slice(){
     [cmd] if cmd=="pwd"||cmd=="ls"=>Ok(()),
     [cmd,path] if cmd=="ls"=>relative(path),
     [cmd,flag,path] if cmd=="wc" && flag=="-l"=>relative(path),
     _=>Err("Scoped commands support pwd, ls [relative-directory], and wc -l relative-file".into())
    }
            }
        }
    }
}
pub(super) fn valid_display(s: &str) -> bool {
    !s.chars().any(|c|c.is_control()||matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}
pub(super) fn relative(s: &str) -> Result<()> {
    if s.is_empty()
        || s.len() > 4096
        || !valid_display(s)
        || s.contains('\\')
        || s.split('/').any(|n| n.is_empty() || n == "." || n == "..")
        || !Path::new(s)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err("Use a relative path within a granted folder".into());
    }
    Ok(())
}
pub(super) struct Grant {
    pub path: PathBuf,
    pub identity: String,
    pub workspace: Workspace,
    pub handle: std::fs::File,
}
pub(super) fn grant(db: &Connection, project: &str, index: usize) -> Result<Grant> {
    let paths = projects::scope(db, project)?;
    let path = paths
        .get(index)
        .ok_or("Folder has no active project grant")?
        .clone();
    let identity: String = db
        .query_row(
            "SELECT identity FROM project_folder WHERE project=?1 AND path=?2 AND enabled=1",
            rusqlite::params![project, path.to_str().ok_or("Invalid path")?],
            |r| r.get(0),
        )
        .map_err(e)?;
    open_verified(path, identity)
}
pub(super) fn open_verified(path: PathBuf, identity: String) -> Result<Grant> {
    #[cfg(unix)]
    let f = std::fs::File::open(&path).map_err(e)?;
    #[cfg(windows)]
    let f = cap_std::fs::Dir::open_ambient_dir(&path, cap_std::ambient_authority())
        .map_err(e)?
        .into_std_file();
    let grant = from_handle(path, f)?;
    if grant.identity != identity {
        return Err("Folder grant changed. Choose the folder again.".into());
    }
    Ok(grant)
}
pub(super) fn from_handle(path: PathBuf, f: std::fs::File) -> Result<Grant> {
    let meta = f.metadata().map_err(e)?;
    if !meta.is_dir() {
        return Err("The selected directory changed".into());
    }
    #[cfg(unix)]
    let actual = {
        use std::os::unix::fs::MetadataExt;
        format!("{}:{}", meta.dev(), meta.ino())
    };
    #[cfg(windows)]
    let actual = projects::windows_identity(&f)?;
    let workspace = Workspace::open_handles(vec![f.try_clone().map_err(e)?]).map_err(e)?;
    Ok(Grant {
        path,
        identity: actual,
        workspace,
        handle: f,
    })
}
