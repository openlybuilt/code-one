//! Human editor requests only. Native grant paths originate in Rune's picker;
//! browser clients use the host picker. The service rejects browser-originated "grant".
pub(crate) mod agent_scope;
mod folders;
mod recovery;
mod tree;
mod view;
use crate::{
    notebook::{Kernel, Notebook},
    workspace::Workspace,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

type KernelSlot = Arc<Mutex<Option<Kernel>>>;
#[derive(Default)]
pub struct EditorApi {
    terminals: crate::terminal::TerminalApi,
    projects: Mutex<HashMap<String, Arc<Project>>>,
}
struct Project {
    owner: Option<(String, Uuid)>,
    view: Option<PathBuf>,
    drafts: Option<PathBuf>,
    life: Arc<()>,
    workspace: Workspace,
    kernels: Mutex<HashMap<(usize, String), KernelSlot>>,
    deleted: Mutex<Vec<crate::workspace::Deleted>>,
}

impl EditorApi {
    pub(crate) fn mention_workspace(&self, id: &str) -> io::Result<Workspace> {
        lock(&self.projects)?
            .get(id)
            .map(|p| p.workspace.clone())
            .ok_or_else(|| bad("The editor folder is no longer open"))
    }
    pub fn terminal_root(
        &self,
        id: &str,
        root: usize,
        directory: &str,
    ) -> io::Result<(std::fs::File, PathBuf, std::sync::Weak<()>)> {
        let projects = lock(&self.projects)?;
        let project = projects
            .get(id)
            .ok_or_else(|| bad("Open a workspace before starting a terminal"))?;
        let (dir, cwd) = project.workspace.shell_directory(root, directory)?;
        Ok((dir, cwd, Arc::downgrade(&project.life)))
    }
    pub fn dispatch(&self, request: Value) -> Result<Value, String> {
        // This route is reachable only through the authenticated human editor API.
        // Agent tools never accept terminal or editor protocol requests.
        if request["op"] == "terminal" {
            let mut result = self.terminals.dispatch(self, request["action"].clone())?;
            result["domain"] = json!("terminal");
            return Ok(result);
        }
        let op = field(&request, "op").map_err(|e| e.to_string())?;
        let mut reply = json!({"op":op,"workspace":request["workspace"],"root":request["root"],
            "path":request["path"],"ticket":request["ticket"]});
        match self.perform(op, &request) {
            Ok(value) => reply["value"] = value,
            Err(e) => reply["error"] = json!(e.to_string()),
        }
        Ok(reply)
    }

    fn perform(&self, op: &str, r: &Value) -> io::Result<Value> {
        if matches!(op, "grant" | "pick" | "restoreFolder") {
            let session = r["session"].as_str().map(folders::key).transpose()?;
            let owner = session
                .as_ref()
                .and_then(|key| Some((key.clone(), Uuid::parse_str(r["window"].as_str()?).ok()?)));
            let mut expected = None;
            let paths = if op == "restoreFolder" {
                let Some(saved) = folders::load(
                    session
                        .as_deref()
                        .ok_or_else(|| bad("Missing editor session"))?,
                )?
                else {
                    return Ok(Value::Null);
                };
                expected = Some(saved.identity);
                saved.roots
            } else if op == "pick" {
                let Some(folder) = choose_folder()? else {
                    return Ok(Value::Null);
                };
                vec![folder]
            } else {
                let paths: Vec<PathBuf> = serde_json::from_value(r["roots"].clone())?;
                if paths.is_empty() || paths.len() > 16 {
                    return Err(bad("Choose between one and sixteen folders"));
                }
                paths
            };
            let workspace = Workspace::open(&paths).map_err(|e| {
                if expected.is_some() {
                    io::Error::new(
                        e.kind(),
                        format!(
                            "Could not reopen the saved folder. Choose a folder to continue. {e}"
                        ),
                    )
                } else {
                    e
                }
            })?;
            let (location, drafts) = view::locations(&paths, &workspace).ok().unzip();
            if let Some(expected) = &expected
                && folders::identity(drafts.as_deref())? != expected
            {
                return Err(bad(
                    "The saved folder was replaced. Choose the folder again.",
                ));
            }
            let session_view = session.as_ref().and_then(|key| {
                let file = location.as_ref()?;
                Some(file.parent()?.join(key).join(file.file_name()?))
            });
            let previous_view = session_view
                .as_deref()
                .and_then(view::load)
                .or_else(|| location.as_deref().and_then(view::load));
            let location = session_view.or(location);
            let recovered = recovery::files(drafts.as_deref(), 0)?;
            let label = paths[0]
                .file_name()
                .unwrap_or(paths[0].as_os_str())
                .to_string_lossy();
            let entries = workspace.list(0, "")?;
            let id = Uuid::new_v4().to_string();
            let mut projects = lock(&self.projects)?;
            let replaced = owner.as_ref().and_then(|slot| {
                projects
                    .iter()
                    .find(|(_, p)| p.owner.as_ref() == Some(slot))
                    .map(|(id, _)| id.clone())
            });
            if projects.len() >= 64
                && replaced.is_none()
                && !r["workspace"]
                    .as_str()
                    .is_some_and(|id| projects.contains_key(id))
            {
                return Err(bad("Close an existing workspace before opening another"));
            }
            if let Some(session) = session.as_deref()
                && op != "restoreFolder"
            {
                folders::save(session, &paths, folders::identity(drafts.as_deref())?)?;
            }
            if let Some(old) = replaced {
                projects.remove(&old);
            }
            // A successful re-pick replaces the grant held by this editor window.
            let previous = r["workspace"].as_str().and_then(|old| projects.remove(old));
            let agent_scope = session.as_ref().and_then(|key| {
                folders::identity(drafts.as_deref())
                    .ok()
                    .map(|identity| format!("editor:{key}:{identity}"))
            });
            projects.insert(
                id.clone(),
                Arc::new(Project {
                    owner,
                    life: Arc::new(()),
                    view: location,
                    drafts,
                    workspace,
                    kernels: Default::default(),
                    deleted: Default::default(),
                }),
            );
            drop(projects);
            drop(previous);
            return Ok(
                json!({"id":id,"name":label,"primaryPath":paths[0].to_string_lossy(),"agentScope":agent_scope,"entries":entries,"view":previous_view,"drafts":recovered,"roots":paths.iter().map(|p| p.file_name().unwrap_or(p.as_os_str()).to_string_lossy()).collect::<Vec<_>>()}),
            );
        }
        let id = field(r, "workspace")?;
        let project = lock(&self.projects)?
            .get(id)
            .cloned()
            .ok_or_else(|| bad("Open a folder to grant access"))?;
        if op == "release" {
            lock(&self.projects)?.remove(id);
            return Ok(Value::Null);
        }
        if op == "viewSet" {
            let path = project
                .view
                .as_deref()
                .ok_or_else(|| bad("Editor preferences unavailable"))?;
            view::store(path, &r["layout"])?;
            return Ok(Value::Null);
        }
        let workspace = &project.workspace;
        let root = r["root"]
            .as_u64()
            .unwrap_or_default()
            .try_into()
            .map_err(io::Error::other)?;
        if op == "refreshTree" {
            return tree::refresh(workspace, root, r);
        }
        if op == "filterFiles" {
            let (paths, limited) = workspace.filter_files(root, field(r, "query")?)?;
            return Ok(json!({"paths":paths,"limited":limited}));
        }
        let path = field(r, "path")?;
        match op {
            "list" => Ok(json!(workspace.list(root, path)?)),
            "reveal" | "openExternal" => {
                if op == "reveal" {
                    workspace.reveal(root, path)?;
                } else {
                    workspace.open_external(root, path)?;
                }
                Ok(Value::Null)
            }
            "newFolder" | "newFile" | "copyEntry" => {
                let target = field(r, "target")?;
                match op {
                    "newFolder" => workspace.create_dir(root, target)?,
                    "newFile" => workspace.create(root, target, b"")?,
                    _ => workspace.copy_entry(root, path, target)?,
                }
                let parent = target.rsplit_once('/').map_or("", |(p, _)| p);
                Ok(
                    json!({"target":target,"parent":parent,"entries":workspace.list(root,parent).ok()}),
                )
            }
            "read" => {
                if path.to_ascii_lowercase().ends_with(".gguf") {
                    let mut file = workspace.open_readonly(root, path)?;
                    return Ok(json!({"gguf":crate::gguf::inspect(&mut file)?}));
                }
                if let Some(image) = workspace.image_preview(root, path)? {
                    Ok(image)
                } else {
                    recovery::read(project.drafts.as_deref(), workspace, root, path)
                }
            }
            "compareFiles" => {
                let mut pair = json!({});
                for version in ["left", "right"] {
                    if let Some(name) = r[version].as_str() {
                        pair[version] =
                            json!(workspace.read_bounded(root, name, 8 * 1024 * 1024)?.text);
                    }
                }
                Ok(pair)
            }
            "timeline" => Ok(json!(workspace.timeline(root, path)?)),
            "fileContext" => Ok(json!(workspace.read_bounded(
                root,
                path,
                code_one_protocol::pastes::MAX_ATTACHMENT_BYTES as u64
            )?)),
            "readDisk" => Ok(json!(workspace.read(root, path)?)),
            "draftPart" | "draftPut" => recovery::put(
                project
                    .drafts
                    .as_deref()
                    .ok_or_else(|| bad("Recovery profile unavailable"))?,
                workspace,
                root,
                path,
                r,
            ),
            "draftDrop" => {
                recovery::remove(
                    project.drafts.as_deref(),
                    root,
                    path,
                    field(r, "id")?,
                    field(r, "stamp")?,
                )?;
                Ok(Value::Null)
            }
            "save" => {
                let text = field(r, "text")?;
                let result = if r["createRecovered"] == true {
                    workspace.create(root, path, text.as_bytes())?;
                    json!({"status":"saved","revision":format!("{:x}",<sha2::Sha256 as sha2::Digest>::digest(text.as_bytes()))})
                } else {
                    json!(workspace.save(root, path, field(r, "revision")?, text)?)
                };
                if result["status"] == "saved"
                    && let (Some(id), Some(stamp)) =
                        (r["draftId"].as_str(), r["draftStamp"].as_str())
                {
                    // A successful file write remains authoritative if profile cleanup fails.
                    // An identical recovery copy is pruned next time the file is opened.
                    let _ = recovery::remove(project.drafts.as_deref(), root, path, id, stamp);
                }
                Ok(result)
            }
            "undoDelete" => {
                let mut history = lock(&project.deleted)?;
                let last = history
                    .last()
                    .ok_or_else(|| bad("No file deletions to undo"))?;
                if last.root != root {
                    return Err(bad("Undo the deletion in its original folder"));
                }
                let restored = last.path.clone();
                last.restore(workspace)?;
                history.pop();
                let parent = restored.rsplit_once('/').map_or("", |(p, _)| p);
                Ok(
                    json!({"target":restored,"directories":{parent:workspace.list(root,parent).ok()},"undoAvailable":!history.is_empty()}),
                )
            }
            "move" | "trash" | "delete" => {
                let kernels = lock(&project.kernels)?;
                if kernels
                    .keys()
                    .any(|(n, p)| *n == root && (p == path || p.starts_with(&format!("{path}/"))))
                {
                    return Err(bad(
                        "Shut down the notebook kernel before moving or deleting this item",
                    ));
                }
                let mut parents = vec![path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")];
                let mut result = json!({});
                if op == "move" {
                    let target = field(r, "target")?;
                    workspace.move_entry(root, path, target)?;
                    if let Err(e) = recovery::moved(project.drafts.as_deref(), root, path, target) {
                        result["recoveryWarning"] = json!(e.to_string());
                    }
                    result["target"] = json!(target);
                    parents.push(target.rsplit_once('/').map(|(d, _)| d).unwrap_or(""));
                } else if op == "delete" {
                    let mut history = lock(&project.deleted)?;
                    history.push(workspace.delete(root, path)?);
                    result["undoAvailable"] = json!(true);
                } else {
                    workspace.trash(root, path)?;
                }
                for parent in parents {
                    if let Ok(entries) = workspace.list(root, parent) {
                        result["directories"][parent] = json!(entries);
                    }
                }
                Ok(result)
            }
            "export" => {
                let book = Notebook::parse(field(r, "text")?, String::new())?;
                let target = book.export(workspace, root, path, field(r, "format")?)?;
                let parent = target.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                Ok(
                    json!({"path":target,"parent":parent,"entries":workspace.list(root,parent).ok()}),
                )
            }
            "kernelStatus" => {
                let slot = lock(&project.kernels)?
                    .get(&(root, path.to_string()))
                    .cloned();
                let state = if let Some(slot) = slot {
                    match slot.try_lock() {
                        Ok(guard) => match guard.as_ref() {
                            Some(k) if k.busy() => "busy",
                            Some(_) => "idle",
                            None => "stopped",
                        },
                        Err(_) => "starting",
                    }
                } else if Kernel::available() {
                    "stopped"
                } else {
                    "unavailable"
                };
                Ok(json!({"state":state}))
            }
            "kernels" => {
                let slot = lock(&project.kernels)?
                    .get(&(root, path.to_owned()))
                    .cloned();
                let current = match slot {
                    Some(slot) => lock(&slot)?.clone(),
                    None => None,
                };
                Ok(json!(Kernel::installed(
                    workspace,
                    root,
                    path,
                    current.as_ref()
                )?))
            }
            "notebook" => Ok(json!(Notebook::open(workspace, root, path)?)),
            "run" | "complete" | "interrupt" | "restart" | "lab" => {
                let name = r["kernel"].as_str().unwrap_or("python3");
                let key = (root, path.to_string());
                let slot = {
                    let mut slots = lock(&project.kernels)?;
                    if !slots.contains_key(&key)
                        && matches!(op, "interrupt" | "complete" | "restart")
                    {
                        return Err(bad("Run a notebook cell to start the kernel"));
                    }
                    if !slots.contains_key(&key) && slots.len() >= 8 {
                        return Err(bad("Close an existing notebook kernel first"));
                    }
                    slots.entry(key).or_default().clone()
                };
                let kernel = {
                    let mut guard = lock(&slot)?;
                    if guard.is_none() {
                        if matches!(op, "interrupt" | "restart" | "complete") {
                            return Err(bad("Run a notebook cell to start the kernel"));
                        }
                        *guard = Some(Kernel::launch(workspace, root, path, name)?);
                    }
                    guard.as_ref().unwrap().clone()
                };
                if matches!(op, "run" | "lab" | "complete") && kernel.name != name {
                    return Err(bad(
                        "The running kernel differs from the notebook. Shut it down before switching kernels.",
                    ));
                }
                match op {
                    "interrupt" => {
                        kernel.interrupt()?;
                        Ok(Value::Null)
                    }
                    "restart" => {
                        kernel.restart()?;
                        Ok(Value::Null)
                    }
                    "complete" => Ok(json!(
                        kernel.complete(
                            field(r, "source")?,
                            r["position"]
                                .as_u64()
                                .ok_or_else(|| bad("Missing cursor position"))?
                                as usize
                        )?
                    )),
                    "lab" => Ok(json!(kernel.lab_url())),
                    _ => {
                        let book = Notebook::parse(field(r, "text")?, String::new())?;
                        let cell = &r["cell"];
                        let index = |v: &Value| {
                            v.as_u64()
                                .and_then(|n| usize::try_from(n).ok())
                                .ok_or_else(|| bad("Unknown notebook cell"))
                        };
                        let results = match cell {
                            Value::Null => book.run(&kernel, None)?,
                            Value::Object(_) => {
                                let above = match cell["range"].as_str() {
                                    Some("above") => true,
                                    Some("below") => false,
                                    _ => return Err(bad("Unknown cell range")),
                                };
                                book.run_relative(&kernel, index(&cell["index"])?, above)?
                            }
                            _ => book.run(&kernel, Some(index(cell)?))?,
                        };
                        Ok(json!(results))
                    }
                }
            }
            "shutdown" => {
                let key = (root, path.to_string());
                let removed = lock(&project.kernels)?.remove(&key);
                drop(removed);
                Ok(Value::Null)
            }
            _ => Err(bad("Unknown editor operation")),
        }
    }
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}
fn field<'a>(v: &'a Value, name: &str) -> io::Result<&'a str> {
    v[name]
        .as_str()
        .ok_or_else(|| bad(&format!("Missing {name}")))
}
fn lock<T>(m: &Mutex<T>) -> io::Result<std::sync::MutexGuard<'_, T>> {
    m.lock()
        .map_err(|_| io::Error::other("Interrupted editor operation"))
}

#[cfg(windows)]
pub fn choose_folder() -> io::Result<Option<PathBuf>> {
    Ok(rfd::FileDialog::new()
        .set_title("Open a folder in Code: One")
        .pick_folder())
}
#[cfg(unix)]
pub fn choose_folder() -> io::Result<Option<PathBuf>> {
    #[cfg(target_os = "macos")]
    let (program, args): (&str, &[&str]) = (
        "/usr/bin/osascript",
        &[
            "-e",
            "POSIX path of (choose folder with prompt \"Open a folder in Code: One\")",
        ],
    );
    #[cfg(target_os = "linux")]
    let (program, args): (&str, &[&str]) = (
        "/usr/bin/zenity",
        &[
            "--file-selection",
            "--directory",
            "--title=Open a folder in Code: One",
        ],
    );
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .map_err(|e| {
            io::Error::new(
                e.kind(),
                "The host folder picker is unavailable. Use the native desktop app.",
            )
        })?;
    if !out.status.success() {
        if String::from_utf8_lossy(&out.stderr).contains("(-128)")
            || (cfg!(target_os = "linux") && out.status.code() == Some(1))
        {
            return Ok(None);
        }
        return Err(io::Error::other("The host folder picker could not open"));
    }
    let raw = String::from_utf8(out.stdout).map_err(io::Error::other)?;
    Ok(Some(PathBuf::from(raw.strip_suffix('\n').unwrap_or(&raw))))
}
