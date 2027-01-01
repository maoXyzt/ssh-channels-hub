use crate::error::{AppError, Result};
use std::net::TcpListener;
use std::time::Duration;
use tokio::net::{TcpSocket, TcpStream};
use tokio::time::timeout;

/// Check if a `host:port` is available to bind. Tries to bind there; success means available.
pub async fn is_port_available(host: &str, port: u16) -> Result<bool> {
  let addr = format!("{}:{}", host, port).parse().map_err(|e| {
    AppError::Io(std::io::Error::new(
      std::io::ErrorKind::InvalidInput,
      format!("Invalid address {}:{}: {}", host, port, e),
    ))
  })?;
  let socket = match addr {
    std::net::SocketAddr::V4(_) => TcpSocket::new_v4(),
    std::net::SocketAddr::V6(_) => TcpSocket::new_v6(),
  }
  .map_err(|e| {
    AppError::Io(std::io::Error::other(format!(
      "Failed to create socket: {}",
      e
    )))
  })?;
  #[cfg(unix)]
  socket.set_reuseaddr(true).map_err(AppError::Io)?;

  match socket.bind(addr) {
    Ok(_) => Ok(true),
    Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => Ok(false),
    Err(e) => Err(AppError::Io(e)),
  }
}

/// Synchronous variant of [`is_port_available`], for blocking contexts.
#[allow(dead_code)]
pub fn is_port_available_sync(host: &str, port: u16) -> Result<bool> {
  match TcpListener::bind(format!("{}:{}", host, port)) {
    Ok(_) => Ok(true),
    Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => Ok(false),
    Err(e) => Err(AppError::Io(e)),
  }
}

/// Check multiple `host:port` pairs and return the list of those already in use.
pub async fn check_ports(endpoints: &[(String, u16)]) -> Result<Vec<(String, u16)>> {
  let mut occupied = Vec::new();
  for (host, port) in endpoints {
    if !is_port_available(host, *port).await? {
      occupied.push((host.clone(), *port));
    }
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
