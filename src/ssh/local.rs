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

// Owned by the session supervisor, so cancellation cleans up even if a
// spawned accept loop has not yet observed its abort.
pub(super) struct SocketFile {
  #[cfg(unix)]
  path: String,
  #[cfg(unix)]
  identity: (u64, u64),
}

#[cfg(unix)]
impl SocketFile {
  fn identity(path: &str) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.file_type().is_socket() {
      return Err(io::Error::other("socket was replaced"));
    }
    Ok((metadata.dev(), metadata.ino()))
  }
}

#[cfg(unix)]
impl Drop for SocketFile {
  fn drop(&mut self) {
    if Self::identity(&self.path).ok() == Some(self.identity)
      && let Err(error) = std::fs::remove_file(&self.path)
    {
      tracing::warn!(path=%self.path,%error,"Failed to remove local socket");
    }
  }
}

impl Listener {
  pub(super) async fn bind(endpoint: &Endpoint) -> io::Result<(Self, Option<SocketFile>)> {
    if let Some(path) = endpoint.unix_path() {
      #[cfg(unix)]
      {
        use std::os::unix::fs::PermissionsExt;
        let path = path.to_owned();
        return tokio::task::spawn_blocking(move || {
          // Socket permissions alone do not restrict access on every Unix.
          let parent = std::path::Path::new(&path)
            .parent()
            .ok_or(io::ErrorKind::InvalidInput)?;
          if std::fs::metadata(parent)?.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::new(
              io::ErrorKind::PermissionDenied,
              "use a private directory (mode 0700) for the local listener",
            ));
          }
          let listener = tokio::net::UnixListener::bind(&path)?;
          let file = SocketFile {
            identity: SocketFile::identity(&path)?,
            path,
          };
          std::fs::set_permissions(&file.path, std::fs::Permissions::from_mode(0o600))?;
          Ok((Self::Unix(listener), Some(file)))
        })
        .await?;
      }
      #[cfg(not(unix))]
      return Err(io::Error::new(io::ErrorKind::Unsupported, path.to_string()));
    }
    Ok((
      Self::Tcp(TcpListener::bind((endpoint.host.as_str(), endpoint.port)).await?),
      None,
    ))
  }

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
