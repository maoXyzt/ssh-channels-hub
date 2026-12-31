use crate::service::SessionDiagnostics;
use russh::{
  Names, client,
  compression::{self, Compression},
};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout};

/// Each attempt owns distinct storage so a late completion cannot change
/// the counters or negotiated names of its replacement.
#[derive(Clone, Default)]
pub(super) struct Metrics(Arc<Mutex<SessionDiagnostics>>);

fn compression_name(compression: &Compression) -> String {
  let name = match compression {
    Compression::None => compression::NONE,
    Compression::Zlib => compression::ZLIB,
    Compression::ZlibOpenSSH => compression::ZLIB_LEGACY,
  };
  name.as_ref().to_owned()
}

impl Metrics {
  fn update(&self, apply: impl FnOnce(&mut SessionDiagnostics)) {
    apply(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()));
  }

  pub(super) fn snapshot(&self) -> SessionDiagnostics {
    self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
  }

  pub(super) fn negotiated(&self, names: &Names) {
    self.update(|snapshot| {
      snapshot.kex = names.kex.as_ref().into();
      snapshot.host_key = names.key.to_string();
      snapshot.client_cipher = names.client_cipher.as_ref().into();
      snapshot.server_cipher = names.server_cipher.as_ref().into();
      snapshot.client_mac = names.client_mac.as_ref().into();
      snapshot.server_mac = names.server_mac.as_ref().into();
      snapshot.client_compression = compression_name(&names.client_compression);
      snapshot.server_compression = compression_name(&names.server_compression);
    });
  }

  pub(super) fn active_relay(&self) -> ActiveRelay {
    self.update(|s| s.active_relays += 1);
    ActiveRelay(self.clone())
  }

  pub(super) fn disconnected(&self, error: &crate::error::AppError) {
    self.update(|s| s.last_disconnect = Some(error.to_string()));
  }

  pub(super) fn next_session(&self) -> Self {
    let next = Self::default();
    let last = self.snapshot().last_disconnect;
    next.update(|s| s.last_disconnect = last);
    next
  }

  /// One outstanding request per session. A slow response clears the sample
  /// without changing connection health or queuing additional global requests.
  pub(super) async fn probe<H: client::Handler>(&self, session: &client::Handle<H>) {
    self
      .sample(|| async { session.send_ping().await.is_ok() && !session.is_closed() })
      .await;
  }

  async fn sample<F: Future<Output = bool>>(&self, mut request: impl FnMut() -> F) {
    loop {
      let start = Instant::now();
      let ping = request();
      tokio::pin!(ping);
      match timeout(Duration::from_secs(5), &mut ping).await {
        Ok(true) => {
          self.update(|s| s.rtt_ms = Some(start.elapsed().as_millis() as u64));
        }
        Ok(false) => self.update(|s| s.rtt_ms = None),
        Err(_) => {
          self.update(|s| s.rtt_ms = None);
          // Dropping send_ping would leave its response in russh's FIFO.
          // Wait only in this probe future, which is dropped at session end.
          let _ = ping.await;
        }
      }
      sleep(Duration::from_secs(30)).await;
    }
  }
}

pub(super) struct ActiveRelay(Metrics);

impl Drop for ActiveRelay {
  fn drop(&mut self) {
    self.0.update(|s| s.active_relays -= 1);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn compression_names_match_ssh_wire_names() {
    for name in [
      compression::NONE,
      compression::ZLIB,
      compression::ZLIB_LEGACY,
    ] {
      assert_eq!(compression_name(&Compression::new(&name)), name.as_ref());
    }
  }

  #[tokio::test(start_paused = true)]
  async fn stalled_probe_expires_without_overlap_and_can_be_cancelled() {
    let metrics = Metrics::default();
    metrics.update(|s| s.rtt_ms = Some(42));
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let task = tokio::spawn({
      let metrics = metrics.clone();
      async move {
        metrics
          .sample(|| {
            tx.try_send(()).unwrap();
            std::future::pending()
          })
          .await;
      }
    });
    rx.recv().await.unwrap();
    tokio::time::advance(Duration::from_secs(6)).await;
    tokio::task::yield_now().await;
    assert_eq!(metrics.snapshot().rtt_ms, None);
    tokio::time::advance(Duration::from_secs(60)).await;
    tokio::task::yield_now().await;
    assert!(rx.is_empty());
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
  }

  #[test]
  fn cancelled_relays_and_new_sessions_have_independent_counts() {
    let previous = Metrics::default();
    let relay = previous.active_relay();
    assert_eq!(previous.snapshot().active_relays, 1);
    previous.disconnected(&crate::error::AppError::SshConnection("reset".into()));
    let current = previous.next_session();
    assert_eq!(current.snapshot().active_relays, 0);
    let _live = current.active_relay();
    drop(relay);
    assert_eq!(current.snapshot().active_relays, 1);
    assert_eq!(previous.snapshot().active_relays, 0);
    assert!(
      current
        .snapshot()
        .last_disconnect
        .unwrap()
        .contains("reset")
    );
  }
}
