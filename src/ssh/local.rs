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
pub(super) mod unix {
  use nix::{
    fcntl::AtFlags,
    sys::stat::{self, FchmodatFlags, Mode, SFlag},
    unistd::{Uid, UnlinkatFlags, unlinkat},
  };
  use std::{
    fs::File,
    io,
    os::{
      fd::AsRawFd,
      unix::{
        fs::{MetadataExt, OpenOptionsExt},
        net::UnixListener as StdListener,
      },
    },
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

  // Never re-resolve the configured parent between validation and bind.
  #[cfg(not(target_os = "macos"))]
  fn bind_at(dir: &File, name: &str) -> io::Result<StdListener> {
    StdListener::bind(format!("/proc/self/fd/{}/{name}", dir.as_raw_fd()))
  }

  #[cfg(target_os = "macos")]
  fn bind_at(dir: &File, name: &str) -> io::Result<StdListener> {
    // Darwin has no /proc/self/fd. A fresh thread confines the directory
    // change to this bind, including on errors. Never change the process cwd.
    unsafe extern "C" {
      fn pthread_fchdir_np(fd: nix::libc::c_int) -> nix::libc::c_int;
    }
    std::thread::scope(|scope| {
      std::thread::Builder::new()
        .spawn_scoped(scope, || {
          // SAFETY: dir is an open directory borrowed for the scoped thread's
          // lifetime. pthread_fchdir_np affects only this short-lived thread.
          if unsafe { pthread_fchdir_np(dir.as_raw_fd()) } != 0 {
            return Err(io::Error::last_os_error());
          }
          StdListener::bind(name)
        })?
        .join()
        .map_err(|_| io::Error::other("socket bind thread panicked"))?
    })
  }

  fn socket_location(path: &str) -> io::Result<(File, &str)> {
    let path = Path::new(path);
    std::os::unix::net::SocketAddr::from_pathname(path)?;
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
    Ok((dir, name))
  }

  /// Verify directory ownership and path availability without creating or replacing a socket.
  pub fn check_unix_listener(path: &str) -> io::Result<()> {
    use nix::unistd::{AccessFlags, faccessat};
    let (dir, name) = socket_location(path)?;
    #[cfg(not(target_os = "android"))]
    let flags = AtFlags::AT_EACCESS;
    #[cfg(target_os = "android")]
    let flags = AtFlags::empty();
    faccessat(&dir, ".", AccessFlags::W_OK | AccessFlags::X_OK, flags)?;
    match stat::fstatat(&dir, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
      Err(nix::errno::Errno::ENOENT) => Ok(()),
      Err(e) => Err(e.into()),
      Ok(_) => Err(io::ErrorKind::AddrInUse.into()),
    }
  }

  pub(super) fn bind(path: &str) -> io::Result<(UnixListener, SocketFile)> {
    let (dir, name) = socket_location(path)?;
    let path = Path::new(path);
    let listener = bind_at(&dir, name)?;
    let file = SocketFile {
      identity: identity(&dir, name)?,
      name: name.into(),
      dir,
    };
    let current = stat::fstatat(nix::fcntl::AT_FDCWD, path, AtFlags::AT_SYMLINK_NOFOLLOW)?;
    if (current.st_dev, current.st_ino) != file.identity {
      return Err(io::Error::other("local socket path changed during bind"));
    }
    stat::fchmodat(
      &file.dir,
      name,
      Mode::S_IRUSR | Mode::S_IWUSR,
      FchmodatFlags::NoFollowSymlink,
    )?;
    listener.set_nonblocking(true)?;
    Ok((UnixListener::from_std(listener)?, file))
  }

  #[test]
  fn bind_stays_in_the_open_directory_after_replacement() {
    use std::{fs, os::unix::fs::DirBuilderExt};
    let root = std::env::temp_dir().join(format!("sch-bind-{}", rand::random::<u64>()));
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let parent = root.join("before");
    let moved = root.join("after");
    fs::create_dir(&parent).unwrap();
    let dir = File::open(&parent).unwrap();
    let _occupied = bind_at(&dir, "occupied").unwrap();
    let original = identity(&dir, "occupied").unwrap();
    fs::rename(&parent, &moved).unwrap();
    fs::create_dir(&parent).unwrap();
    assert!(bind_at(&dir, "occupied").is_err());
    assert_eq!(identity(&dir, "occupied").unwrap(), original);
    let _new = bind_at(&dir, "new").unwrap();
    assert!(moved.join("new").exists());
    assert_eq!(fs::read_dir(&parent).unwrap().count(), 0);
    fs::remove_dir_all(root).unwrap();
  }
}
