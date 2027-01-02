//! Passive observations through response headers, independent of SSH health.
use super::Failure;
use hyper::StatusCode;
use std::sync::{Arc, Mutex};
use tokio::time::Instant;

#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamHealth {
  #[default]
  Unknown,
  Healthy,
  Degraded,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct GatewayStats {
  pub health: UpstreamHealth,
  pub requests: u64,
  pub failures: u64,
  pub last_observed_unix_secs: Option<u64>,
  pub last_status: Option<u16>,
  pub last_latency_ms: Option<u64>,
  pub last_error: Option<String>,
}

impl std::fmt::Display for GatewayStats {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(
      f,
      "Last upstream result {:?} · requests {} · failures {}",
      self.health, self.requests, self.failures
    )?;
    if let Some(status) = self.last_status {
      write!(f, " · HTTP {status}")?;
    }
    if let Some(ms) = self.last_latency_ms {
      write!(f, " · {ms} ms")?;
    }
    if let Some(error) = &self.last_error {
      write!(f, " · last error {error}")?;
    }
    Ok(())
  }
}

#[derive(Clone, Default)]
pub(crate) struct GatewayMetrics(Arc<Mutex<GatewayStats>>);

impl GatewayMetrics {
  pub(crate) fn snapshot(&self) -> GatewayStats {
    self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
  }

  pub(super) fn record(&self, start: Instant, outcome: Result<StatusCode, Failure>) {
    let elapsed = start.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
    let error = match outcome {
      Ok(status) if status.is_server_error() => Some(format!("http_{}", status.as_u16())),
      Err(failure) => Some(failure.to_string()),
      _ => None,
    };
    let mut stats = self.0.lock().unwrap_or_else(|e| e.into_inner());
    stats.requests = stats.requests.saturating_add(1);
    stats.last_observed_unix_secs = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .ok()
      .map(|t| t.as_secs());
    stats.last_status = outcome.ok().map(|s| s.as_u16());
    stats.last_latency_ms = Some(elapsed);
    if let Some(error) = error {
      stats.health = UpstreamHealth::Degraded;
      stats.failures = stats.failures.saturating_add(1);
      stats.last_error = Some(error);
    } else {
      stats.health = UpstreamHealth::Healthy;
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test(start_paused = true)]
  async fn last_observation_and_error_survive_route_rebuilds_only_on_that_channel() {
    let metrics = GatewayMetrics::default();
    let sibling = GatewayMetrics::default();
    let start = Instant::now();
    tokio::time::advance(std::time::Duration::from_millis(42)).await;
    metrics.record(start, Ok(StatusCode::SERVICE_UNAVAILABLE));
    let failed = metrics.snapshot();
    assert_eq!(failed.last_error.as_deref(), Some("http_503"));
    assert_eq!(failed.last_latency_ms, Some(42));
    assert!(matches!(failed.health, UpstreamHealth::Degraded));
    metrics.record(start, Err(Failure::Tls));
    assert!(metrics.snapshot().last_status.is_none());
    let rebuilt = metrics.clone();
    rebuilt.record(Instant::now(), Ok(StatusCode::FORBIDDEN));
    let stats = metrics.snapshot();
    assert!(matches!(stats.health, UpstreamHealth::Healthy));
    assert_eq!(
      (stats.requests, stats.failures, stats.last_status),
      (3, 2, Some(403))
    );
    assert_eq!(stats.last_error.as_deref(), Some("tls"));
    assert_eq!(sibling.snapshot().requests, 0);
    assert!(matches!(sibling.snapshot().health, UpstreamHealth::Unknown));
  }
}
