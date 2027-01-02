//! Non-authenticating diagnostics. Never include credential values or parser excerpts.
use super::CheckReport;
use crate::diagnostic::{self, Advice};
use crate::{
  config::{ChannelMode, ConnectionConfig, Direction, Endpoint},
  http_gateway::SessionGateways,
};
use anyhow::{Context, Result};
use std::{collections::HashMap, path::PathBuf, time::Duration};
use tokio::net::{TcpListener, TcpStream};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
  Pass,
  Fail,
  Skip,
}

#[derive(Clone, Copy, serde::Serialize)]
struct Check {
  check: &'static str,
  status: Status,
  message: &'static str,
  #[serde(skip_serializing_if = "Option::is_none")]
  advice: Option<Advice>,
}

impl Check {
  fn new(check: &'static str, status: Status, message: &'static str) -> Self {
    Self {
      check,
      status,
      message,
      advice: None,
    }
  }

  fn failed(check: &'static str, message: &'static str, advice: Advice) -> Self {
    Self {
      check,
      status: Status::Fail,
      message,
      advice: Some(advice),
    }
  }

  async fn probe(check: &'static str, limit: Duration, task: impl Future<Output = Probe>) -> Self {
    match tokio::time::timeout(limit, task).await {
      Ok(Ok(message)) => Self::new(check, Status::Pass, message),
      Ok(Err((message, advice))) => Self::failed(check, message, advice),
      Err(_) => Self::failed(check, "Probe timed out", diagnostic::TIMEOUT),
    }
  }
}

type Probe = Result<&'static str, (&'static str, Advice)>;

async fn available(local: &Endpoint) -> Probe {
  #[cfg(unix)]
  if let Some(path) = local.unix_path() {
    let path = path.to_owned();
    return tokio::task::spawn_blocking(move || crate::ssh::check_unix_listener(&path))
      .await
      .map_err(|_| ("Socket check failed", diagnostic::BIND))?
      .map(|_| "Unused Unix path in a private directory")
      .map_err(|_| ("Unix listener unavailable", diagnostic::BIND));
  }
  TcpListener::bind((local.host.as_str(), local.port))
    .await
    .map(|_| "Local TCP bind succeeded")
    .map_err(|error| {
      if error.kind() == std::io::ErrorKind::AddrInUse {
        ("TCP address already in use", diagnostic::PORT_BUSY)
      } else {
        ("Cannot bind local TCP address", diagnostic::BIND)
      }
    })
}

async fn upstream(endpoint: &Endpoint, mode: ChannelMode, tls: &SessionGateways) -> Probe {
  if mode == ChannelMode::HttpGateway {
    return tls
      .probe_tls(&endpoint.host, endpoint.port)
      .await
      .map(|_| "TLS handshake and certificate verification succeeded")
      .map_err(|message| (message, diagnostic::UPSTREAM));
  }
  #[cfg(unix)]
  if let Some(path) = endpoint.unix_path() {
    return tokio::net::UnixStream::connect(path)
      .await
      .map(|_| "Unix upstream accepted a connection")
      .map_err(|_| ("Unix upstream unreachable", diagnostic::UPSTREAM));
  }
  TcpStream::connect((endpoint.host.as_str(), endpoint.port))
    .await
    .map(|_| "TCP upstream accepted a connection")
    .map_err(|_| ("TCP upstream unreachable", diagnostic::UPSTREAM))
}

async fn listener(
  conn: &ConnectionConfig,
  live: Option<&mut crate::service::ServiceStatus>,
  limit: Duration,
) -> Check {
  if let Some(status) = live {
    return Check::probe("listener", limit, async {
      super::check_channel(conn, &mut status.channels)
        .await
        .map_err(|_| ("Live listener unavailable or ambiguous", diagnostic::LIVE))
    })
    .await;
  }
  match conn.listener() {
    Some(endpoint) => Check::probe("listener", limit, available(endpoint)).await,
    None => Check::new(
      "listener",
      Status::Skip,
      "Start the service to verify remote registration",
    ),
  }
}

pub(super) async fn run(
  path: PathBuf,
  limit: Duration,
  json: bool,
  report: &mut CheckReport,
) -> Result<()> {
  report.failure = Some(diagnostic::CONFIG);
  let config_path = path.clone();
  let (config, channels, warnings, port) = tokio::task::spawn_blocking(move || {
    let mut validation = CheckReport::default();
    let (config, channels) = super::handle_validate(&config_path, false, true, &mut validation)?;
    Ok::<_, anyhow::Error>((
      config,
      channels,
      validation.warnings,
      super::daemon::read_port(&config_path),
    ))
  })
  .await
  .context("Validation task failed")?
  .map_err(|_| {
    anyhow::anyhow!("Configuration or SSH preflight failed. Run validate for details.")
  })?;
  report.warnings = warnings;
  if channels.is_empty() {
    report.warnings.push("No enabled channels".into());
  }
  if !json {
    crate::ui::success("Configuration and SSH preflight passed");
    super::print_diagnostics(&report.warnings, &[]);
  }

  if channels.is_empty() {
    return Ok(());
  }
  report.failure = Some(diagnostic::IPC);
  let mut live = match port.map_err(|_| anyhow::anyhow!("Invalid service port metadata"))? {
    Some(port) => Some(
      tokio::time::timeout(limit, super::checked_live_status(&path, &config, port))
        .await
        .context("Service status timed out")?
        .map_err(|_| {
          anyhow::anyhow!("Cannot verify service status. Check status and IPC metadata.")
        })?,
    ),
    None => None,
  };
  report.failure = Some(diagnostic::CHECKS);
  let mut first_hops = HashMap::new();
  let tls = SessionGateways::default();
  let mut failures = 0;
  for (conn, channel) in config.active_channels().zip(&channels) {
    let mut checks = Vec::new();
    for (index, channel) in channel.routes().enumerate() {
      let auth = if crate::ssh::check_auth_material(channel).await.is_ok() {
        Check::new(
          "auth",
          Status::Pass,
          "Local credential material available, no login attempted",
        )
      } else {
        Check::failed(
          "auth",
          "Missing or unusable credential material",
          diagnostic::AUTH,
        )
      };
      let hop = channel
        .proxy_jumps
        .first()
        .map(|h| (h.host.as_str(), h.port))
        .unwrap_or((&channel.host, channel.port));
      let network = match first_hops.get(&hop) {
        Some(check) => *check,
        None => {
          let check = Check::probe("first_hop", limit, async {
            TcpStream::connect(hop)
              .await
              .map(|_| "First SSH hop accepted TCP")
              .map_err(|_| ("First SSH hop unreachable", diagnostic::FIRST_HOP))
          })
          .await;
          first_hops.insert(hop, check);
          check
        }
      };
      let mut auth = auth;
      let mut network = network;
      if index != 0 {
        auth.check = "via_auth";
        network.check = "via_first_hop";
      }
      checks.extend([auth, network]);
    }
    checks.push(listener(conn, live.as_mut(), limit).await);
    if conn.direction == Direction::RemoteToLocal
      && let Some(local) = &conn.local
    {
      checks.push(Check::probe("upstream", limit, upstream(local, conn.mode, &tls)).await);
    } else {
      checks.push(Check::new(
        "upstream",
        Status::Skip,
        "Destination is remote or selected by the proxy client",
      ));
    }
    let ok = checks.iter().all(|c| c.status != Status::Fail);
    if !ok {
      failures += 1;
    }
    if !json {
      println!("{}", crate::ui::single_line(&conn.name));
      for check in &checks {
        println!("  [{:?}] {} — {}", check.status, check.check, check.message);
        if let Some(advice) = check.advice {
          println!("    {advice}");
        }
      }
    }
    report
      .channels
      .push(serde_json::json!({"name":conn.name,"ok":ok,"checks":checks}));
  }
  anyhow::ensure!(failures == 0, "{failures} channel(s) failed diagnostics");
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  #[tokio::test(start_paused = true)]
  async fn timeout_marks_a_stalled_probe_failed() {
    let check = Check::probe("first_hop", Duration::from_secs(1), std::future::pending()).await;
    assert_eq!(check.status, Status::Fail);
    assert_eq!(check.message, "Probe timed out");
    assert_eq!(check.advice.unwrap().code, "PROBE_TIMEOUT");
  }

  #[tokio::test]
  async fn live_listener_uses_reported_dynamic_port_and_rejects_mismatches() {
    use crate::service::{ChannelHealth, ChannelStatus, ServiceState, ServiceStatus};
    let bound = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let conn: ConnectionConfig = toml::from_str(
      r#"name="test"
hostname="demo"
direction="local->remote"
local="0"
remote="80""#,
    )
    .unwrap();
    let mut live = ServiceStatus {
      state: ServiceState::Running,
      channels: vec![ChannelStatus {
        relay: None,
        activity: Default::default(),
        listener: Some(Endpoint::tcp(
          "127.0.0.1",
          bound.local_addr().unwrap().port(),
        )),
        session: None,
        name: conn.name.clone(),
        hostname: conn.hostname.clone(),
        direction: conn.direction,
        mode: conn.mode,
        local: conn.local.as_ref().unwrap().to_string(),
        remote: conn.remote.to_string(),
        health: ChannelHealth::Connected,
      }],
    };
    let limit = Duration::from_secs(2);
    assert_eq!(
      listener(&conn, Some(&mut live), limit).await.status,
      Status::Pass
    );
    assert_eq!(
      listener(&conn, Some(&mut live), limit).await.status,
      Status::Fail
    );
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn unix_path_check_never_removes_an_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.path().join("target");
    let endpoint = Endpoint {
      host: path.to_string_lossy().into(),
      port: 0,
      scheme: Some(crate::config::EndpointScheme::Unix),
    };
    assert!(available(&endpoint).await.is_ok());
    assert!(!path.exists());
    if !nix::unistd::Uid::effective().is_root() {
      std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
      assert!(available(&endpoint).await.is_err());
    }
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(available(&endpoint).await.is_err());
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(&path, "keep").unwrap();
    assert!(available(&endpoint).await.is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "keep");
  }
}
