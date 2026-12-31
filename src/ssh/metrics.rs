use crate::service::SessionDiagnostics;
use russh::{Names, client};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout};

/// Each attempt owns distinct storage so a late completion cannot change
/// the counters or negotiated names of its replacement.
#[derive(Clone, Default)]
pub(super) struct Metrics(Arc<Mutex<SessionDiagnostics>>);

impl Metrics {
  fn update(&self, apply: impl FnOnce(&mut SessionDiagnostics)) {
    apply(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()));
  }

  pub(super) fn snapshot(&self) -> SessionDiagnostics {
    self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
  }

  pub(super) fn negotiated(&self, names: &Names) {
    self.update(|snapshot| {
      snapshot.algorithms = format!(
        "KEX {} · host key {} · cipher ↑{} ↓{}",
        names.kex.as_ref(),
        names.key,
        names.client_cipher.as_ref(),
        names.server_cipher.as_ref()
      );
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
    next.update(|s| s.last_disconnect = self.snapshot().last_disconnect);
    next
  }

  /// One outstanding request per session. A slow response clears the sample
  /// without changing connection health or queuing additional global requests.
  pub(super) async fn probe<H: client::Handler>(&self, session: &client::Handle<H>) {
    loop {
      let start = Instant::now();
      let ping = session.send_ping();
      tokio::pin!(ping);
      match timeout(Duration::from_secs(5), &mut ping).await {
        Ok(Ok(())) if !session.is_closed() => {
          self.update(|s| s.rtt_ms = Some(start.elapsed().as_millis() as u64));
        }
        Ok(_) => self.update(|s| s.rtt_ms = None),
        Err(_) => {
          self.update(|s| s.rtt_ms = None);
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
