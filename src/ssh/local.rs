use crate::config::Endpoint;
use std::io;
use tokio::{
  io::{AsyncRead, AsyncWrite},
  net::{TcpListener, TcpStream},
};

pub(super) trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}
pub(super) type LocalStream = Box<dyn Stream>;

pub(super) async fn connect(endpoint: &Endpoint) -> io::Result<LocalStream> {
  if let Some(path) = endpoint.unix_path() {
    #[cfg(unix)]
    return Ok(Box::new(tokio::net::UnixStream::connect(path).await?));
    #[cfg(not(unix))]
    return Err(io::Error::new(io::ErrorKind::Unsupported, path.to_string()));
  }
  Ok(Box::new(
    TcpStream::connect((endpoint.host.as_str(), endpoint.port)).await?,
  ))
}

pub(super) enum Listener {
  Tcp(TcpListener),
  #[cfg(unix)]
  Unix(tokio::net::UnixListener),
}

// The manager outlives a cancelled setup future. Keep the lock in the
// blocking job so shutdown also waits for a bind that was already in flight.
#[derive(Default)]
pub(super) struct SocketFiles {
  #[cfg(unix)]
  files: std::sync::Arc<tokio::sync::Mutex<Vec<unix::SocketFile>>>,
}

impl SocketFiles {
  pub(super) async fn cleanup(&self) {
    #[cfg(unix)]
    {
      let mut files = self.files.clone().lock_owned().await;
      if !files.is_empty()
        && let Err(error) = tokio::task::spawn_blocking(move || files.clear()).await
      {
        tracing::warn!(%error,"Socket cleanup task failed");
      }
    }
  }

  pub(super) async fn bind(&self, endpoint: &Endpoint) -> io::Result<Listener> {
    if let Some(path) = endpoint.unix_path() {
      #[cfg(unix)]
      {
        let path = path.to_owned();
        let mut files = self.files.clone().lock_owned().await;
        return tokio::task::spawn_blocking(move || {
          let (listener, file) = unix::bind(&path)?;
          files.push(file);
          Ok(Listener::Unix(listener))
        })
        .await?;
      }
      #[cfg(not(unix))]
      return Err(io::Error::new(io::ErrorKind::Unsupported, path.to_string()));
    }
    Ok(Listener::Tcp(
      TcpListener::bind((endpoint.host.as_str(), endpoint.port)).await?,
    ))
  }
}

impl Listener {
  pub(super) async fn accept(&self) -> io::Result<(LocalStream, String)> {
    match self {
      Self::Tcp(listener) => {
        let (stream, peer) = listener.accept().await?;
        Ok((Box::new(stream), peer.to_string()))
      }
      #[cfg(unix)]
      Self::Unix(listener) => {
        let (stream, _) = listener.accept().await?;
        Ok((Box::new(stream), "unix".into()))
      }
    }
  }
}

#[cfg(unix)]
mod unix {
  use nix::{
    fcntl::AtFlags,
    sys::stat::{self, FchmodatFlags, Mode, SFlag},
    unistd::{Uid, UnlinkatFlags, unlinkat},
  };
  use std::{
    fs::File,
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
  };
  use tokio::net::UnixListener;

  // Pin the directory so a renamed ancestor cannot redirect chmod or cleanup.
  pub(super) struct SocketFile {
    dir: File,
    name: String,
    identity: (nix::libc::dev_t, nix::libc::ino_t),
  }

  fn identity(dir: &File, name: &str) -> io::Result<(nix::libc::dev_t, nix::libc::ino_t)> {
    let info = stat::fstatat(dir, name, AtFlags::AT_SYMLINK_NOFOLLOW)?;
    if SFlag::from_bits_truncate(info.st_mode) != SFlag::S_IFSOCK {
      return Err(io::Error::other("socket was replaced"));
    }
    Ok((info.st_dev, info.st_ino))
  }

  impl Drop for SocketFile {
    fn drop(&mut self) {
      if identity(&self.dir, &self.name).ok() == Some(self.identity)
        && let Err(error) = unlinkat(&self.dir, self.name.as_str(), UnlinkatFlags::NoRemoveDir)
      {
        tracing::warn!(name=%self.name,%error,"Failed to remove local socket");
      }
    }
  }

  pub(super) fn bind(path: &str) -> io::Result<(UnixListener, SocketFile)> {
    let path = Path::new(path);
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let name = path
      .file_name()
      .and_then(|name| name.to_str())
      .ok_or(io::ErrorKind::InvalidInput)?;
    let dir = File::options()
      .read(true)
      .custom_flags(nix::libc::O_DIRECTORY)
      .open(parent)?;
    let metadata = dir.metadata()?;
    if !metadata.is_dir()
      || metadata.uid() != Uid::effective().as_raw()
      || metadata.mode() & 0o077 != 0
    {
      return Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "use a private directory owned by the current user (mode 0700) for the local listener",
      ));
    }
    let listener = UnixListener::bind(path)?;
    let file = SocketFile {
      identity: identity(&dir, name)?,
      name: name.into(),
      dir,
    };
    stat::fchmodat(
      &file.dir,
      name,
      Mode::S_IRUSR | Mode::S_IWUSR,
      FchmodatFlags::NoFollowSymlink,
    )?;
    Ok((listener, file))
  }
}
