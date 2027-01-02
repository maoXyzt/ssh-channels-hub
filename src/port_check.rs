use crate::error::{AppError, Result};
use std::net::{SocketAddr, TcpListener};
use std::time::Duration;
use tokio::net::{TcpSocket, TcpStream, lookup_host};
use tokio::time::{Instant, timeout, timeout_at};

// Shared by the batch so slow DNS cannot consume the daemon startup deadline.
const LOOKUP_BUDGET: Duration = Duration::from_secs(5);

/// Check if a `host:port` is available to bind. Tries to bind there; success means available.
pub async fn is_port_available(host: &str, port: u16) -> Result<bool> {
  probe(host, port, Instant::now() + LOOKUP_BUDGET).await
}

async fn probe(host: &str, port: u16, deadline: Instant) -> Result<bool> {
  let host = unbracket(host);
  if let Ok(ip) = host.parse() {
    return probe_addresses([SocketAddr::new(ip, port)]);
  }
  let timed_out = || {
    std::io::Error::new(
      std::io::ErrorKind::TimedOut,
      "Listener address lookup timed out",
    )
  };
  if Instant::now() >= deadline {
    return Err(timed_out().into());
  }
  let addresses = timeout_at(deadline, lookup_host((host, port)))
    .await
    .map_err(|_| timed_out())??;
  probe_addresses(addresses)
}

fn probe_addresses(addresses: impl IntoIterator<Item = SocketAddr>) -> Result<bool> {
  // Match Tokio's listener fallback order, but never listen during preflight.
  let mut last_error = None;
  for addr in addresses {
    match try_bind(addr) {
      Ok(()) => return Ok(true),
      Err(err) => last_error = Some(err),
    }
  }
  match last_error {
    Some(err) if err.kind() == std::io::ErrorKind::AddrInUse => Ok(false),
    Some(err) => Err(err.into()),
    None => Err(
      std::io::Error::new(
        std::io::ErrorKind::AddrNotAvailable,
        "No listener addresses",
      )
      .into(),
    ),
  }
}

fn unbracket(host: &str) -> &str {
  host
    .strip_prefix('[')
    .and_then(|h| h.strip_suffix(']'))
    .unwrap_or(host)
}

fn try_bind(addr: SocketAddr) -> std::io::Result<()> {
  let socket = if addr.is_ipv4() {
    TcpSocket::new_v4()?
  } else {
    TcpSocket::new_v6()?
  };
  #[cfg(unix)]
  socket.set_reuseaddr(true)?;
  socket.bind(addr)
}

/// Synchronous variant of [`is_port_available`], for blocking contexts.
#[allow(dead_code)]
pub fn is_port_available_sync(host: &str, port: u16) -> Result<bool> {
  match TcpListener::bind((unbracket(host), port)) {
    Ok(_) => Ok(true),
    Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => Ok(false),
    Err(e) => Err(AppError::Io(e)),
  }
}

/// Check multiple `host:port` pairs and return the list of those already in use.
pub async fn check_ports(endpoints: &[(String, u16)]) -> Result<Vec<(String, u16)>> {
  check_until(endpoints, Instant::now() + LOOKUP_BUDGET).await
}

async fn check_until(endpoints: &[(String, u16)], deadline: Instant) -> Result<Vec<(String, u16)>> {
  let mut occupied = Vec::new();
  let mut failure = None;
  for (host, port) in endpoints {
    match probe(host, *port, deadline).await {
      Ok(false) => occupied.push((host.clone(), *port)),
      Ok(true) => {}
      Err(error) => {
        tracing::warn!(?host, port, %error, "Could not check local listener");
        failure.get_or_insert(error);
      }
    }
  }
  // A known conflict takes priority over an inconclusive probe.
  if occupied.is_empty()
    && let Some(error) = failure
  {
    return Err(error);
  }
  Ok(occupied)
}

/// A connect-only listener check. No application data is sent.
pub async fn test_port_connection(host: &str, port: u16) -> Result<bool> {
  let target = probe_host(host);
  Ok(matches!(
    timeout(Duration::from_secs(2), TcpStream::connect((target, port))).await,
    Ok(Ok(_))
  ))
}

fn probe_host(host: &str) -> &str {
  match host.parse::<std::net::IpAddr>().map(|ip| ip.to_canonical()) {
    Ok(std::net::IpAddr::V4(ip)) if ip.is_unspecified() => "127.0.0.1",
    Ok(std::net::IpAddr::V6(ip)) if ip.is_unspecified() => "::1",
    _ => host,
  }
}

/// Compatibility alias. A successful connection does not verify the SSH route.
#[allow(dead_code)] // Public library API, unused by the CLI.
pub async fn test_tunnel_connection(host: &str, port: u16) -> Result<bool> {
  test_port_connection(host, port).await
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn probes_wildcard_listeners_on_loopback() {
    assert_eq!(probe_host("0.0.0.0"), "127.0.0.1");
    assert_eq!(probe_host("::"), "::1");
    assert_eq!(probe_host("::ffff:0.0.0.0"), "127.0.0.1");
    assert_eq!(probe_host("2001:db8::1"), "2001:db8::1");
  }

  #[tokio::test]
  async fn test_port_check() {
    // Test with a random high port (likely to be available)
    let port = 49152
      + (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        % 16384) as u16;

    let available = is_port_available("127.0.0.1", port).await;
    assert!(available.is_ok());
  }

  #[tokio::test]
  async fn occupied_port_is_detected_on_specific_host() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    assert!(!is_port_available("127.0.0.1", port).await.unwrap());
  }

  #[tokio::test]
  async fn hostname_and_ipv6_follow_listener_binding() {
    assert!(is_port_available("localhost", 0).await.unwrap());
    let Ok(bound) = TcpListener::bind(("::1", 0)) else {
      return;
    };
    let port = bound.local_addr().unwrap().port();
    for host in ["::1", "[::1]"] {
      assert!(!is_port_available(host, port).await.unwrap());
      assert!(!is_port_available_sync(host, port).unwrap());
    }
  }

  #[tokio::test(start_paused = true)]
  async fn exhausted_dns_budget_still_checks_literal_addresses() {
    let bound = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let busy = ("127.0.0.1".to_owned(), bound.local_addr().unwrap().port());
    let deadline = Instant::now() + LOOKUP_BUDGET;
    tokio::time::advance(LOOKUP_BUDGET).await;
    let name = ("localhost".to_owned(), 0);
    assert!(
      matches!(check_until(std::slice::from_ref(&name),deadline).await,Err(AppError::Io(e)) if e.kind()==std::io::ErrorKind::TimedOut)
    );
    assert_eq!(
      check_until(&[name, busy.clone()], deadline).await.unwrap(),
      [busy]
    );
  }

  #[tokio::test]
  async fn probe_errors_preserve_conflicts_in_either_order() {
    let bound = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let busy = ("127.0.0.1".to_owned(), bound.local_addr().unwrap().port());
    let bad = ("invalid\0host".to_owned(), 0);
    assert!(check_ports(std::slice::from_ref(&bad)).await.is_err());
    let mut probes = [bad, busy.clone()];
    assert_eq!(
      check_ports(&probes).await.unwrap(),
      std::slice::from_ref(&busy)
    );
    probes.reverse();
    assert_eq!(check_ports(&probes).await.unwrap(), [busy]);
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn active_connection_does_not_block_rebinding_listener() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let _client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let _connection = listener.accept().await.unwrap();
    drop(listener);

    assert!(is_port_available("127.0.0.1", port).await.unwrap());
  }
}
