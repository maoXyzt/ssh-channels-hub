//! Process lifetime and the one-shot startup reply for detached services.
use super::{pid_file_path, port_file_path, run_dir, web_port_file_path};
use anyhow::{Context, Result, bail};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

const STARTUP_PIPE: &str = "SSH_CHANNELS_HUB_STARTUP_PIPE";
const READY: &str = "ssh-channels-hub ready";
const TIMEOUT: Duration = Duration::from_secs(15);

/// Held outside the Tokio runtime so even detached listener tasks are gone
/// before the next instance can take ownership of the runtime files.
pub struct Instance {
  config: PathBuf,
  _lock: File,
}

fn try_lock(config: &Path) -> Result<Option<File>> {
  // Keep the lock file in place. Unlinking it would allow a second inode
  // to be locked independently while the original lock is still held.
  let file = File::options()
    .create(true)
    .truncate(false)
    .read(true)
    .write(true)
    .open(run_dir(config).join("ssh-channels-hub.lock"))
    .context("Open service lock")?;
  match file.try_lock() {
    Ok(()) => Ok(Some(file)),
    Err(std::fs::TryLockError::WouldBlock) => Ok(None),
    Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
  }
}

impl Instance {
  pub fn acquire(config: &Path) -> Result<Self> {
    let lock = try_lock(config)?.context("Service already running in this directory")?;
    // Older releases do not participate in locking.
    if let Ok(text) = std::fs::read_to_string(port_file_path(config))
      && let Ok(port) = text.trim().parse::<u16>()
    {
      let addr = ([127, 0, 0, 1], port).into();
      match std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
        Ok(_) => bail!("Service port in use. Stop the existing instance first"),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {}
        Err(e) => return Err(e).context("Check existing service port"),
      }
    }
    Ok(Self {
      config: config.to_owned(),
      _lock: lock,
    })
  }
}

impl Drop for Instance {
  fn drop(&mut self) {
    for path in [
      web_port_file_path(&self.config),
      pid_file_path(&self.config),
      port_file_path(&self.config),
    ] {
      if let Err(e) = std::fs::remove_file(&path)
        && e.kind() != std::io::ErrorKind::NotFound
      {
        tracing::warn!(?path, error=%e, "Failed to remove runtime file");
      }
    }
  }
}

pub fn ready() -> Result<()> {
  if std::env::var_os(STARTUP_PIPE).is_some() {
    use std::io::Write;
    writeln!(std::io::stderr(), "{READY}").context("Notify daemon parent")?;
  }
  Ok(())
}

pub async fn spawn(config: &Path, debug: bool) -> Result<()> {
  let mut cmd = Command::new(std::env::current_exe()?);
  cmd
    .arg("start")
    .arg("--config")
    .arg(config)
    .env(STARTUP_PIPE, "1")
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
  if debug {
    cmd.arg("--debug");
  }
  #[cfg(windows)]
  cmd.creation_flags(0x00000008); // DETACHED_PROCESS
  let mut child = cmd.spawn().context("Spawn daemon process")?;
  // stdout is reserved for UI and tracing. stderr carries the ready line
  // or the error returned by main before the child exits.
  let mut lines = BufReader::new(child.stderr.take().context("Missing daemon pipe")?).lines();
  let reply = tokio::time::timeout(TIMEOUT, async {
    let mut errors = String::new();
    while let Some(line) = lines.next_line().await? {
      if line == READY {
        return Ok(());
      }
      errors.push_str(&line);
      errors.push('\n');
    }
    bail!("Daemon exited before startup completed: {}", errors.trim());
  })
  .await
  .context("Timed out waiting for daemon startup")
  .and_then(|r| r);
  if reply.is_err() {
    let _ = child.kill().await;
  }
  reply
}

pub async fn stop(config: &Path) -> Result<()> {
  tokio::time::timeout(TIMEOUT, async {
    let port = port_file_path(config);
    if port.try_exists()? {
      let original = std::fs::read(&port)?;
      if let Err(error) = super::send_stop_via_ipc(config).await {
        // Recover stale metadata only after a refused connection. Never
        // erase a live instance's files on an IPC error or timeout.
        if error
          .downcast_ref::<std::io::Error>()
          .is_some_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused)
          && let Some(lock) = try_lock(config)?
          && std::fs::read(&port)? == original
        {
          drop(Instance {
            config: config.to_owned(),
            _lock: lock,
          });
          return Ok(());
        }
        return Err(error);
      }
    }
    loop {
      if let Some(_lock) = try_lock(config)?
        && !port_file_path(config).try_exists()?
      {
        return Ok(());
      }
      tokio::time::sleep(Duration::from_millis(50)).await;
    }
  })
  .await
  .context("Timed out waiting for service shutdown")?
}
