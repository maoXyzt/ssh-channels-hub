//! Route retry policy. Each cycle starts with one immediate connection attempt.
use crate::config::ReconnectionConfig;
use crate::error::{AppError, Result};
use backon::{BackoffBuilder, ExponentialBuilder};
use std::time::Duration;

pub(super) const EXHAUSTED_RETRY_MAX_DELAY: Duration = Duration::from_secs(60);

pub(super) fn exhausted_retry_backoff(initial: Duration) -> impl Iterator<Item = Duration> {
  backoff(initial, EXHAUSTED_RETRY_MAX_DELAY, 0)
}

fn backoff(initial: Duration, maximum: Duration, retries: u32) -> impl Iterator<Item = Duration> {
  let builder = ExponentialBuilder::default()
    .with_min_delay(initial)
    .with_max_delay(maximum);
  match retries {
    0 => builder.without_max_times(),
    n => builder.with_max_times(n as usize),
  }
  .build()
  .map(move |base| jittered_retry_delay(base, initial))
}

pub(super) fn cycle_delays(config: &ReconnectionConfig) -> impl Iterator<Item = Duration> + use<> {
  let initial = Duration::from_secs(config.initial_delay_secs.max(1));
  let maximum = if config.use_exponential_backoff {
    Duration::from_secs(config.max_delay_secs).max(initial)
  } else {
    initial
  };
  within_budget(
    backoff(initial, maximum, config.max_retries),
    config.max_total_delay_secs.map(Duration::from_secs),
  )
}

// backon's with_total_delay would only see the base delay, before our jitter.
// Charge the actual scheduled sleep. Never shorten it to fit a partial budget.
fn within_budget(
  delays: impl Iterator<Item = Duration>,
  mut remaining: Option<Duration>,
) -> impl Iterator<Item = Duration> {
  delays.take_while(move |delay| {
    let Some(left) = &mut remaining else {
      return true;
    };
    let Some(next) = left.checked_sub(*delay) else {
      return false;
    };
    *left = next;
    true
  })
}

// backon 1.x scales jitter with each step. Keep the original fixed jitter window
// so the jitter stays below the initial delay even as the base grows.
pub(super) fn jittered_retry_delay(delay: Duration, initial_delay: Duration) -> Duration {
  if initial_delay.is_zero() {
    return delay;
  }
  delay.saturating_add(rand::random_range(Duration::ZERO..initial_delay))
}

/// Report real attempts even when the sleep budget stops a cycle before its count limit.
/// The manager selects this future against shutdown, including during the sleep.
pub(super) async fn run_cycle<F: Future<Output = Result<()>>>(
  mut delays: impl Iterator<Item = Duration>,
  mut connect: impl FnMut(u32) -> F,
  mut on_retry: impl FnMut(u32, &AppError, Duration),
) -> (u32, Result<()>) {
  let mut attempt = 1u32;
  loop {
    let error = match connect(attempt).await {
      Err(error) if error.is_retryable() => error,
      result => return (attempt, result),
    };
    let Some(delay) = delays.next() else {
      return (attempt, Err(error));
    };
    on_retry(attempt, &error, delay);
    tokio::time::sleep(delay).await;
    attempt = attempt.saturating_add(1);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use tokio::time::Instant;

  #[test]
  fn empty_jitter_window_returns_base_delay() {
    assert_eq!(
      jittered_retry_delay(Duration::from_secs(1), Duration::ZERO),
      Duration::from_secs(1)
    );
  }

  #[test]
  fn exhausted_retry_backoff_reaches_sixty_seconds_with_jitter() {
    let mut backoff = exhausted_retry_backoff(Duration::from_secs(1));

    for base_secs in [1, 2, 4, 8, 16, 32, 60, 60] {
      let delay = backoff.next().expect("unlimited retry delay");
      assert!(delay >= Duration::from_secs(base_secs));
      assert!(delay < Duration::from_secs(base_secs + 1));
    }
  }

  #[test]
  fn budget_includes_jitter_and_stops_at_the_first_excess_delay() {
    let delays = [1500, 2500, 1100, 500]
      .into_iter()
      .map(Duration::from_millis);
    for seconds in [4, 5] {
      assert_eq!(
        within_budget(delays.clone(), Some(Duration::from_secs(seconds))).count(),
        2
      );
    }
  }

  #[test]
  fn omitted_budget_preserves_unlimited_retries_and_zero_skips_inner_sleeps() {
    let mut config: ReconnectionConfig = toml::from_str("max_retries = 0").unwrap();
    assert_eq!(cycle_delays(&config).take(100).count(), 100);
    config.max_total_delay_secs = Some(0);
    assert_eq!(cycle_delays(&config).next(), None);
    config.max_total_delay_secs = Some(60);
    config.max_retries = 2;
    assert_eq!(cycle_delays(&config).count(), 2);
    assert!(toml::from_str::<ReconnectionConfig>("max_total_delay_secs = -1").is_err());
  }

  #[tokio::test(start_paused = true)]
  async fn budget_resets_each_cycle_and_excludes_connection_time() {
    let config: ReconnectionConfig = toml::from_str(
      "max_total_delay_secs = 2\ninitial_delay_secs = 1\nuse_exponential_backoff = true",
    )
    .unwrap();
    for _ in 0..2 {
      let start = Instant::now();
      let (attempt, result) = run_cycle(
        cycle_delays(&config),
        |_| async {
          tokio::time::sleep(Duration::from_secs(5)).await;
          Err(AppError::SshConnection("reset".into()))
        },
        |n, _, _| assert_eq!(n, 1),
      )
      .await;
      assert_eq!(attempt, 2);
      assert!(result.unwrap_err().is_retryable());
      assert!(start.elapsed() >= Duration::from_secs(11));
    }
  }

  #[tokio::test(start_paused = true)]
  async fn cancellation_interrupts_fixed_delay_before_the_next_attempt() {
    let config = ReconnectionConfig {
      use_exponential_backoff: false,
      initial_delay_secs: 10,
      ..Default::default()
    };
    let mut attempts = 0;
    let cancel = tokio_util::sync::CancellationToken::new();
    tokio::select! {
      _ = cancel.cancelled() => {}
      _ = run_cycle(cycle_delays(&config), |_| {
        attempts += 1;
        std::future::ready(Err(AppError::SshConnection("reset".into())))
      }, |_, _, delay| {
        assert!((Duration::from_secs(10)..Duration::from_secs(20)).contains(&delay));
        cancel.cancel();
      }) => panic!("unexpected cycle completion"),
    }
    assert_eq!(attempts, 1);
  }

  #[tokio::test(start_paused = true)]
  async fn permanent_errors_bypass_both_limits() {
    let (n, result) = run_cycle(
      cycle_delays(&ReconnectionConfig::default()),
      |_| async { Err(AppError::SshAuthentication("rejected".into())) },
      |_, _, _| panic!("permanent error should stop immediately"),
    )
    .await;
    assert_eq!(n, 1);
    assert!(!result.unwrap_err().is_retryable());
  }
}
