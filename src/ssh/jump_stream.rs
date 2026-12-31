use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Sleep, sleep};

/// russh closes its command queue, then awaits transport shutdown before
/// notifying the handler. A full parent channel must not prevent teardown.
pub(super) struct JumpStream<T> {
  inner: T,
  deadline: Option<Pin<Box<Sleep>>>,
}

impl<T> JumpStream<T> {
  pub(super) fn new(inner: T) -> Self {
    Self {
      inner,
      deadline: None,
    }
  }
}

impl<T: AsyncRead + Unpin> AsyncRead for JumpStream<T> {
  fn poll_read(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
    buf: &mut ReadBuf<'_>,
  ) -> Poll<io::Result<()>> {
    Pin::new(&mut self.inner).poll_read(cx, buf)
  }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for JumpStream<T> {
  fn poll_write(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
    buf: &[u8],
  ) -> Poll<io::Result<usize>> {
    Pin::new(&mut self.inner).poll_write(cx, buf)
  }

  fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
    Pin::new(&mut self.inner).poll_flush(cx)
  }

  fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
    if let Poll::Ready(result) = Pin::new(&mut self.inner).poll_shutdown(cx) {
      return Poll::Ready(result);
    }
    let deadline = self
      .deadline
      .get_or_insert_with(|| Box::pin(sleep(Duration::from_secs(1))));
    // Returning an error drops the handler, waking the disconnect receiver
    // even when the normal disconnected callback cannot run.
    deadline
      .as_mut()
      .poll(cx)
      .map(|_| Err(io::ErrorKind::TimedOut.into()))
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use tokio::io::AsyncWriteExt;

  struct Blocked;
  impl AsyncWrite for Blocked {
    fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, _: &[u8]) -> Poll<io::Result<usize>> {
      Poll::Pending
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
      Poll::Pending
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
      Poll::Pending
    }
  }

  #[tokio::test(start_paused = true)]
  async fn shutdown_only_bounds_a_stalled_parent() {
    let start = tokio::time::Instant::now();
    JumpStream::new(tokio::io::sink()).shutdown().await.unwrap();
    assert_eq!(start.elapsed(), Duration::ZERO);
    let error = tokio::time::timeout(Duration::from_secs(2), JumpStream::new(Blocked).shutdown())
      .await
      .unwrap()
      .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(start.elapsed(), Duration::from_secs(1));
  }
}
