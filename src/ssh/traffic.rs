//! Count payload at the SSH channel boundary. Relays can be cancelled before
//! copy_bidirectional returns, so account for each completed read and write.
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll, ready};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

#[derive(Default)]
struct Totals {
  sent: AtomicU64,
  received: AtomicU64,
}

#[derive(Clone, Default)]
pub(super) struct Traffic(Arc<Totals>);

impl Traffic {
  pub(super) fn counts(&self) -> (u64, u64) {
    (
      self.0.sent.load(Ordering::Relaxed),
      self.0.received.load(Ordering::Relaxed),
    )
  }

  pub(super) fn track<S>(&self, stream: S) -> Tracked<S> {
    Tracked {
      stream,
      traffic: self.clone(),
    }
  }
}

pub(super) struct Tracked<S> {
  stream: S,
  traffic: Traffic,
}

impl<S: AsyncRead + Unpin> AsyncRead for Tracked<S> {
  fn poll_read(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
    buf: &mut ReadBuf<'_>,
  ) -> Poll<io::Result<()>> {
    let before = buf.filled().len();
    ready!(Pin::new(&mut self.stream).poll_read(cx, buf))?;
    self
      .traffic
      .0
      .received
      .fetch_add((buf.filled().len() - before) as u64, Ordering::Relaxed);
    Poll::Ready(Ok(()))
  }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Tracked<S> {
  fn poll_write(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
    buf: &[u8],
  ) -> Poll<io::Result<usize>> {
    let n = ready!(Pin::new(&mut self.stream).poll_write(cx, buf))?;
    self.traffic.0.sent.fetch_add(n as u64, Ordering::Relaxed);
    Poll::Ready(Ok(n))
  }
  fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
    Pin::new(&mut self.stream).poll_flush(cx)
  }
  fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
    Pin::new(&mut self.stream).poll_shutdown(cx)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use tokio::io::{AsyncReadExt, AsyncWriteExt};
  #[tokio::test]
  async fn counts_partial_io_before_close_and_ignores_failed_writes() {
    let traffic = Traffic::default();
    let (stream, mut peer) = tokio::io::duplex(3);
    let mut stream = traffic.track(stream);
    assert_eq!(stream.write(b"abcdef").await.unwrap(), 3);
    peer.write_all(b"xy").await.unwrap();
    stream.read_u16().await.unwrap();
    assert_eq!(traffic.counts(), (3, 2));
    drop(peer);
    assert!(stream.write_all(b"ignored").await.is_err());
    drop(stream);
    assert_eq!(traffic.counts(), (3, 2));
  }
}
