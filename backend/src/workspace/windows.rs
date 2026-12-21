//! Windows grants use cap-std directory handles. Its Windows directory opens deny
//! delete sharing so the parent used for a filesystem operation stays pinned.
mod save;
mod trash;

use super::{Document, Entry, MAX_TEXT_BYTES, SaveResult, invalid, read_text_bounded, writing};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsExt, OpenOptionsFollowExt, OsMetadataExt};
use cap_std::fs::{Dir, OpenOptions};
use std::{
    fs::File,
    io::{self, Write},
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

const REPARSE: u32 = 0x400;
const FILE_SHARE_READ: u32 = 1;

#[derive(Clone, Debug)]
pub struct Workspace {
    roots: Arc<[Dir]>,
}

fn component(name: &str) -> io::Result<()> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) || (stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT")))
    .is_some_and(|n| {
        matches!(
            n,
            "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        )
    });
    if device
        || name.is_empty()
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c))
        || !matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        )
    {
        return Err(invalid("Choose an ordinary workspace-relative file name"));
    }
    Ok(())
}
fn file(dir: &Dir, name: &str) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    let file = dir.open_with(name, &options)?.into_std();
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & REPARSE != 0 {
        return Err(invalid("Choose a regular file"));
    }
    Ok(file)
}
fn folder(dir: Dir) -> io::Result<Dir> {
    let meta = dir.dir_metadata()?;
    if !meta.is_dir() || meta.file_attributes() & REPARSE != 0 {
        return Err(invalid("Choose an ordinary folder"));
    }
    Ok(dir)
}
fn path(dir: &Dir) -> io::Result<PathBuf> {
    winx::file::get_file_path(&dir.try_clone()?.into_std_file())
}
impl Workspace {
    pub fn open(paths: &[PathBuf]) -> io::Result<Self> {
        let mut roots = Vec::new();
        for selected in paths {
            if !selected.is_absolute() {
                return Err(invalid("Select an absolute folder path"));
            }
            roots.push(folder(Dir::open_ambient_dir(
                selected.canonicalize()?,
                cap_std::ambient_authority(),
            )?)?);
        }
        Self::new(roots)
    }
    pub fn open_handles(handles: Vec<File>) -> io::Result<Self> {
        let mut roots = Vec::new();
        for handle in handles {
            let saved = winx::winapi_util::file::information(&handle)?;
            if saved.volume_serial_number() == 0 || saved.file_index() == 0 {
                return Err(invalid(
                    "This filesystem does not report a stable directory identity",
                ));
            }
            let stable = folder(Dir::open_ambient_dir(
                winx::file::get_file_path(&handle)?,
                cap_std::ambient_authority(),
            )?)?;
            let live = winx::winapi_util::file::information(&stable)?;
            if (live.volume_serial_number(), live.file_index())
                != (saved.volume_serial_number(), saved.file_index())
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "The selected directory changed",
                ));
            }
            roots.push(stable);
        }
        Self::new(roots)
    }
    fn new(roots: Vec<Dir>) -> io::Result<Self> {
        if roots.is_empty() {
            return Err(invalid("Select a project folder"));
        }
        Ok(Self {
            roots: roots.into(),
        })
    }
    fn dir(&self, root: usize, relative: &str) -> io::Result<Dir> {
        let mut dir = self
            .roots
            .get(root)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Folder has no project grant",
                )
            })?
            .try_clone()?;
        if !relative.is_empty() {
            for child in relative.split('/') {
                component(child)?;
                dir = folder(dir.open_dir_nofollow(child)?)?;
            }
        }
        Ok(dir)
    }
    fn parent<'a>(&self, root: usize, relative: &'a str) -> io::Result<(Dir, &'a str)> {
        if relative.starts_with('/') {
            return Err(invalid("Choose a workspace-relative path"));
        }
        let (parent, name) = relative.rsplit_once('/').unwrap_or(("", relative));
        component(name)?;
        Ok((self.dir(root, parent)?, name))
    }
    pub fn list(&self, root: usize, relative: &str) -> io::Result<Vec<Entry>> {
        let mut unlimited = usize::MAX;
        self.list_limited(root, relative, &mut unlimited)
    }
    pub(super) fn list_limited(
        &self,
        root: usize,
        relative: &str,
        budget: &mut usize,
    ) -> io::Result<Vec<Entry>> {
        let dir = self.dir(root, relative)?;
        let mut rows = Vec::new();
        for entry in dir.entries()?.take(*budget) {
            *budget -= 1;
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if component(&name).is_err() || name.starts_with(".code-one-deleted-") {
                continue;
            }
            let meta = dir.symlink_metadata(&name)?;
            let kind = if meta.file_attributes() & REPARSE != 0 {
                "link"
            } else if meta.is_dir() {
                "directory"
            } else if meta.is_file() {
                "file"
            } else {
                "special"
            };
            rows.push(Entry {
                path: if relative.is_empty() {
                    name.clone()
                } else {
                    format!("{relative}/{name}")
                },
                name,
                kind,
            });
        }
        rows.sort_by(|a, b| {
            (a.kind != "directory", &a.name).cmp(&(b.kind != "directory", &b.name))
        });
        Ok(rows)
    }
    pub fn read(&self, root: usize, relative: &str) -> io::Result<Document> {
        self.read_bounded(root, relative, MAX_TEXT_BYTES)
    }
    pub fn read_bounded(&self, root: usize, relative: &str, max: u64) -> io::Result<Document> {
        let (dir, name) = self.parent(root, relative)?;
        read_text_bounded(&file(&dir, name)?, max.min(MAX_TEXT_BYTES))
    }
    /// Open one granted regular file without following links, for bounded binary inspectors.
    pub fn open_readonly(&self, root: usize, relative: &str) -> io::Result<File> {
        let (dir, name) = self.parent(root, relative)?;
        file(&dir, name)
    }
    pub fn shell_directory(&self, root: usize, relative: &str) -> io::Result<(File, PathBuf)> {
        let dir = self.dir(root, relative)?;
        let current = path(&dir)?;
        Ok((dir.into_std_file(), current))
    }
    pub fn tool_directory(&self, root: usize, relative: &str) -> io::Result<(File, PathBuf)> {
        let (dir, name) = self.parent(root, relative)?;
        file(&dir, name)?;
        let current = path(&dir)?;
        Ok((dir.into_std_file(), current))
    }
    pub fn create(&self, root: usize, relative: &str, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() as u64 > MAX_TEXT_BYTES {
            return Err(invalid("File exceeds the maximum size"));
        }
        let _guard = writing()?;
        let (dir, name) = self.parent(root, relative)?;
        let staging = format!(".code-one-save-{}", uuid::Uuid::new_v4());
        let mut opts = OpenOptions::new();
        opts.write(true)
            .create_new(true)
            .share_mode(FILE_SHARE_READ)
            .follow(FollowSymlinks::No);
        let mut f = dir.open_with(&staging, &opts)?;
        let result = f
            .write_all(bytes)
            .and_then(|_| f.sync_all())
            .and_then(|_| dir.hard_link(&staging, &dir, name));
        drop(f);
        let _ = dir.remove_file(staging);
        result
    }
    pub fn save(
        &self,
        root: usize,
        relative: &str,
        expected: &str,
        text: &str,
    ) -> io::Result<SaveResult> {
        let _guard = writing()?;
        let (dir, name) = self.parent(root, relative)?;
        save::update(&dir, name, expected, text)
    }
    pub fn create_dir(&self, root: usize, relative: &str) -> io::Result<()> {
        let _guard = writing()?;
        let (dir, name) = self.parent(root, relative)?;
        dir.create_dir(name)
    }
    pub(super) fn copy_source(&self, root: usize, relative: &str) -> io::Result<File> {
        let (dir, name) = self.parent(root, relative)?;
        file(&dir, name)
    }

    pub fn move_entry(&self, root: usize, from: &str, to: &str) -> io::Result<()> {
        self.move_between(root, from, root, to)
    }
    pub(super) fn move_between(
        &self,
        root: usize,
        from: &str,
        target_root: usize,
        to: &str,
    ) -> io::Result<()> {
        let _guard = writing()?;
        let (src, old) = self.parent(root, from)?;
        let (dst, new) = self.parent(target_root, to)?;
        let meta = src.symlink_metadata(old)?;
        if meta.file_attributes() & REPARSE != 0 || !(meta.is_file() || meta.is_dir()) {
            return Err(invalid("Choose a regular file or directory"));
        }
        let from = path(&src)?.join(old);
        let to = path(&dst)?.join(new);
        winsafe::MoveFile(
            from.to_str()
                .ok_or_else(|| invalid("Invalid source file name"))?,
            to.to_str()
                .ok_or_else(|| invalid("Invalid target file name"))?,
        )
        .map_err(|e| io::Error::from_raw_os_error(e.raw() as i32))
    }
    pub fn trash(&self, root: usize, relative: &str) -> io::Result<()> {
        let _guard = writing()?;
        let (dir, name) = self.parent(root, relative)?;
        trash::recycle(&dir, name)
    }
}

#[cfg(test)]
mod tests;
