//! File operations relative to directory handles granted by the desktop picker.
//! Root 0 is the primary project directory. Other grants use their position in the list.
mod deleted;
#[cfg(unix)]
mod directory;
mod explorer;
pub(crate) use deleted::Deleted;
mod handoff;
mod image;
#[cfg(unix)]
mod save;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::Workspace;

#[cfg(unix)]
use directory::Root;
#[cfg(unix)]
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, RenameFlags};
use serde::Serialize;
use std::fs::File;
use std::io::{self, ErrorKind, Read};
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::Arc;
use std::sync::{Mutex, MutexGuard};

pub const MAX_TEXT_BYTES: u64 = 64 * 1024 * 1024;
static MUTATION: Mutex<()> = Mutex::new(());

#[cfg(unix)]
#[derive(Clone, Debug)]
pub struct Workspace {
    roots: Arc<[Root]>,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub kind: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Document {
    pub text: String,
    pub revision: String,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum SaveResult {
    Saved { revision: String },
    Conflict { current: Document },
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

fn writing() -> io::Result<MutexGuard<'static, ()>> {
    MUTATION
        .lock()
        .map_err(|_| io::Error::other("Workspace file operation interrupted"))
}

#[cfg(unix)]
impl Workspace {
    pub fn open(roots: &[PathBuf]) -> io::Result<Self> {
        if roots.is_empty() {
            return Err(invalid("Select a project folder"));
        }
        let roots: Vec<_> = roots
            .iter()
            .map(|p| Root::open(p))
            .collect::<io::Result<_>>()?;
        Ok(Self {
            roots: roots.into(),
        })
    }

    pub fn open_handles(handles: Vec<File>) -> io::Result<Self> {
        if handles.is_empty() {
            return Err(invalid("Select a project folder"));
        }
        let roots: Vec<_> = handles
            .into_iter()
            .map(Root::from_handle)
            .collect::<io::Result<_>>()?;
        Ok(Self {
            roots: roots.into(),
        })
    }

    fn root(&self, index: usize) -> io::Result<&Root> {
        self.roots.get(index).ok_or_else(|| {
            io::Error::new(ErrorKind::PermissionDenied, "Folder has no project grant")
        })
    }

    pub fn list(&self, root: usize, path: &str) -> io::Result<Vec<Entry>> {
        let mut unlimited = usize::MAX;
        self.list_limited(root, path, &mut unlimited)
    }
    fn list_limited(&self, root: usize, path: &str, budget: &mut usize) -> io::Result<Vec<Entry>> {
        self.root(root)?.list(path, budget)
    }

    pub fn shell_directory(&self, root: usize, directory: &str) -> io::Result<(File, PathBuf)> {
        let dir = self.root(root)?.dir(directory)?;
        let cwd = directory::pinned_cwd(&dir)?;
        Ok((dir, cwd))
    }

    /// Pins the selected parent while a local tool starts in that directory.
    pub fn tool_directory(&self, root: usize, file_path: &str) -> io::Result<(File, PathBuf)> {
        let (dir, name) = self.root(root)?.parent(file_path)?;
        regular(&dir, name, OFlags::RDONLY)?;
        let cwd = directory::pinned_cwd(&dir)?;
        Ok((dir, cwd))
    }

    pub fn read(&self, root: usize, path: &str) -> io::Result<Document> {
        self.read_bounded(root, path, MAX_TEXT_BYTES)
    }

    pub fn read_bounded(&self, root: usize, path: &str, max_bytes: u64) -> io::Result<Document> {
        let (dir, name) = self.root(root)?.parent(path)?;
        let file = regular(&dir, name, OFlags::RDONLY)?;
        read_text_bounded(&file, max_bytes.min(MAX_TEXT_BYTES))
    }

    /// Open one granted regular file without following links, for bounded binary inspectors.
    pub fn open_readonly(&self, root: usize, path: &str) -> io::Result<File> {
        let (dir, name) = self.root(root)?.parent(path)?;
        regular(&dir, name, OFlags::RDONLY)
    }

    pub fn save(
        &self,
        root: usize,
        path: &str,
        expected_revision: &str,
        text: &str,
    ) -> io::Result<SaveResult> {
        let _guard = writing()?;
        let (dir, name) = self.root(root)?.parent(path)?;
        save::update(&dir, name, expected_revision, text)
    }

    /// Creates a new file atomically without replacing an existing entry.
    pub fn create(&self, root: usize, path: &str, bytes: &[u8]) -> io::Result<()> {
        let _guard = writing()?;
        let (dir, name) = self.root(root)?.parent(path)?;
        save::create(&dir, name, bytes)
    }

    pub fn create_dir(&self, root: usize, path: &str) -> io::Result<()> {
        let _guard = writing()?;
        let (dir, name) = self.root(root)?.parent(path)?;
        fs::mkdirat(
            &dir,
            name,
            Mode::RWXU | Mode::RGRP | Mode::XGRP | Mode::ROTH | Mode::XOTH,
        )?;
        Ok(())
    }

    fn copy_source(&self, root: usize, path: &str) -> io::Result<File> {
        let (dir, name) = self.root(root)?.parent(path)?;
        regular(&dir, name, OFlags::RDONLY)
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
        let (src, old) = self.root(root)?.parent(from)?;
        let (dst, new) = self.root(target_root)?.parent(to)?;
        let ty = fs::statat(&src, old, AtFlags::SYMLINK_NOFOLLOW)?;
        match FileType::from_raw_mode(ty.st_mode) {
            FileType::RegularFile => (),
            FileType::Directory
                if root != target_root || !std::path::Path::new(to).starts_with(from) =>
            {
                ()
            }
            FileType::Directory => {
                return Err(invalid("Choose a location outside the source directory"));
            }
            _ => return Err(invalid("Choose a regular file or folder")),
        }
        fs::renameat_with(src, old, dst, new, RenameFlags::NOREPLACE)?;
        Ok(())
    }

    pub fn trash(&self, root: usize, path: &str) -> io::Result<()> {
        let _guard = writing()?;
        self.root(root)?.trash(path)
    }
}

#[cfg(unix)]
fn regular(dir: &File, name: &str, access: OFlags) -> io::Result<File> {
    let file = File::from(fs::openat(
        dir,
        name,
        access | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err(invalid("Choose a regular file"));
    }
    Ok(file)
}

fn revision(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(unix)]
fn read_text(file: &File) -> io::Result<Document> {
    read_text_bounded(file, MAX_TEXT_BYTES)
}

fn read_text_bounded(file: &File, limit: u64) -> io::Result<Document> {
    if file.metadata()?.len() > limit {
        return Err(invalid("File exceeds the requested text read limit"));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit || bytes.contains(&0) {
        return Err(invalid("Choose a UTF-8 text file up to 64 MiB"));
    }
    let revision = revision(&bytes);
    let text = String::from_utf8(bytes).map_err(|_| invalid("Choose a UTF-8 text file"))?;
    Ok(Document { text, revision })
}
