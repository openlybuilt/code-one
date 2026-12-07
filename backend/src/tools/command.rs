//! Individually approved commands. Build uses an OS sandbox; unrestricted commands
//! require local native confirmation. Neither path interpolates a shell.
use super::Result;
use serde_json::Value;
use std::{ffi::OsString, path::Path, time::Duration};
mod sandbox;
pub(super) use sandbox::scoped;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(super) use windows::{configured, run};

#[cfg(not(any(unix, windows)))]
pub(super) fn run(_: &Path, _: &[String]) -> Result<Value> {
    Err("Unrestricted execution is unavailable on this host".into())
}
#[cfg(not(any(unix, windows)))]
pub(super) fn configured(
    _: &Path,
    _: &[String],
    _: &[(OsString, OsString)],
    _: Duration,
) -> Result<Value> {
    Err("Sandboxed execution is unavailable on this host".into())
}

#[cfg(unix)]
pub(super) fn run(cwd: &Path, args: &[String]) -> Result<Value> {
    configured(cwd, args, &[], Duration::from_secs(300))
}

#[cfg(unix)]
pub(super) fn configured(
    cwd: &Path,
    args: &[String],
    env: &[(OsString, OsString)],
    limit: Duration,
) -> Result<Value> {
    use rustix::{
        fs::{OFlags, fcntl_getfl, fcntl_setfl},
        process::{Pid, Signal, kill_process_group},
    };
    use std::{
        io::{self, Read},
        os::unix::process::CommandExt,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    fn drain(reader: &mut impl Read, bytes: &mut Vec<u8>) -> io::Result<()> {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => return Ok(()),
                Ok(n) if bytes.len() + n <= 32 * 1024 => bytes.extend_from_slice(&buf[..n]),
                Ok(_) => return Err(io::Error::other("Command exceeded the output limit")),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(e),
            }
        }
    }
    let mut cmd = Command::new(&args[0]);
    cmd.args(&args[1..])
        .current_dir(cwd)
        .env_clear()
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for key in ["PATH", "HOME", "TMPDIR", "LANG", "LC_ALL"] {
        if let Some(v) = std::env::var_os(key) {
            cmd.env(key, v);
        }
    }
    cmd.envs(env.iter().cloned());
    let mut child = cmd.spawn().map_err(super::e)?;
    let pid = Pid::from_child(&child);
    let mut stdout = child.stdout.take().expect("pipe");
    let mut stderr = child.stderr.take().expect("pipe");
    let result = (|| -> io::Result<Value> {
        fcntl_setfl(&stdout, fcntl_getfl(&stdout)? | OFlags::NONBLOCK)?;
        fcntl_setfl(&stderr, fcntl_getfl(&stderr)? | OFlags::NONBLOCK)?;
        let mut out = vec![];
        let mut err = vec![];
        let start = Instant::now();
        loop {
            drain(&mut stdout, &mut out)?;
            drain(&mut stderr, &mut err)?;
            // Observe exit without reaping first, so the PID cannot be reused
            // before we terminate helpers left in this command's process group.
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let status = {
                use rustix::process::{WaitId, WaitIdOptions, waitid};
                if waitid(
                    WaitId::Pid(pid),
                    WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
                )?
                .is_some()
                {
                    let _ = kill_process_group(pid, Signal::KILL);
                    Some(child.wait()?)
                } else {
                    None
                }
            };
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let status = child.try_wait()?;
            if let Some(status) = status {
                drain(&mut stdout, &mut out)?;
                drain(&mut stderr, &mut err)?;
                let stderr = String::from_utf8_lossy(&err);
                if !status.success() {
                    return Err(io::Error::other(format!(
                        "Command exited with {status}. {stderr}"
                    )));
                }
                return Ok(
                    serde_json::json!({"exit_code":status.code(),"stdout":String::from_utf8_lossy(&out),"stderr":stderr}),
                );
            }
            if start.elapsed() > limit {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Command exceeded its time limit",
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    })();
    if result.is_err() && child.try_wait().ok().flatten().is_none() {
        let _ = kill_process_group(pid, Signal::KILL);
        let _ = child.kill();
        let _ = child.wait();
    }
    result.map_err(super::e)
}
