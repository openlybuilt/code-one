use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs::File,
    io::{self, Read},
    os::windows::io::OwnedHandle,
    path::Path,
    sync::mpsc::{self, RecvTimeoutError, Sender},
    time::{Duration, Instant},
};
use win_custody::{Job, JobLimits, Launch, anonymous_pipe};

const OUTPUT_LIMIT: usize = 32 * 1024;
const TIMEOUT: Duration = Duration::from_secs(300);

fn capture(handle: OwnedHandle) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::from(handle)
        .take(OUTPUT_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > OUTPUT_LIMIT {
        return Err(io::Error::other("Command exceeded the output limit"));
    }
    Ok(bytes)
}

type StreamResult = (usize, io::Result<Vec<u8>>);
fn reader(index: usize, pipe: OwnedHandle, sender: Sender<StreamResult>) -> io::Result<()> {
    std::thread::Builder::new().spawn(move || {
        let _ = sender.send((index, capture(pipe)));
    })?;
    Ok(())
}

pub(in crate::tools) fn run(cwd: &Path, args: &[String]) -> super::Result<Value> {
    execute(cwd, args, TIMEOUT).map_err(super::super::e)
}

fn execute(cwd: &Path, args: &[String], limit: Duration) -> io::Result<Value> {
    capture_command(cwd, args, &[], limit)
}

pub(in crate::tools) fn configured(
    cwd: &Path,
    args: &[String],
    env: &[(OsString, OsString)],
    limit: Duration,
) -> super::Result<Value> {
    capture_command(cwd, args, env, limit).map_err(super::super::e)
}

fn capture_command(
    cwd: &Path,
    args: &[String],
    env: &[(OsString, OsString)],
    limit: Duration,
) -> io::Result<Value> {
    let start = Instant::now();
    let job = Job::create(&JobLimits::new().kill_on_close(true))?;
    let (out, out_child) = anonymous_pipe()?;
    let (err, err_child) = anonymous_pipe()?;
    // CRT-style consumers accept forward slashes in an executable path,
    // but cmd.exe can interpret a slash in its own argv[0] as an option.
    let mut executable = args[0].clone();
    if !executable.starts_with(r"\\?\") {
        executable = executable.replace('/', r"\");
    }
    let mut launch = Launch::new(executable);
    launch
        .args(&args[1..])
        .current_dir(cwd)
        .env_clear()
        .create_no_window(true)
        .stdout(&out_child)
        .stderr(&err_child);
    for key in [
        "SystemRoot",
        "WINDIR",
        "PATH",
        "PATHEXT",
        "USERPROFILE",
        "TEMP",
        "TMP",
    ] {
        if let Some(value) = std::env::var_os(key) {
            launch.env(key, value);
        }
    }
    for (key, value) in env {
        launch.env(key, value);
    }
    // Job membership and the explicit inherited handle list are applied by
    // CreateProcess. The child cannot run between creation and assignment.
    let child = launch.spawn_in_job(&job)?;
    drop(out_child);
    drop(err_child);
    let (send, recv) = mpsc::channel();
    reader(0, out, send.clone())?;
    reader(1, err, send)?;
    let mut streams: [Option<Vec<u8>>; 2] = [None, None];
    let mut job = Some(job);
    let mut exit = None;
    loop {
        if exit.is_none()
            && let Some(status) = child.exit_code()?
        {
            exit = Some(status);
            // A helper left running by a completed foreground program must
            // also release the inherited stdout/stderr handles.
            drop(job.take());
        }
        if let (Some(status), [Some(stdout), Some(stderr)]) = (exit, &streams) {
            let stderr = String::from_utf8_lossy(stderr);
            if status != 0 {
                return Err(io::Error::other(format!(
                    "Command exited with {status}. {stderr}"
                )));
            }
            return Ok(
                json!({"exit_code":status,"stdout":String::from_utf8_lossy(stdout),"stderr":stderr}),
            );
        }
        let remaining = limit.checked_sub(start.elapsed()).ok_or_else(|| {
            io::Error::new(io::ErrorKind::TimedOut, "Command exceeded its time limit")
        })?;
        let tick = remaining.min(Duration::from_millis(20));
        if streams.iter().all(Option::is_some) {
            child.wait(Some(tick))?;
        } else {
            match recv.recv_timeout(tick) {
                Ok((i, bytes)) => streams[i] = Some(bytes?),
                Err(RecvTimeoutError::Timeout) => (),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("Command output capture stopped"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
