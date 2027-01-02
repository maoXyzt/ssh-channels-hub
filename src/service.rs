use crate::config::{AppConfig, ChannelConfig, ChannelTypeParams, Direction};
use crate::error::{AppError, Result};
use crate::port_check::check_ports;
use crate::ssh::SshManager;
use crate::ui;
use std::sync::Arc;
use tokio::sync::Mutex;
use tracing::{error, info, warn};

/// Service state
#[derive(Debug, Clone, PartialEq)]
pub enum ServiceState {
  Stopped,
  Starting,
  Running,
  Stopping,
  Error(String),
}

/// Per-channel runtime health, written by the SSH manager task and read by
/// `status` / `--watch`. Distinct from `ServiceState`, which is service-wide.
///
/// Transition map (rough):
///   Stopped → Connecting{1} → Connected → (session drop)
///           → Reconnecting{n} → Connecting{n+1} → Connected …
/// When a finite retry cycle is exhausted, the manager starts another cycle
/// after a jittered exponential delay capped at 60 seconds.
#[derive(Debug, Clone, Default)]
pub enum ChannelHealth {
  /// Manager hasn't started its connect loop yet, or has stopped after cancel.
  #[default]
  Stopped,
  /// First connect attempt in this cycle, or after a successful retry transition.
  /// `attempt` starts at 1 within a cycle.
  Connecting { attempt: u32 },
  /// SSH session is up AND the channel-side setup (listener bind / tcpip-forward)
  /// completed. The reconnect loop is blocked waiting for the session to end.
  Connected,
  /// A previous attempt failed; we're inside backon's backoff before retrying.
  Reconnecting { attempt: u32, last_error: String },
  /// A permanent configuration, host-key, authentication, or channel error.
  Failed { error: String },
}

impl ChannelHealth {
  pub fn label(&self) -> &'static str {
    match self {
      Self::Stopped => "Stopped",
      Self::Connecting { .. } => "Connecting",
      Self::Connected => "Connected",
      Self::Reconnecting { .. } => "Reconnecting",
      Self::Failed { .. } => "Failed",
    }
  }

  /// True when the SSH session is up and the channel is actively serving.
  /// `status` uses this for the aggregate `connected / total` ratio.
  pub fn is_connected(&self) -> bool {
    matches!(self, ChannelHealth::Connected)
  }
}

/// Terminal SSH session metrics shared by all connected channels on a route.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SessionDiagnostics {
  pub active_relays: usize,
  pub rtt_ms: Option<u64>,
  pub kex: String,
  pub host_key: String,
  pub client_cipher: String,
  pub server_cipher: String,
  pub client_mac: String,
  pub server_mac: String,
  pub client_compression: String,
  pub server_compression: String,
  pub last_disconnect: Option<String>,
}

impl std::fmt::Display for SessionDiagnostics {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "Session · {} active · RTT ", self.active_relays)?;
    match self.rtt_ms {
      Some(ms) => write!(f, "{ms} ms")?,
      None => write!(f, "—")?,
    }
    if !self.kex.is_empty() {
      write!(f, " · KEX {} · host key {}", self.kex, self.host_key)?;
      for (label, up, down) in [
        ("cipher", &self.client_cipher, &self.server_cipher),
        ("MAC", &self.client_mac, &self.server_mac),
        (
          "compression",
          &self.client_compression,
          &self.server_compression,
        ),
      ] {
        if up == down {
          write!(f, " · {label} {up}")?;
        } else {
          write!(f, " · {label} ↑{up} ↓{down}")?;
        }
      }
    }
    if let Some(reason) = &self.last_disconnect {
      write!(f, " · Last disconnect: {reason}")?;
    }
    Ok(())
  }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChannelEvent {
  pub unix_secs: u64,
  pub health: String,
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ChannelActivity {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub gateway: Option<crate::http_gateway::GatewayStats>,
  pub sent_bytes: u64,
  pub received_bytes: u64,
  pub events: Vec<ChannelEvent>,
}

impl ChannelActivity {
  pub fn is_empty(&self) -> bool {
    self.sent_bytes == 0
      && self.received_bytes == 0
      && self.events.is_empty()
      && self.gateway.is_none()
  }
}

impl std::fmt::Display for ChannelActivity {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(
      f,
      "Sent {} B · Received {} B",
      self.sent_bytes, self.received_bytes
    )?;
    if let Some(gateway) = &self.gateway {
      write!(f, " · {gateway}")?;
    }
    for (i, event) in self.events.iter().enumerate() {
      let sep = if i == 0 { " · " } else { " → " };
      write!(f, "{sep}{}", event.health)?;
    }
    Ok(())
  }
}

impl ChannelStatus {
  pub(crate) fn degraded(&self) -> bool {
    self.activity.gateway.as_ref().is_some_and(|gateway| {
      matches!(
        gateway.health,
        crate::http_gateway::stats::UpstreamHealth::Degraded
      )
    })
  }

  pub(crate) fn needs_attention(&self) -> bool {
    matches!(
      self.health,
      ChannelHealth::Failed { .. } | ChannelHealth::Reconnecting { .. }
    ) || self.degraded()
  }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RelayStatus {
  pub via_ssh: String,
  pub target: crate::config::Endpoint,
}

/// One row in `ServiceStatus.channels` — captures everything `status` and
/// `--watch` need to render a channel without re-reading config.toml.
#[derive(Debug, Clone)]
pub struct ChannelStatus {
  pub relay: Option<RelayStatus>,
  pub activity: ChannelActivity,
  pub name: String,
  pub hostname: String,
  pub direction: Direction,
  pub mode: crate::config::ChannelMode,
  pub local: String,
  pub remote: String,
  /// Live listener only. SSH confirms the reverse port but not the server bind policy.
  pub listener: Option<crate::config::Endpoint>,
  pub health: ChannelHealth,
  pub session: Option<SessionDiagnostics>,
}

/// Service manager that manages all SSH channels
pub struct ServiceManager {
  config: AppConfig,
  state: Arc<Mutex<ServiceState>>,
  managers: Arc<Mutex<Vec<SshManager>>>,
}

pub(crate) fn same_ssh_route(left: &ChannelConfig, right: &ChannelConfig) -> bool {
  left.host == right.host
    && left.port == right.port
    && left.username == right.username
    && left.auth == right.auth
    && left.proxy_jumps == right.proxy_jumps
}

#[derive(PartialEq)]
enum RemoteBind<'a> {
  Tcp(u16),
  Unix(&'a str),
}

fn remote_bind(config: &ChannelConfig) -> Option<RemoteBind<'_>> {
  match config.params {
    ChannelTypeParams::Relay { ref remote, .. } if remote.port != 0 => {
      Some(RemoteBind::Tcp(remote.port))
    }
    ChannelTypeParams::Stream {
      direction: Direction::RemoteToLocal,
      ref remote,
      ..
    } => remote
      .unix_path()
      .map(RemoteBind::Unix)
      .or_else(|| (remote.port != 0).then_some(RemoteBind::Tcp(remote.port))),
    ChannelTypeParams::ReverseProxy {
      remote_bind_port, ..
    }
    | ChannelTypeParams::ForwardedTcpIp {
      remote_bind_port, ..
    } if remote_bind_port != 0 => Some(RemoteBind::Tcp(remote_bind_port)),
    _ => None,
  }
}

fn can_share_session(group: &[ChannelConfig], candidate: &ChannelConfig) -> bool {
  same_ssh_route(&group[0], candidate)
    && remote_bind(candidate).is_none_or(|bind| {
      group
        .iter()
        .all(|existing| remote_bind(existing).as_ref() != Some(&bind))
    })
}

pub(crate) fn group_channels(channels: Vec<ChannelConfig>) -> Result<Vec<Vec<ChannelConfig>>> {
  let mut groups: Vec<Vec<ChannelConfig>> = Vec::new();

  // ponytail: O(n²) startup grouping; use a hash key if channel counts become large.
  for channel in channels {
    // A server that unlinks existing sockets on bind could silently steal
    // traffic from another session, even when authentication differs.
    if let Some(RemoteBind::Unix(path)) = remote_bind(&channel)
      && let Some(other) = groups.iter().flatten().find(|other| {
        other.host == channel.host
          && other.port == channel.port
          && other.username == channel.username
          && other.proxy_jumps == channel.proxy_jumps
          && remote_bind(other) == Some(RemoteBind::Unix(path))
      })
    {
      return Err(AppError::Config(format!(
        "remote Unix listener conflict on {path}: channels '{}' and '{}'",
        other.name, channel.name
      )));
    }
    match groups
      .iter_mut()
      .find(|group| can_share_session(group, &channel))
    {
      Some(group) => group.push(channel),
      None => groups.push(vec![channel]),
    }
  }

  // Route exits are session dependencies, never additional public channels.
  let exits: Vec<_> = groups
    .iter()
    .flatten()
    .filter_map(|c| match &c.params {
      ChannelTypeParams::Relay { via, .. } => Some(via.as_ref().clone()),
      _ => None,
    })
    .collect();
  for exit in exits {
    if let Some(group) = groups.iter_mut().find(|g| same_ssh_route(&g[0], &exit)) {
      if !group
        .iter()
        .any(|c| matches!(c.params, ChannelTypeParams::RelayExit))
      {
        group.push(exit);
      }
    } else {
      groups.push(vec![exit]);
    }
  }
  Ok(groups)
}

impl ServiceManager {
  /// Create a new service manager
  pub fn new(config: AppConfig) -> Self {
    Self {
      config,
      state: Arc::new(Mutex::new(ServiceState::Stopped)),
      managers: Arc::new(Mutex::new(Vec::new())),
    }
  }

  /// Start the service
  pub async fn start(&self) -> Result<()> {
    self.config.checked_web_port()?;

    let mut state = self.state.lock().await;

    if *state != ServiceState::Stopped {
      return Err(AppError::Service(format!(
        "Service is not stopped (current state: {:?})",
        *state
      )));
    }

    *state = ServiceState::Starting;
    drop(state);

    info!("Starting SSH Channels Hub service");

    // Check port availability before starting channels
    let binds_to_check: Vec<(String, u16)> = self
      .config
      .active_channels()
      .filter_map(|conn| conn.local_listen_bind())
      .collect();

    if !binds_to_check.is_empty() {
      info!(
        "Checking port availability for {} bind(s)",
        binds_to_check.len()
      );
      match check_ports(&binds_to_check).await {
        Ok(occupied) => {
          if !occupied.is_empty() {
            let listing = self
              .config
              .active_channels()
              .filter_map(|channel| {
                let bind = channel.local_listen_bind()?;
                occupied.contains(&bind).then(|| {
                  ui::single_line(&format!(
                    "{} ({})",
                    channel.name,
                    crate::config::Endpoint::tcp(&bind.0, bind.1)
                  ))
                })
              })
              .collect::<Vec<_>>()
              .join(", ");
            let error_msg = format!(
              "Address(es) already in use: {listing}. {}",
              crate::diagnostic::PORT_BUSY
            );
            error!(occupied = %listing, "Port check failed");
            let mut state = self.state.lock().await;
            *state = ServiceState::Error(error_msg.clone());
            return Err(AppError::Service(error_msg));
          }
          info!("All ports are available");
        }
        Err(e) => {
          warn!(error = ?e, "Failed to check port availability, continuing anyway");
          // Continue even if port check fails (might be a permission issue)
        }
      }
    }

    let mut managers = Vec::new();
    let mut errors = Vec::new();

    let channels = self
      .config
      .build_channels()
      .map_err(|e| AppError::Service(format!("Failed to build channels: {}", e)))?;

    info!("Found {} channel(s) to start", channels.len());

    let groups = match group_channels(channels) {
      Ok(groups) => groups,
      Err(error) => {
        *self.state.lock().await = ServiceState::Error(error.to_string());
        return Err(error);
      }
    };
    let pending: Vec<_> = groups
      .iter()
      .map(|group| SshManager::new(group.clone(), self.config.reconnection.clone()))
      .collect();
    for manager in &pending {
      manager.link_exits(&pending)?;
    }
    for (channel_group, mut manager) in groups.into_iter().zip(pending) {
      match manager.start().await {
        Ok(_) => {
          for channel_config in &channel_group {
            match &channel_config.params {
              ChannelTypeParams::RelayExit => continue,
              ChannelTypeParams::Relay {
                remote,
                target,
                via,
              } => ui::success(ui::single_line(&format!(
                "{}  {}:{remote} → {target} via {}",
                channel_config.name, channel_config.hostname, via.hostname
              ))),
              ChannelTypeParams::Stream {
                direction,
                local,
                remote,
              } => {
                let arrow = ui::direction_arrow(*direction);
                ui::success(format!(
                  "{}  {local} {arrow} {remote}  via {}@{}",
                  channel_config.name, channel_config.username, channel_config.host
                ));
              }
              ChannelTypeParams::ReverseProxy {
                mode,
                remote_bind_host,
                remote_bind_port,
              } => {
                ui::success(format!(
                  "{}  remote {}:{} ← {}  via {}@{}",
                  channel_config.name,
                  remote_bind_host,
                  remote_bind_port,
                  mode.label(),
                  channel_config.username,
                  channel_config.host
                ));
              }
              ChannelTypeParams::ForwardedTcpIp {
                remote_bind_host,
                remote_bind_port,
                local_connect_host,
                local_connect_port,
                ..
              } => {
                let remote = format!("{}:{}", remote_bind_host, remote_bind_port);
                let local_dest = format!("{}:{}", local_connect_host, local_connect_port);
                ui::success(format!(
                  "{}  remote {} ← local {}  via {}@{}",
                  channel_config.name,
                  remote,
                  local_dest,
                  channel_config.username,
                  channel_config.host
                ));
              }
              ChannelTypeParams::DirectTcpIp {
                listen_host,
                local_port,
                dest_host,
                dest_port,
              } => {
                ui::success(format!(
                  "{}  local {}:{} → remote {}:{}  via {}@{}",
                  channel_config.name,
                  listen_host,
                  local_port,
                  dest_host,
                  dest_port,
                  channel_config.username,
                  channel_config.host
                ));
              }
            }

            info!(channel = %channel_config.name, "Started SSH manager");
          }
          managers.push(manager);
        }
        Err(e) => {
          for channel_config in &channel_group {
            ui::fail(format!("{} — {}", channel_config.name, e));
            error!(
                channel = %channel_config.name,
                error = ?e,
                "Failed to start SSH manager"
            );
            errors.push(format!("{}: {}", channel_config.name, e));
          }
        }
      }
    }

    let mut state = self.state.lock().await;
    let mut managers_guard = self.managers.lock().await;
    *managers_guard = managers;

    let active = managers_guard
      .iter()
      .map(SshManager::channel_count)
      .sum::<usize>();
    let total = active + errors.len();

    if errors.is_empty() {
      *state = ServiceState::Running;
      println!();
      ui::success(format!(
        "Service started — {}/{} channel(s) active.",
        active, total
      ));
      info!("Service started successfully");
      Ok(())
    } else if managers_guard.is_empty() {
      *state = ServiceState::Error(format!("All channels failed: {}", errors.join(", ")));
      println!();
      ui::fail(format!(
        "Service failed to start — all {} channel(s) errored.",
        errors.len()
      ));
      Err(AppError::Service(format!(
        "Failed to start any channels: {}",
        errors.join(", ")
      )))
    } else {
      *state = ServiceState::Running;
      println!();
      ui::warn(format!(
        "Service started with errors — {} active, {} failed.",
        active,
        errors.len()
      ));
      warn!(
          errors = %errors.join(", "),
          "Service started with some channel failures"
      );
      Ok(())
    }
  }

  /// Stop the service
  pub async fn stop(&self) -> Result<()> {
    let mut state = self.state.lock().await;

    if *state != ServiceState::Running {
      return Err(AppError::Service(format!(
        "Service is not running (current state: {:?})",
        *state
      )));
    }

    *state = ServiceState::Stopping;
    drop(state);

    info!("Stopping SSH Channels Hub service");

    let mut managers = self.managers.lock().await;
    let mut errors = Vec::new();

    for manager in managers.iter_mut() {
      if let Err(e) = manager.stop().await {
        error!(error = ?e, "Failed to stop SSH manager");
        errors.push(e.to_string());
      }
    }

    managers.clear();

    let mut state = self.state.lock().await;
    *state = ServiceState::Stopped;

    if errors.is_empty() {
      info!("Service stopped successfully");
      Ok(())
    } else {
      warn!(errors = %errors.join(", "), "Service stopped with some errors");
      Ok(())
    }
  }

  // /// Restart the service
  // pub async fn restart(&self) -> Result<()> {
  //     info!("Restarting SSH Channels Hub service");
  //     self.stop().await?;
  //     tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
  //     self.start().await
  // }

  /// Get service status — walks every running `SshManager` and snapshots its
  /// live health, so `status` reflects what's actually connected (not just
  /// what's been spawned).
  pub async fn status(&self) -> ServiceStatus {
    let state = self.state.lock().await.clone();
    let managers = self.managers.lock().await;
    let channels: Vec<ChannelStatus> = managers.iter().flat_map(SshManager::snapshots).collect();
    ServiceStatus { state, channels }
  }
}

/// Service status information
#[derive(Debug, Clone)]
pub struct ServiceStatus {
  pub state: ServiceState,
  pub channels: Vec<ChannelStatus>,
}

impl ServiceStatus {
  pub fn listener_port(&self, name: &str) -> Result<u16> {
    let mut rows = self.channels.iter().filter(|row| row.name == name);
    let row = rows
      .next()
      .ok_or_else(|| AppError::Service(format!("Unknown channel {name}")))?;
    if rows.next().is_some() {
      return Err(AppError::Service(format!("Ambiguous channel {name}")));
    }
    if self.state != ServiceState::Running || !row.health.is_connected() {
      return Err(AppError::Service(format!(
        "Channel {name} is not connected"
      )));
    }
    row
      .listener
      .as_ref()
      .filter(|l| l.unix_path().is_none() && l.port != 0)
      .map(|l| l.port)
      .ok_or_else(|| AppError::Service(format!("No live TCP listener port for {name}")))
  }

  /// Count of channels currently in `Connected` health.
  pub fn connected_count(&self) -> usize {
    self
      .channels
      .iter()
      .filter(|c| c.health.is_connected())
      .count()
  }

  /// Total channels known to the service.
  pub fn total_count(&self) -> usize {
    self.channels.len()
  }
}

impl std::fmt::Display for ServiceStatus {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(
      f,
      "State: {:?}, Channels: {}/{}",
      self.state,
      self.connected_count(),
      self.total_count()
    )
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::config::AuthConfig;
  use std::path::PathBuf;

  fn channel(name: &str, host: &str, key: &str, local_port: u16) -> ChannelConfig {
    ChannelConfig {
      gateway_timeouts: Default::default(),
      name: name.into(),
      hostname: "server".into(),
      host: host.into(),
      port: 22,
      username: "alice".into(),
      auth: AuthConfig::Key {
        key_path: PathBuf::from(key),
        passphrase: None,
      },
      params: ChannelTypeParams::DirectTcpIp {
        listen_host: "127.0.0.1".into(),
        local_port,
        dest_host: "db.internal".into(),
        dest_port: 5432,
      },
      proxy_jumps: Vec::new(),
    }
  }

  #[test]
  fn relays_share_compatible_exits_but_not_conflicting_reverse_ports() {
    let relay = |name: &str, key: &str, port| {
      let mut entry = channel(name, "entry", "/entry", 0);
      let mut via = channel(name, "exit", key, 0);
      via.params = ChannelTypeParams::RelayExit;
      entry.params = ChannelTypeParams::Relay {
        via: Box::new(via),
        remote: crate::config::Endpoint::tcp("127.0.0.1", port),
        target: crate::config::Endpoint::tcp("db.internal", 5432),
      };
      entry
    };
    let groups = group_channels(vec![
      relay("a", "/a", 1024),
      relay("b", "/a", 1024),
      relay("c", "/b", 1025),
    ])
    .unwrap();
    // Two entry sessions plus one exit per credential set.
    assert_eq!(groups.len(), 4);
    let managers: Vec<_> = groups
      .into_iter()
      .map(|g| SshManager::new(g, Default::default()))
      .collect();
    for m in &managers {
      m.link_exits(&managers).unwrap();
    }
    assert_eq!(managers.iter().flat_map(SshManager::snapshots).count(), 3);
  }

  #[test]
  fn duplicate_remote_sockets_cannot_replace_each_other() {
    let mut route = channel("first", "server", "/key-a", 8080);
    route.params = ChannelTypeParams::Stream {
      direction: Direction::RemoteToLocal,
      remote: serde_json::from_str(r#""unix:/run/web.sock""#).unwrap(),
      local: crate::config::Endpoint::tcp("localhost", 8080),
    };
    let mut other = route.clone();
    other.name = "second".into();
    assert!(group_channels(vec![route.clone(), other.clone()]).is_err());
    other.host = "another".into();
    assert_eq!(group_channels(vec![route, other]).unwrap().len(), 2);
  }

  #[test]
  fn groups_only_channels_with_the_same_ssh_route() {
    let mut duplicate_remote_port = channel("duplicate-remote", "server", "/key-a", 28080);
    duplicate_remote_port.params = ChannelTypeParams::ForwardedTcpIp {
      remote_bind_host: "0.0.0.0".into(),
      remote_bind_port: 8080,
      local_connect_host: "127.0.0.1".into(),
      local_connect_port: 8080,
      mode: crate::config::ChannelMode::Tcp,
    };
    let mut first_remote = duplicate_remote_port.clone();
    first_remote.params = ChannelTypeParams::ReverseProxy {
      mode: crate::config::ChannelMode::Socks5,
      remote_bind_host: "127.0.0.1".into(),
      remote_bind_port: 8080,
    };
    first_remote.name = "first-remote".into();

    let groups = group_channels(vec![
      channel("db", "server", "/key-a", 15432),
      channel("web", "server", "/key-a", 18080),
      first_remote,
      duplicate_remote_port,
      channel("other-auth", "server", "/key-b", 25432),
      channel("other-host", "backup", "/key-a", 35432),
    ])
    .unwrap();

    assert_eq!(groups.len(), 4);
    assert_eq!(groups[0].len(), 3);
    assert_eq!(groups[0][0].name, "db");
    assert_eq!(groups[0][1].name, "web");
    assert_eq!(groups[0][2].name, "first-remote");
    assert_eq!(groups[1][0].name, "duplicate-remote");
  }

  #[tokio::test]
  async fn start_rejects_duplicate_local_listeners_before_building_channels() {
    let config: AppConfig = toml::from_str(
      r#"
[[channels]]
name = "first"
hostname = "missing"
direction = "local->remote"
local = "9090"
remote = "80"

[[channels]]
name = "second"
hostname = "missing"
direction = "local->remote"
local = "9090"
remote = "81"
"#,
    )
    .unwrap();

    let error = ServiceManager::new(config).start().await.unwrap_err();
    assert!(error.to_string().contains("local listener conflict"));
  }

  #[tokio::test]
  async fn mixed_listeners_do_not_hide_a_busy_port() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    for other in ["[::1]:0", "localhost:0"] {
      let config: AppConfig = toml::from_str(&format!(
        r#"
[[channels]]
name="busy\nname"
hostname="missing"
direction="local->remote"
local="{addr}"
remote="80"

[[channels]]
name="other"
hostname="missing"
direction="local->remote"
local="{other}"
remote="81"
"#
      ))
      .unwrap();
      let err = ServiceManager::new(config)
        .start()
        .await
        .unwrap_err()
        .to_string();
      assert!(
        err.contains("PORT_IN_USE") && err.contains(&format!("busy�name ({addr})")),
        "{err}"
      );
      assert!(!err.contains("other ("));
    }
  }
}
