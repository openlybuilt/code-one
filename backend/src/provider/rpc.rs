//! Private stdio connection. A provider operation owns its child and never shares
//! another application's live daemon or asks the local client to export credentials.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, sync_channel},
    },
    time::{Duration, Instant},
};

pub(super) enum Error {
    Cancelled,
    Failed(String),
}

impl From<&str> for Error {
    fn from(message: &str) -> Self {
        Self::Failed(message.into())
    }
}

const FRAME_LIMIT: u64 = 8 * 1024 * 1024;
const RPC_TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) fn executable() -> PathBuf {
    if let Some(path) = std::env::var_os("CODE_ONE_CODEX_BIN") {
        return path.into();
    }
    #[cfg(target_os = "macos")]
    for path in [
        "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex",
        "/Applications/Codex.app/Contents/Resources/codex",
    ] {
        if std::path::Path::new(path).is_file() {
            return path.into();
        }
    }
    "codex".into()
}

pub(super) struct Rpc {
    child: Child,
    input: ChildStdin,
    messages: Receiver<Value>,
    last_id: u64,
    pub context_window: Option<(String, u64)>,
}

impl Drop for Rpc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Rpc {
    pub fn connect(cancel: &AtomicBool) -> Result<Self, Error> {
        if cancel.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        let mut command = Command::new(executable());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // The stdio provider does not need a console window.
        }
        let mut child = command
            .args(["app-server", "--listen", "stdio://"])
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(
                |_| "Local Codex client unavailable. Install Codex or set CODE_ONE_CODEX_BIN.",
            )?;
        let input = child.stdin.take().expect("piped stdin");
        let output = child.stdout.take().expect("piped stdout");
        let (sender, messages) = sync_channel(32);
        let mut rpc = Self {
            child,
            input,
            messages,
            last_id: 0,
            context_window: None,
        };
        std::thread::Builder::new()
            .name("codex-provider-output".into())
            .spawn(move || {
                let mut reader = BufReader::new(output);
                let mut bytes = Vec::new();
                loop {
                    bytes.clear();
                    match (&mut reader)
                        .take(FRAME_LIMIT)
                        .read_until(b'\n', &mut bytes)
                    {
                        Ok(0) | Err(_) => break,
                        Ok(_) if bytes.last() != Some(&b'\n') => break,
                        Ok(_) => {}
                    }
                    let Ok(message) = serde_json::from_slice(&bytes) else {
                        break;
                    };
                    if sender.send(message).is_err() {
                        break;
                    }
                }
            })
            .map_err(|_| "Could not start the local Codex reader.")?;
        rpc.call("initialize",json!({
            "clientInfo":{"name":"code_one","title":"Code: One","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true}
        }),cancel)?;
        rpc.write(json!({"method":"initialized"}))?;
        Ok(rpc)
    }

    pub fn write(&mut self, message: Value) -> Result<(), Error> {
        serde_json::to_writer(&mut self.input, &message)
            .map_err(|_| "Local Codex disconnected.")?;
        self.input
            .write_all(b"\n")
            .and_then(|_| self.input.flush())
            .map_err(|_| "Local Codex disconnected.".into())
    }

    pub fn start(&mut self, method: &str, params: Value) -> Result<u64, Error> {
        self.last_id += 1;
        let id = self.last_id;
        self.write(json!({"method":method,"id":id,"params":params}))?;
        Ok(id)
    }

    pub fn next(&mut self, deadline: Instant, cancel: &AtomicBool) -> Result<Value, Error> {
        self.next_until(deadline, cancel)?
            .ok_or_else(|| "Local Codex did not respond in time.".into())
    }

    /// A short read deadline lets callers flush text even when the provider pauses.
    pub fn next_until(
        &mut self,
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> Result<Option<Value>, Error> {
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(Error::Cancelled);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            let value = match self
                .messages
                .recv_timeout(remaining.min(Duration::from_millis(75)))
            {
                Ok(v) => v,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("Local Codex closed the connection.".into());
                }
            };
            if value.get("method").is_some()
                && let Some(id) = value.get("id")
            {
                self.write(json!({"id":id,"error":{"code":-32601,"message":"Interactive requests are unavailable."}}))?;
            } else {
                if value["method"] == "thread/tokenUsage/updated"
                    && let Some(thread) = value["params"]["threadId"].as_str()
                    && let Some(n) = value["params"]["tokenUsage"]["modelContextWindow"]
                        .as_u64()
                        .filter(|n| *n > 0)
                {
                    self.context_window = Some((thread.to_owned(), n));
                }
                return Ok(Some(value));
            }
        }
    }

    pub fn call(
        &mut self,
        method: &str,
        params: Value,
        cancel: &AtomicBool,
    ) -> Result<Value, Error> {
        let id = self.start(method, params)?;
        let deadline = Instant::now() + RPC_TIMEOUT;
        loop {
            let message = self.next(deadline, cancel)?;
            if message["id"].as_u64() == Some(id) {
                return message.get("result").cloned().ok_or_else(|| {
                    // RPC error strings can include account data or provider request bodies.
                    let code = message["error"]["code"].as_i64().unwrap_or_default();
                    Error::Failed(format!("Local Codex rejected {method} (RPC {code})."))
                });
            }
        }
    }
}
