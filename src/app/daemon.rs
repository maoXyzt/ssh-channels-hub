//! Process lifetime and the one-shot startup reply for detached services.
use super::{pid_file_path, port_file_path, runtime_file, web_port_file_path};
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
  lock: File,
}

fn try_lock(config: &Path) -> Result<Option<File>> {
  // Keep the lock file in place. Unlinking it would allow a second inode
  // to be locked independently while the original lock is still held.
  let file = File::options()
    .create(true)
    .truncate(false)
    .read(true)
    .write(true)
    .open(runtime_file(config, "lock"))
    .context("Open service lock")?;
  match file.try_lock() {
    Ok(()) => Ok(Some(file)),
    Err(std::fs::TryLockError::WouldBlock) => Ok(None),
    Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
  }
}

impl Instance {
  pub fn acquire(config: &Path) -> Result<Self> {
    let lock = try_lock(config)?.context("Service already running for this configuration")?;
    // Older releases do not participate in locking.
    if let Some(port) = read_port(config)? {
      let addr = ([127, 0, 0, 1], port).into();
      match std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
        Ok(_) => bail!("Service port in use. Stop the existing instance first"),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {}
        Err(e) => return Err(e).context("Check existing service port"),
      }
    }
    Ok(Self {
      config: config.to_owned(),
      lock,
    })
  }
}

fn remove_files(config: &Path, _lock: &File) -> Result<()> {
  let mut result = Ok(());
  for path in [
    web_port_file_path(config),
    pid_file_path(config),
    port_file_path(config),
  ] {
    if let Err(e) = std::fs::remove_file(&path)
      && e.kind() != std::io::ErrorKind::NotFound
    {
      result = Err(e).with_context(|| format!("Remove runtime file {}", path.display()));
    }
  }
  result
}

impl Drop for Instance {
  fn drop(&mut self) {
    if let Err(error) = remove_files(&self.config, &self.lock) {
      tracing::warn!(?error, "Failed to remove runtime files");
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

pub(super) fn read_port(config: &Path) -> Result<Option<u16>> {
  let path = port_file_path(config);
  let meta = match std::fs::symlink_metadata(&path) {
    Ok(m) => m,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
    Err(e) => return Err(e.into()),
  };
  anyhow::ensure!(
    meta.is_file() && meta.len() <= 16,
    "Invalid service port file"
  );
  let text = match std::fs::read_to_string(path) {
    Ok(text) => text,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
    Err(e) => return Err(e.into()),
  };
  if text.is_empty() {
    return Ok(None);
  }
  Ok(Some(text.trim().parse().context("Parse service port")?))
}

pub async fn stop(config: &Path) -> Result<()> {
  tokio::time::timeout(TIMEOUT, stop_and_wait(config))
    .await
    .context("Timed out waiting for service shutdown")?
}

async fn stop_and_wait(config: &Path) -> Result<()> {
  let mut acknowledged = false;
  loop {
    let lock = try_lock(config)?;
    match (lock, read_port(config)?) {
      (Some(lock), None) => return remove_files(config, &lock),
      (Some(_), Some(_)) if acknowledged => bail!("Service exited without removing the IPC port"),
      (lock, Some(port)) if !acknowledged => {
        match tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
          Ok(stream) => {
            super::send_stop_via_ipc(stream, config).await?;
            // Legacy daemons acknowledge cancellation before releasing
            // listeners. Do not automatically start a replacement.
            anyhow::ensure!(
              lock.is_none(),
              "Stop acknowledged by an unlocked service. Verify the old process has exited before starting again"
            );
            acknowledged = true;
          }
          Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            // During shutdown the listener may close before file cleanup.
            if let Some(lock) = lock {
              if read_port(config)? == Some(port) {
                return remove_files(config, &lock);
              }
              bail!("Service port changed during shutdown");
            }
          }
          Err(e) => return Err(e.into()),
        }
      }
      _ => {}
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use tokio::io::{AsyncReadExt, AsyncWriteExt};

  fn fixture(name: &str) -> (PathBuf, Instance) {
    let dir = std::env::temp_dir().join(format!("sch-{name}-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let config = dir.join("config.toml");
    let instance = Instance::acquire(&config).unwrap();
    (config, instance)
  }

  #[tokio::test(start_paused = true)]
  async fn shutdown_timeout_preserves_owner() {
    let (config, instance) = fixture("timeout");
    assert!(
      stop(&config)
        .await
        .unwrap_err()
        .to_string()
        .contains("Timed out")
    );
    assert!(try_lock(&config).unwrap().is_none());
    drop(instance);
    std::fs::remove_dir_all(super::super::run_dir(&config)).unwrap();
  }

  #[tokio::test]
  async fn stop_waits_for_late_port_and_release() {
    let (config, instance) = fixture("early-stop");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut stop = Box::pin(stop(&config));
    tokio::select! {
      biased;
      result=&mut stop => panic!("early return: {result:?}"),
      _=tokio::task::yield_now()=>{}
    }
    super::super::write_port_file(&port_file_path(&config), port).unwrap();
    let server = async {
      let (mut stream, _) = listener.accept().await.unwrap();
      let mut buf = [0; 5];
      stream.read_exact(&mut buf).await.unwrap();
      assert_eq!(&buf, b"stop\n");
      stream.write_all(b"ok\n").await.unwrap();
      drop(instance);
    };
    tokio::time::timeout(Duration::from_secs(5), async {
      tokio::join!(stop, server).0.unwrap()
    })
    .await
    .unwrap();
    std::fs::remove_dir_all(super::super::run_dir(&config)).unwrap();
  }
}
