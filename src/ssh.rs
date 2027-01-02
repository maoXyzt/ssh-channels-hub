mod jump_stream;
mod local;
#[cfg(unix)]
pub use local::unix::check_unix_listener;
mod metrics;
mod retry;
mod traffic;
use metrics::Metrics;
use traffic::Traffic;

use crate::config::{
  AuthConfig, ChannelConfig, ChannelMode, ChannelTypeParams, Direction, Endpoint, JumpHopConfig,
  ReconnectionConfig,
};
use crate::error::{AppError, Result};
use crate::http_gateway::{GatewayMetrics, HttpGateway, SessionGateways};
use crate::service::{ChannelActivity, ChannelEvent, ChannelHealth, ChannelStatus};
use crate::ssh_config;
use jump_stream::JumpStream;
use retry::{EXHAUSTED_RETRY_MAX_DELAY, exhausted_retry_backoff, jittered_retry_delay};
use russh::keys::{Algorithm, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::*;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
#[cfg(test)]
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, oneshot, watch};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

const MAX_SESSION_RELAYS: usize = 1024;
const LATE_REPLY_GRACE: Duration = Duration::from_secs(45);
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);

// ponytail: one global permit favors server safety; use per-route semaphores if
// unrelated hosts need parallel handshakes.
static SSH_HANDSHAKE_LIMIT: Semaphore = Semaphore::const_new(1);

// Both target and jump hosts use pinned public keys. We do not trust certificate authorities.
fn plain_host_key(
  identity: &PublicKeyOrCertificate,
) -> std::result::Result<&keys::PublicKey, russh::Error> {
  match identity {
    PublicKeyOrCertificate::PublicKey { key, .. } => Ok(key),
    PublicKeyOrCertificate::Certificate(_) => Err(russh::Error::UnknownKey),
  }
}

fn check_known_host_key(
  host: &str,
  port: u16,
  server_public_key: &keys::PublicKey,
  known_hosts_path: Option<&Path>,
) -> std::result::Result<bool, keys::Error> {
  let path = known_hosts_path.ok_or(keys::Error::NoHomeDir)?;
  keys::check_known_hosts_path(host, port, server_public_key, path)
}

/// SSH client handler for ProxyJump hops.
///
/// Uses the jump hop's resolved host and port for strict `known_hosts`
/// verification. There is no trust-on-first-use because this is a
/// non-interactive daemon.
#[derive(Clone)]
struct JumpClientHandler {
  alias: String,
  host: String,
  port: u16,
}

impl client::Handler for JumpClientHandler {
  type Error = russh::Error;

  async fn check_server_key(
    &mut self,
    identity: &PublicKeyOrCertificate,
  ) -> std::result::Result<bool, Self::Error> {
    let server_public_key = plain_host_key(identity)?;
    let home = dirs::home_dir();
    let known_hosts_path = ssh_config::default_known_hosts_path();
    let known_hosts_path_display = known_hosts_path
      .as_ref()
      .map(|p| p.display().to_string())
      .unwrap_or_else(|| "<home-not-found>".to_string());
    let env_home = std::env::var("HOME").unwrap_or_else(|_| "<unset>".to_string());
    let server_key_algorithm = server_public_key.algorithm();
    let server_key_fingerprint = server_public_key.fingerprint(HashAlg::Sha256);

    match &known_hosts_path {
      Some(path) => match keys::known_hosts::known_host_keys_path(&self.host, self.port, path) {
        Ok(keys) => {
          let recorded_keys: Vec<String> = keys
            .iter()
            .map(|(line, key)| {
              format!(
                "line {}: {} {}",
                line,
                key.algorithm(),
                key.fingerprint(HashAlg::Sha256)
              )
            })
            .collect();
          debug!(
            alias = %self.alias,
            host = %self.host,
            port = self.port,
            env_home = %env_home,
            home = ?home,
            known_hosts = %known_hosts_path_display,
            server_key_algorithm = %server_key_algorithm,
            server_key_fingerprint = %server_key_fingerprint,
            known_hosts_matches = recorded_keys.len(),
            recorded_keys = ?recorded_keys,
            "Checking ProxyJump server key against known_hosts"
          );
        }
        Err(e) => {
          debug!(
            alias = %self.alias,
            host = %self.host,
            port = self.port,
            env_home = %env_home,
            home = ?home,
            known_hosts = %known_hosts_path_display,
            server_key_algorithm = %server_key_algorithm,
            server_key_fingerprint = %server_key_fingerprint,
            error = ?e,
            "Failed to inspect known_hosts before ProxyJump server key check"
          );
        }
      },
      None => {
        debug!(
          alias = %self.alias,
          host = %self.host,
          port = self.port,
          env_home = %env_home,
          server_key_algorithm = %server_key_algorithm,
          server_key_fingerprint = %server_key_fingerprint,
          "Cannot inspect known_hosts before ProxyJump server key check because home directory was not found"
        );
      }
    }

    match check_known_host_key(
      &self.host,
      self.port,
      server_public_key,
      known_hosts_path.as_deref(),
    ) {
      Ok(true) => Ok(true),
      Ok(false) => {
        error!(
          alias = %self.alias,
          host = %self.host,
          port = self.port,
          env_home = %env_home,
          home = ?home,
          known_hosts = %known_hosts_path_display,
          server_key_algorithm = %server_key_algorithm,
          server_key_fingerprint = %server_key_fingerprint,
          "ProxyJump host not in known_hosts; refusing. Run \
           `ssh-keyscan -p {} {} >> ~/.ssh/known_hosts` or `ssh {}` once \
           to trust it.",
          self.port, self.host, self.alias
        );
        Ok(false)
      }
      Err(keys::Error::KeyChanged { line }) => {
        error!(
          alias = %self.alias,
          host = %self.host,
          port = self.port,
          known_hosts_line = line,
          env_home = %env_home,
          home = ?home,
          known_hosts = %known_hosts_path_display,
          server_key_algorithm = %server_key_algorithm,
          server_key_fingerprint = %server_key_fingerprint,
          "ProxyJump host key changed since last contact (possible MITM). \
           Refusing. Verify out-of-band, then remove the stale line from \
           ~/.ssh/known_hosts."
        );
        Ok(false)
      }
      Err(e) => {
        error!(
          alias = %self.alias,
          host = %self.host,
          port = self.port,
          env_home = %env_home,
          home = ?home,
          known_hosts = %known_hosts_path_display,
          server_key_algorithm = %server_key_algorithm,
          server_key_fingerprint = %server_key_fingerprint,
          error = ?e,
          "known_hosts check failed for ProxyJump"
        );
        Ok(false)
      }
    }
  }
}

/// Session-scoped owner of incoming relays and the disconnect notification.
struct ClientHandler {
  channels: String,
  host: String,
  port: u16,
  via: String,
  reverse_routes: watch::Receiver<ReverseRoutes>,
  session_cancel: CancellationToken,
  ended: Option<oneshot::Sender<client::DisconnectReason<russh::Error>>>,
  slots: Arc<Semaphore>,
  reverse_tasks: JoinSet<()>,
  metrics: Metrics,
}

#[derive(Clone)]
enum ReverseTarget {
  Proxy(ChannelMode),
  Fixed(Endpoint),
  Relay(ChannelCell, Endpoint),
  HttpGateway(Box<HttpGateway>),
}

#[derive(Clone)]
struct ReverseDestination {
  traffic: Traffic,
  channel_name: String,
  target: ReverseTarget,
}

impl ReverseDestination {
  async fn connect(&self) -> std::io::Result<local::LocalStream> {
    match &self.target {
      ReverseTarget::Fixed(endpoint) => {
        tokio::time::timeout(OPEN_TIMEOUT, local::connect(endpoint))
          .await
          .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))?
      }
      ReverseTarget::Relay(..) | ReverseTarget::Proxy(_) | ReverseTarget::HttpGateway(_) => {
        Err(std::io::Error::new(
          std::io::ErrorKind::Unsupported,
          "Expected a fixed destination",
        ))
      }
    }
  }

  async fn relay(self, channel: russh::Channel<russh::client::Msg>) {
    match self.target.clone() {
      ReverseTarget::Relay(..) => unreachable!("relay handed to the exit before acceptance"),
      ReverseTarget::Fixed(_) => match self.connect().await {
        Ok(mut stream) => {
          let mut channel_stream = self.traffic.track(channel.into_stream());
          if let Err(error) = tokio::io::copy_bidirectional(&mut stream, &mut channel_stream).await
          {
            debug!(channel = %self.channel_name, error = ?error, "Reverse relay ended");
          }
        }
        Err(error) => {
          error!(
            channel = %self.channel_name,
            local = %self.local_addr(),
            error = ?error,
            "Failed to connect to local address for forwarded-tcpip"
          );
        }
      },
      ReverseTarget::Proxy(mode) => {
        // Stream shutdown only sends EOF. Keep the channel until the relay
        // finishes so a half-close still allows traffic in the other direction.
        let mut channel = channel;
        let relay = async {
          let writer = channel.make_writer();
          let mut incoming = self
            .traffic
            .track(tokio::io::join(channel.make_reader(), writer));
          crate::proxy::serve(&mut incoming, mode).await
        };
        if let Err(error) = relay.await {
          debug!(channel = %self.channel_name, %error, "Proxy connection ended");
        }
        if let Err(error) = channel.close().await {
          debug!(channel = %self.channel_name, %error, "Failed to close proxy channel");
        }
      }
      ReverseTarget::HttpGateway(gateway) => {
        if let Err(error) = gateway
          .serve_connection(
            self.traffic.track(channel.into_stream()),
            self.channel_name.clone(),
          )
          .await
        {
          debug!(channel = %self.channel_name, error = ?error, "HTTP gateway connection ended");
        }
      }
    }
  }

  fn local_addr(&self) -> String {
    match &self.target {
      ReverseTarget::Fixed(endpoint) => endpoint.to_string(),
      ReverseTarget::Relay(_, endpoint) => format!("{endpoint} via SSH"),
      ReverseTarget::Proxy(mode) => mode.label().into(),
      ReverseTarget::HttpGateway(_) => "HTTP gateway".to_string(),
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ReverseBind {
  Tcp(u32),
  Unix(String),
}

type ReverseRoutes = HashMap<ReverseBind, ReverseDestination>;

fn channel_names(configs: &[ChannelConfig]) -> String {
  configs
    .iter()
    .map(|config| config.name.as_str())
    .collect::<Vec<_>>()
    .join(", ")
}

fn proxy_jump_route(proxy_jumps: &[JumpHopConfig]) -> String {
  if proxy_jumps.is_empty() {
    "direct".to_string()
  } else {
    proxy_jumps
      .iter()
      .map(|hop| hop.alias.as_str())
      .collect::<Vec<_>>()
      .join(" -> ")
  }
}

impl client::Handler for ClientHandler {
  type Error = russh::Error;

  async fn check_server_key(
    &mut self,
    identity: &PublicKeyOrCertificate,
  ) -> std::result::Result<bool, Self::Error> {
    let server_public_key = plain_host_key(identity)?;
    let known_hosts_path = ssh_config::default_known_hosts_path();
    let known_hosts_path_display = known_hosts_path
      .as_ref()
      .map(|path| path.display().to_string())
      .unwrap_or_else(|| "<home-not-found>".to_string());
    let server_key_algorithm = server_public_key.algorithm();
    let server_key_fingerprint = server_public_key.fingerprint(HashAlg::Sha256);

    match check_known_host_key(
      &self.host,
      self.port,
      server_public_key,
      known_hosts_path.as_deref(),
    ) {
      Ok(true) => Ok(true),
      Ok(false) => {
        error!(
          channels = %self.channels,
          host = %self.host,
          port = self.port,
          via = %self.via,
          known_hosts = %known_hosts_path_display,
          server_key_algorithm = %server_key_algorithm,
          server_key_fingerprint = %server_key_fingerprint,
          "SSH target key is not trusted; refusing. Verify the fingerprint, then run \
           `ssh-keyscan -p {} {} >> ~/.ssh/known_hosts`.",
          self.port, self.host
        );
        Ok(false)
      }
      Err(keys::Error::KeyChanged { line }) => {
        error!(
          channels = %self.channels,
          host = %self.host,
          port = self.port,
          via = %self.via,
          known_hosts = %known_hosts_path_display,
          known_hosts_line = line,
          server_key_algorithm = %server_key_algorithm,
          server_key_fingerprint = %server_key_fingerprint,
          "SSH target host key changed; refusing. Verify the fingerprint out-of-band, \
           then remove the stale known_hosts line."
        );
        Ok(false)
      }
      Err(error) => {
        error!(
          channels = %self.channels,
          host = %self.host,
          port = self.port,
          via = %self.via,
          known_hosts = %known_hosts_path_display,
          server_key_algorithm = %server_key_algorithm,
          server_key_fingerprint = %server_key_fingerprint,
          error = ?error,
          "SSH target known_hosts check failed"
        );
        Ok(false)
      }
    }
  }

  async fn kex_done(
    &mut self,
    _: Option<&[u8]>,
    names: &russh::Names,
    _: &mut client::Session,
  ) -> std::result::Result<(), Self::Error> {
    self.metrics.negotiated(names);
    Ok(())
  }

  async fn disconnected(
    &mut self,
    reason: client::DisconnectReason<Self::Error>,
  ) -> std::result::Result<(), Self::Error> {
    if let Some(ended) = self.ended.take() {
      let _ = ended.send(reason);
    }
    Ok(())
  }

  async fn server_channel_open_forwarded_tcpip(
    &mut self,
    channel: russh::Channel<russh::client::Msg>,
    _connected_address: &str,
    connected_port: u32,
    _originator_address: &str,
    _originator_port: u32,
    reply: client::ChannelOpenHandle,
    _session: &mut russh::client::Session,
  ) -> std::result::Result<(), Self::Error> {
    self
      .forward(channel, ReverseBind::Tcp(connected_port), reply)
      .await
  }

  async fn server_channel_open_forwarded_streamlocal(
    &mut self,
    channel: russh::Channel<client::Msg>,
    socket_path: &str,
    reply: client::ChannelOpenHandle,
    _session: &mut client::Session,
  ) -> std::result::Result<(), Self::Error> {
    self
      .forward(channel, ReverseBind::Unix(socket_path.into()), reply)
      .await
  }
}

impl ClientHandler {
  async fn forward(
    &mut self,
    channel: russh::Channel<client::Msg>,
    bind: ReverseBind,
    reply: client::ChannelOpenHandle,
  ) -> std::result::Result<(), russh::Error> {
    while let Some(result) = self.reverse_tasks.try_join_next() {
      if let Err(error) = result {
        warn!(%error, "Reverse relay task failed");
      }
    }
    let Ok(slot) = self.slots.clone().try_acquire_owned() else {
      reply.reject(ChannelOpenFailure::ResourceShortage).await;
      return Ok(());
    };
    // russh may dispatch a channel before tcpip_forward's caller resumes.
    // Wait outside the event loop until registration succeeds or setup ends.
    let mut routes = self.reverse_routes.clone();
    let cancel = self.session_cancel.clone();
    let metrics = self.metrics.clone();
    self.reverse_tasks.spawn(async move {
      let entry_slot = slot;
      let destination = tokio::select! {
        _ = cancel.cancelled() => return,
        _ = tokio::time::sleep(OPEN_TIMEOUT) => None,
        result = routes.wait_for(|map| map.contains_key(&bind)) =>
          result.ok().and_then(|map| map.get(&bind).cloned()),
      };
      let Some(destination) = destination else {
        error!(?bind, "No destination registered for reverse channel");
        reply
          .reject(ChannelOpenFailure::AdministrativelyProhibited)
          .await;
        return;
      };
      if let ReverseTarget::Relay(exit, target) = destination.target {
        let live = exit.lock().unwrap_or_else(|e| e.into_inner()).live.clone();
        let Some(live) = live else {
          reply.reject(ChannelOpenFailure::ConnectFailed).await;
          return;
        };
        let Ok(permit) = live.reserve(entry_slot.semaphore()) else {
          reply.reject(ChannelOpenFailure::ResourceShortage).await;
          return;
        };
        let Ok(queue) = live.requests.try_reserve() else {
          reply.reject(ChannelOpenFailure::ResourceShortage).await;
          return;
        };
        // The exit may disappear with a queued or never-polled request.
        // Give it close-on-drop ownership before confirming on the entry.
        let stream = channel.into_stream();
        reply.accept().await;
        queue.send(ExitRequest {
          stream,
          entry_cancel: cancel,
          _entry_slot: entry_slot,
          _exit_slot: permit,
          _active: metrics.active_relay(),
          route: DirectRoute {
            name: destination.channel_name,
            dest: target,
            traffic: destination.traffic,
          },
        });
        return;
      }
      reply.accept().await;
      let _active = metrics.active_relay();
      tokio::select! {
        _ = cancel.cancelled() => {},
        _ = destination.relay(channel) => {},
      }
    });
    Ok(())
  }
}

/// SSH connection manager
pub struct SshManager {
  metrics: watch::Sender<Metrics>,
  configs: Vec<ChannelConfig>,
  reconnection_config: ReconnectionConfig,
  worker: Option<tokio::task::JoinHandle<()>>,
  shutdown: Option<tokio_util::sync::DropGuard>,
  /// Live channel health, shared with the spawned connection-group loop. Uses
  /// `std::sync::Mutex` because we only hold the lock for state writes
  /// and release the lock before any `.await`.
  health: Vec<ChannelCell>,
}

impl SshManager {
  /// Create a manager for channels sharing one SSH route and session.
  pub fn new(configs: Vec<ChannelConfig>, reconnection_config: ReconnectionConfig) -> Self {
    let health = configs
      .iter()
      .map(|_| Arc::new(StdMutex::new(ChannelRuntime::default())))
      .collect();
    Self {
      configs,
      reconnection_config,
      metrics: watch::Sender::new(Metrics::default()),
      worker: None,
      shutdown: None,
      health,
    }
  }

  pub fn channel_count(&self) -> usize {
    self
      .configs
      .iter()
      .filter(|c| !matches!(c.params, ChannelTypeParams::RelayExit))
      .count()
  }

  // Wire each logical relay to the matching manager before any workers start.
  pub(crate) fn link_exits(&self, managers: &[Self]) -> Result<()> {
    for (config, cell) in self.configs.iter().zip(&self.health) {
      if let ChannelTypeParams::Relay { via, .. } = &config.params {
        let exit = managers
          .iter()
          .flat_map(|m| m.configs.iter().zip(&m.health))
          .find(|(c, _)| {
            matches!(c.params, ChannelTypeParams::RelayExit)
              && crate::service::same_ssh_route(via, c)
          })
          .ok_or_else(|| AppError::Config("Missing relay exit manager".into()))?;
        exit
          .1
          .lock()
          .unwrap_or_else(|e| e.into_inner())
          .dependents
          .push(Arc::downgrade(cell));
        let mut state = cell.lock().unwrap_or_else(|e| e.into_inner());
        state.via = Some(exit.1.clone());
        state.exit_health = Some(ChannelHealth::Stopped);
      }
    }
    Ok(())
  }

  /// Snapshots for the `status` command: topology and live health per channel.
  pub fn snapshots(&self) -> impl Iterator<Item = ChannelStatus> + '_ {
    let session = self.metrics.borrow().snapshot();
    self
      .configs
      .iter()
      .zip(&self.health)
      .filter(|(config, _)| !matches!(config.params, ChannelTypeParams::RelayExit))
      .map(move |(config, health)| {
        let mut status = channel_status(config, health);
        if status.health.is_connected() {
          status.session = Some(session.clone());
        }
        status
      })
  }

  /// Start managing the shared SSH connection and its channels.
  pub async fn start(&mut self) -> Result<()> {
    let route = self
      .configs
      .first()
      .ok_or_else(|| AppError::Config("SSH manager requires at least one channel".into()))?;
    if self.worker.is_some() {
      return Err(AppError::Service("SSH manager already started".into()));
    }
    let cancel = CancellationToken::new();
    self.shutdown = Some(cancel.clone().drop_guard());

    let metrics = self.metrics.clone();
    let configs = self.configs.clone();
    let reconnection_config = self.reconnection_config.clone();
    let health = self.health.clone();
    let route_name = format!("{}@{}:{}", route.username, route.host, route.port);
    let channel_names = channel_names(&self.configs);

    set_all_health(&health, ChannelHealth::Connecting { attempt: 1 });

    self.worker = Some(tokio::spawn(async move {
      let initial_delay = Duration::from_secs(reconnection_config.initial_delay_secs)
        .clamp(Duration::from_secs(1), EXHAUSTED_RETRY_MAX_DELAY);
      let mut exhausted_backoff = exhausted_retry_backoff(initial_delay);
      let mut mark_stopped = false;
      let sockets = local::SocketFiles::default();
      let has_ever_connected = configs
        .iter()
        .map(|_| AtomicBool::new(false))
        .collect::<Vec<_>>();

      loop {
        let (attempt, result) = tokio::select! {
            _ = cancel.cancelled() => {
                mark_stopped = true;
                break;
            }
            result = Self::connect_and_manage_channels(
              &configs,
              &reconnection_config,
              cancel.clone(),
              health.clone(),
              &has_ever_connected,
              &metrics,
              &sockets,
            ) => result,
        };

        let error = match result {
          Ok(()) if cancel.is_cancelled() => {
            mark_stopped = true;
            break;
          }
          Ok(()) => {
            exhausted_backoff = exhausted_retry_backoff(initial_delay);
            let retry_delay = jittered_retry_delay(initial_delay, initial_delay);
            warn!(
              route = %route_name,
              backoff_ms = retry_delay.as_millis() as u64,
              "Established SSH session ended; starting a fresh retry cycle"
            );
            set_all_health(
              &health,
              ChannelHealth::Reconnecting {
                attempt: 1,
                last_error: metrics
                  .borrow()
                  .snapshot()
                  .last_disconnect
                  .unwrap_or_else(|| "SSH session ended".into()),
              },
            );
            tokio::select! {
              _ = cancel.cancelled() => {
                mark_stopped = true;
                break;
              }
              _ = tokio::time::sleep(retry_delay) => {}
            }
            set_all_health(&health, ChannelHealth::Connecting { attempt: 1 });
            continue;
          }
          Err(error) if !error.is_retryable() => {
            error!(
              channels = %channel_names,
              route = %route_name,
              error = ?error,
              "Permanent SSH error; automatic retries stopped"
            );
            let error_message = error.to_string();
            for channel_health in &health {
              set_failed_unless_already(channel_health, &error_message);
            }
            break;
          }
          Err(error) => error,
        };

        let retry_delay = exhausted_backoff
          .next()
          .expect("exhausted-cycle backoff is configured for unlimited retries");
        warn!(
          route = %route_name,
          backoff_ms = retry_delay.as_millis() as u64,
          error = %error,
          attempt,
          "Retry cycle exhausted; waiting before starting a new cycle"
        );
        set_all_health(
          &health,
          ChannelHealth::Reconnecting {
            attempt,
            last_error: error.to_string(),
          },
        );

        tokio::select! {
          _ = cancel.cancelled() => {
            mark_stopped = true;
            break;
          }
          _ = tokio::time::sleep(retry_delay) => {}
        }
        set_all_health(&health, ChannelHealth::Connecting { attempt: 1 });
      }

      sockets.cleanup().await;
      if mark_stopped {
        set_all_health(&health, ChannelHealth::Stopped);
      }
    }));

    Ok(())
  }

  /// Stop the SSH manager
  pub async fn stop(&mut self) -> Result<()> {
    drop(self.shutdown.take());
    if let Some(worker) = self.worker.take() {
      worker
        .await
        .map_err(|error| AppError::Service(format!("SSH worker failed: {error}")))?;
    }
    set_all_health(&self.health, ChannelHealth::Stopped);
    Ok(())
  }

  /// Connect and manage one SSH session shared by compatible channels.
  async fn connect_and_manage_channels(
    configs: &[ChannelConfig],
    reconnection_config: &ReconnectionConfig,
    cancel: CancellationToken,
    health: Vec<ChannelCell>,
    has_ever_connected: &[AtomicBool],
    metrics: &watch::Sender<Metrics>,
    sockets: &local::SocketFiles,
  ) -> (u32, Result<()>) {
    let route = configs
      .first()
      .expect("SshManager::start rejects empty channel groups");
    retry::run_cycle(
      retry::cycle_delays(reconnection_config),
      |attempt| {
        set_all_health(&health, ChannelHealth::Connecting { attempt });
        let current = metrics.borrow().next_session();
        metrics.send_replace(current.clone());
        let session = Self::establish_connection(
          configs,
          cancel.clone(),
          health.clone(),
          has_ever_connected,
          current,
          sockets,
        );
        async move {
          let result = session.await;
          sockets.cleanup().await;
          result
        }
      },
      |attempt, error, delay| {
        warn!(host = %route.host, port = route.port, attempt, backoff_ms = delay.as_millis() as u64,
          %error, "Connect attempt failed, will retry");
        set_all_health(
          &health,
          ChannelHealth::Reconnecting {
            attempt,
            last_error: error.to_string(),
          },
        );
      },
    )
    .await
  }

  /// Establish one SSH connection and serve every configured channel on it.
  async fn establish_connection(
    configs: &[ChannelConfig],
    cancel: CancellationToken,
    health: Vec<ChannelCell>,
    has_ever_connected: &[AtomicBool],
    metrics: Metrics,
    sockets: &local::SocketFiles,
  ) -> Result<()> {
    let route = configs
      .first()
      .expect("SshManager::start rejects empty channel groups");
    let via = proxy_jump_route(&route.proxy_jumps);
    if route.proxy_jumps.is_empty() {
      info!(
          host = %route.host,
          port = route.port,
          channels = configs.len(),
          "Establishing shared SSH connection"
      );
    } else {
      info!(
          host = %route.host,
          port = route.port,
          channels = configs.len(),
          via = %via,
          "Establishing shared SSH connection through ProxyJump chain"
      );
    }

    let (route_tx, reverse_routes) = watch::channel(HashMap::new());
    let session_cancel = cancel.child_token();
    let _session_guard = session_cancel.clone().drop_guard();
    let slots = Arc::new(Semaphore::new(MAX_SESSION_RELAYS));
    let (ended, mut disconnected) = oneshot::channel();
    let handler = ClientHandler {
      ended: Some(ended),
      slots: slots.clone(),
      reverse_tasks: JoinSet::new(),
      metrics: metrics.clone(),
      session_cancel: session_cancel.clone(),
      channels: channel_names(configs),
      host: route.host.clone(),
      port: route.port,
      via,
      reverse_routes,
    };
    let handshake_permit = SSH_HANDSHAKE_LIMIT
      .acquire()
      .await
      .map_err(|_| AppError::SshConnection("SSH handshake limiter closed".into()))?;
    // `jumps` stays alive for the terminal connection lifetime.
    let (jumps, mut session) = connect_via_chain(route, handler).await?;
    drop(handshake_permit);

    let gateways = SessionGateways::default();

    let mut pending = Vec::new();
    for ((config, channel_health), has_ever_connected) in
      configs.iter().zip(&health).zip(has_ever_connected)
    {
      if matches!(
        &config.params,
        ChannelTypeParams::ForwardedTcpIp { .. }
          | ChannelTypeParams::Relay { .. }
          | ChannelTypeParams::ReverseProxy { .. }
          | ChannelTypeParams::Stream {
            direction: Direction::RemoteToLocal,
            ..
          }
      ) {
        match register_reverse(
          &mut session,
          &gateways,
          config,
          has_ever_connected,
          channel_health,
        )
        .await
        {
          Ok(route) => pending.push((route, channel_health)),
          Err(error) if !error.is_retryable() => {
            error!(channel = %config.name, error = ?error, "Remote forward disabled");
            set_health(
              channel_health,
              ChannelHealth::Failed {
                error: error.to_string(),
              },
            );
          }
          Err(error) => return Err(error),
        }
      }
    }

    let routes = finalize_routes(pending);
    let active_reverse_forwards = routes.len();
    route_tx.send_replace(routes);
    drop(route_tx);
    let session = Arc::new(session);
    let (requests, mut incoming) = tokio::sync::mpsc::channel::<ExitRequest>(MAX_SESSION_RELAYS);
    let mut exit_tasks = JoinSet::new();
    let mut serves_exit = false;
    let mut channel_tasks = JoinSet::new();
    for (index, (config, channel_health)) in configs.iter().zip(&health).enumerate() {
      if matches!(config.params, ChannelTypeParams::RelayExit) {
        serves_exit = true;
        let mut state = channel_health.lock().unwrap_or_else(|e| e.into_inner());
        state.live = Some(LiveExit {
          requests: requests.clone(),
          slots: slots.clone(),
        });
        state.transition(ChannelHealth::Connected, None);
      }
      if let Some((listen, dest)) = direct_endpoints(&config.params) {
        match sockets
          .bind(&listen)
          .await
          .and_then(|listener| {
            let bound = match &listener {
              local::Listener::Tcp(socket) => {
                let addr = socket.local_addr()?;
                Endpoint::tcp(&addr.ip().to_string(), addr.port())
              }
              #[cfg(unix)]
              local::Listener::Unix(_) => listen.clone(),
            };
            Ok((listener, bound))
          })
          .map_err(|error| AppError::SshChannel(format!("Failed to bind {listen}: {error}")))
        {
          Ok((listener, bound)) => {
            info!(channel=%config.name,%listen,%bound,"Local listener started");
            publish_listener(channel_health, bound);
            let metrics = metrics.clone();
            let slots = slots.clone();
            let session = session.clone();
            let route = DirectRoute {
              name: config.name.clone(),
              dest,
              traffic: channel_traffic(channel_health),
            };
            let cancel = cancel.clone();
            channel_tasks.spawn(async move {
              (
                index,
                run_direct_listener(session, route, cancel, listener, slots, metrics).await,
              )
            });
          }
          Err(error) if !error.is_retryable() => {
            error!(channel = %config.name, error = ?error, "Local forward disabled");
            set_health(
              channel_health,
              ChannelHealth::Failed {
                error: error.to_string(),
              },
            );
          }
          Err(error) => return Err(error),
        }
      }
    }

    if !serves_exit && active_reverse_forwards == 0 && channel_tasks.is_empty() {
      return Err(AppError::SshChannel(
        "No channels could be started on the shared SSH session".into(),
      ));
    }

    let probe = metrics.probe(&session);
    tokio::pin!(probe);
    loop {
      tokio::select! {
        Some(request) = incoming.recv(), if serves_exit => {
          let session = session.clone();
          let metrics = metrics.clone();
          exit_tasks.spawn(request.serve(session,metrics));
        }
        Some(result) = exit_tasks.join_next(), if !exit_tasks.is_empty() => {
          match result {
            Ok(Ok(())) => {},
            Ok(Err(error)) => {
              metrics.disconnected(&error);
              return established_session_outcome(error);
            }
            Err(error) => warn!(%error,"SSH relay task failed"),
          }
        }
        _ = &mut probe => unreachable!("probe runs for the session lifetime"),
        _ = cancel.cancelled() => {
          channel_tasks.shutdown().await;
          drop(jumps);
          return Ok(());
        }
        reason = &mut disconnected => {
          channel_tasks.shutdown().await;
          let error = match reason {
            Ok(client::DisconnectReason::Error(error)) => map_ssh_connect_error(
              "SSH session closed".into(), &route.host, route.port, None, error),
            Ok(client::DisconnectReason::ReceivedDisconnect(info)) =>
              AppError::SshConnection(format!("Peer disconnected: {:?} {}", info.reason_code,
                info.message.chars().filter(|c| !c.is_control()).take(160).collect::<String>())),
            Err(_) => AppError::SshConnection("SSH handler dropped".into()),
          };
          warn!(%error, "SSH session closed");
          metrics.disconnected(&error);
          return established_session_outcome(error);
        }
        task = channel_tasks.join_next(), if !channel_tasks.is_empty() => {
          match task {
            Some(Ok((_, Ok(())))) if cancel.is_cancelled() => {}
            Some(Ok((index, Ok(())))) => {
              set_health(
                &health[index],
                ChannelHealth::Failed {
                  error: "Channel task stopped unexpectedly".into(),
                },
              );
            }
            Some(Ok((index, Err(error)))) if !error.is_retryable() => {
              error!(channel = %configs[index].name, error = ?error, "Channel disabled");
              set_health(
                &health[index],
                ChannelHealth::Failed {
                  error: error.to_string(),
                },
              );
            }
            Some(Ok((_, Err(error)))) => {
              channel_tasks.shutdown().await;
              metrics.disconnected(&error);
              return established_session_outcome(error);
            }
            Some(Err(error)) => {
              channel_tasks.shutdown().await;
              return Err(AppError::SshChannel(format!("Channel task failed: {}", error)));
            }
            None => {}
          }
          if !serves_exit && active_reverse_forwards == 0 && channel_tasks.is_empty() {
            return Err(AppError::SshChannel(
              "No channels remain active on the shared SSH session".into(),
            ));
          }
        }
      }
    }
  }
}

// The exit owns in-flight opens. Losing the entry must not release the
// exit permit or discard a late SSH confirmation on a still-live session.
#[derive(Clone)]
struct LiveExit {
  requests: tokio::sync::mpsc::Sender<ExitRequest>,
  slots: Arc<Semaphore>,
}

impl LiveExit {
  fn reserve(
    &self,
    entry: &Arc<Semaphore>,
  ) -> std::result::Result<Option<tokio::sync::OwnedSemaphorePermit>, tokio::sync::TryAcquireError>
  {
    if Arc::ptr_eq(entry, &self.slots) {
      return Ok(None);
    }
    self.slots.clone().try_acquire_owned().map(Some)
  }
}

struct ExitRequest {
  stream: russh::ChannelStream<client::Msg>,
  route: DirectRoute,
  entry_cancel: CancellationToken,
  _entry_slot: tokio::sync::OwnedSemaphorePermit,
  _exit_slot: Option<tokio::sync::OwnedSemaphorePermit>,
  _active: metrics::ActiveRelay,
}

impl ExitRequest {
  async fn serve(
    self,
    session: Arc<client::Handle<ClientHandler>>,
    metrics: Metrics,
  ) -> Result<()> {
    if self.entry_cancel.is_cancelled() {
      return Ok(());
    }
    relay_direct(
      &session,
      self.stream,
      &self.route,
      &metrics,
      &self.entry_cancel,
    )
    .await
  }
}

/// A snapshot must never combine a new health state with a previous bind.
#[derive(Default, Clone)]
struct ChannelRuntime {
  via: Option<ChannelCell>,
  exit_health: Option<ChannelHealth>,
  dependents: Vec<std::sync::Weak<StdMutex<ChannelRuntime>>>,
  live: Option<LiveExit>,
  health: ChannelHealth,
  listener: Option<Endpoint>,
  traffic: Traffic,
  gateway: GatewayMetrics,
  events: std::collections::VecDeque<ChannelEvent>,
}

impl ChannelRuntime {
  fn transition(&mut self, health: ChannelHealth, listener: Option<Endpoint>) {
    if !health.is_connected() {
      self.live = None;
    }
    self.health = health;
    self.listener = listener;
    self.record();
    // Only hidden exit cells have dependents. No entry takes the exit lock
    // while holding its own, including when the routes share a session.
    for entry in self.dependents.iter().filter_map(std::sync::Weak::upgrade) {
      let mut state = entry.lock().unwrap_or_else(|e| e.into_inner());
      state.exit_health = Some(self.health.clone());
      state.record();
    }
  }

  fn effective_health(&self) -> &ChannelHealth {
    if self.health.is_connected() {
      self.exit_health.as_ref().unwrap_or(&self.health)
    } else {
      &self.health
    }
  }

  fn record(&mut self) {
    let label = self.effective_health().label();
    const HISTORY: usize = 8;
    if self.events.back().is_none_or(|event| event.health != label) {
      if self.events.len() == HISTORY {
        self.events.pop_front();
      }
      self.events.push_back(ChannelEvent {
        unix_secs: std::time::SystemTime::now()
          .duration_since(std::time::UNIX_EPOCH)
          .unwrap_or_default()
          .as_secs(),
        health: label.into(),
      });
    }
  }
}

type ChannelCell = Arc<StdMutex<ChannelRuntime>>;

fn channel_traffic(cell: &ChannelCell) -> Traffic {
  cell
    .lock()
    .unwrap_or_else(|e| e.into_inner())
    .traffic
    .clone()
}

fn publish_listener(cell: &ChannelCell, listener: Endpoint) {
  cell
    .lock()
    .unwrap_or_else(|e| e.into_inner())
    .transition(ChannelHealth::Connected, Some(listener));
}

fn set_health(cell: &ChannelCell, next: ChannelHealth) {
  cell
    .lock()
    .unwrap_or_else(|e| e.into_inner())
    .transition(next, None);
}

fn set_all_health(cells: &[ChannelCell], next: ChannelHealth) {
  for cell in cells {
    set_health(cell, next.clone());
  }
}

fn set_failed_unless_already(cell: &ChannelCell, error: &str) {
  let mut state = cell.lock().unwrap_or_else(|e| e.into_inner());
  if !matches!(state.health, ChannelHealth::Failed { .. }) {
    state.transition(
      ChannelHealth::Failed {
        error: error.to_owned(),
      },
      None,
    );
  }
}

fn channel_status(config: &ChannelConfig, health: &ChannelCell) -> ChannelStatus {
  let (direction, local, remote) = match &config.params {
    ChannelTypeParams::Relay {
      remote,
      target,
      via,
    } => (
      Direction::RemoteToLocal,
      format!("{target} via {}", via.hostname),
      remote.to_string(),
    ),
    ChannelTypeParams::RelayExit => unreachable!("no public status for exit sessions"),
    ChannelTypeParams::Stream {
      direction,
      local,
      remote,
    } => (*direction, local.to_string(), remote.to_string()),
    ChannelTypeParams::DirectTcpIp {
      listen_host,
      local_port,
      dest_host,
      dest_port,
    } => (
      Direction::LocalToRemote,
      format!("{}:{}", listen_host, local_port),
      format!("{}:{}", dest_host, dest_port),
    ),
    ChannelTypeParams::ReverseProxy {
      mode,
      remote_bind_host,
      remote_bind_port,
    } => (
      Direction::RemoteToLocal,
      mode.label().into(),
      format!("{remote_bind_host}:{remote_bind_port}"),
    ),
    ChannelTypeParams::ForwardedTcpIp {
      remote_bind_host,
      remote_bind_port,
      local_connect_host,
      local_connect_port,
      ..
    } => (
      Direction::RemoteToLocal,
      format!("{}:{}", local_connect_host, local_connect_port),
      format!("{}:{}", remote_bind_host, remote_bind_port),
    ),
  };
  let state = health.lock().unwrap_or_else(|e| e.into_inner());
  let health = state.effective_health().clone();
  let listener = if health.is_connected() {
    state.listener.clone()
  } else {
    None
  };
  let traffic = state.traffic.clone();
  let gateway = state.gateway.clone();
  let events = state.events.clone();
  drop(state);
  let (sent_bytes, received_bytes) = traffic.counts();
  ChannelStatus {
    relay: match &config.params {
      ChannelTypeParams::Relay { via, target, .. } => Some(crate::service::RelayStatus {
        via_ssh: via.hostname.clone(),
        target: target.clone(),
      }),
      _ => None,
    },
    activity: ChannelActivity {
      gateway: matches!(
        config.params,
        ChannelTypeParams::ForwardedTcpIp {
          mode: ChannelMode::HttpGateway,
          ..
        }
      )
      .then(|| gateway.snapshot()),
      sent_bytes,
      received_bytes,
      events: events.into(),
    },
    listener,
    session: None,
    name: config.name.clone(),
    hostname: config.hostname.clone(),
    direction,
    mode: match &config.params {
      ChannelTypeParams::Relay { .. }
      | ChannelTypeParams::RelayExit
      | ChannelTypeParams::Stream { .. }
      | ChannelTypeParams::DirectTcpIp { .. } => ChannelMode::Tcp,
      ChannelTypeParams::ReverseProxy { mode, .. }
      | ChannelTypeParams::ForwardedTcpIp { mode, .. } => *mode,
    },
    local,
    remote,
    health,
  }
}

/// `Ok` tells the outer manager to reset the finite retry cycle only after a
/// working session later ends with a transient transport error.
fn established_session_outcome(error: AppError) -> Result<()> {
  if error.is_retryable() {
    Ok(())
  } else {
    Err(error)
  }
}

/// Register one remote forward on an already-authenticated shared session.
async fn register_reverse(
  session: &mut client::Handle<ClientHandler>,
  gateways: &SessionGateways,
  config: &ChannelConfig,
  has_ever_connected: &AtomicBool,
  cell: &ChannelCell,
) -> Result<RegisteredRoute> {
  let (remote, target) = match &config.params {
    ChannelTypeParams::Relay { remote, target, .. } => {
      let exit = cell
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .via
        .clone()
        .ok_or_else(|| AppError::Config("Missing relay exit".into()))?;
      (remote.clone(), ReverseTarget::Relay(exit, target.clone()))
    }
    ChannelTypeParams::Stream {
      direction: Direction::RemoteToLocal,
      local,
      remote,
    } => (remote.clone(), ReverseTarget::Fixed(local.clone())),
    ChannelTypeParams::ForwardedTcpIp {
      remote_bind_host,
      remote_bind_port,
      local_connect_host,
      local_connect_port,
      mode,
    } => {
      let target = match mode {
        ChannelMode::Tcp => {
          ReverseTarget::Fixed(Endpoint::tcp(local_connect_host, *local_connect_port))
        }
        ChannelMode::HttpGateway => ReverseTarget::HttpGateway(Box::new(
          gateways
            .gateway(
              local_connect_host,
              *local_connect_port,
              config.gateway_timeouts,
            )
            .await
            .map_err(AppError::SshChannel)?
            .with_metrics(
              cell
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .gateway
                .clone(),
            ),
        )),
        _ => {
          return Err(AppError::SshChannel(
            "Unexpected proxy mode for fixed destination".into(),
          ));
        }
      };

      (Endpoint::tcp(remote_bind_host, *remote_bind_port), target)
    }
    ChannelTypeParams::ReverseProxy {
      mode,
      remote_bind_host,
      remote_bind_port,
    } => (
      Endpoint::tcp(remote_bind_host, *remote_bind_port),
      ReverseTarget::Proxy(*mode),
    ),
    _ => return Err(AppError::SshChannel("Expected reverse forward".into())),
  };

  info!(channel=%config.name,%remote,"Requesting remote forward");
  let bind = if let Some(path) = remote.unix_path() {
    session
      .streamlocal_forward(path)
      .await
      .map(|()| ReverseBind::Unix(path.into()))
  } else {
    session
      .tcpip_forward(remote.host.as_str(), u32::from(remote.port))
      .await
      .map(|port| {
        ReverseBind::Tcp(if remote.port == 0 {
          port
        } else {
          remote.port.into()
        })
      })
  }
  .map_err(|error| {
    // A stale server-side socket requires operator intervention. Retrying
    // RequestDenied would also disconnect healthy siblings indefinitely.
    let retry_denial = remote.unix_path().is_none() && has_ever_connected.load(Ordering::Relaxed);
    map_forward_error(error, retry_denial)
  })?;
  let mut bound = remote.clone();
  if let ReverseBind::Tcp(port) = &bind {
    bound.port = u16::try_from(*port)
      .ok()
      .filter(|p| *p != 0)
      .ok_or_else(|| AppError::SshChannel(format!("Invalid remote listener port: {port}")))?;
  }
  // Remember server acceptance even if a later registration aborts setup.
  // Dispatch eligibility is checked separately when the table is complete.
  has_ever_connected.store(true, Ordering::Relaxed);
  Ok(RegisteredRoute {
    bind,
    bound,
    destination: ReverseDestination {
      traffic: channel_traffic(cell),
      channel_name: config.name.clone(),
      target,
    },
  })
}

struct RegisteredRoute {
  bind: ReverseBind,
  bound: Endpoint,
  destination: ReverseDestination,
}

// Forwarded connections are keyed only by port or path. Publish the complete
// table at once so even early opens cannot reach an ambiguous destination.
fn finalize_routes(pending: Vec<(RegisteredRoute, &ChannelCell)>) -> ReverseRoutes {
  let mut counts = HashMap::new();
  for (route, _) in &pending {
    *counts.entry(route.bind.clone()).or_insert(0usize) += 1;
  }
  let mut routes = HashMap::new();
  for (route, health) in pending {
    let RegisteredRoute {
      bind,
      bound,
      destination,
    } = route;
    if counts[&bind] > 1 {
      set_health(
        health,
        ChannelHealth::Failed {
          error: format!("Ambiguous reverse listener {bound}"),
        },
      );
      continue;
    }
    info!(channel = %destination.channel_name, %bound, local = %destination.local_addr(), "Remote forward active");
    routes.insert(bind, destination);
    publish_listener(health, bound);
  }
  routes
}

fn map_forward_error(error: russh::Error, retry_denial: bool) -> AppError {
  let message = format!("remote forward failed: {}", error);
  match error {
    russh::Error::RequestDenied if retry_denial => AppError::SshConnection(message),
    russh::Error::Disconnect
    | russh::Error::HUP
    | russh::Error::ConnectionTimeout
    | russh::Error::KeepaliveTimeout
    | russh::Error::InactivityTimeout
    | russh::Error::SendError
    | russh::Error::IO(_) => AppError::SshConnection(message),
    _ => AppError::SshChannel(message),
  }
}

/// Match OpenSSH's behavior by preferring host-key algorithms already trusted
/// for this host. Strict verification still happens in the client handler.
fn make_client_config(host: &str, port: u16) -> Arc<russh::client::Config> {
  let mut config = russh::client::Config::default();
  config.max_channels = MAX_SESSION_RELAYS;
  config.keepalive_interval = Some(Duration::from_secs(15));
  config.keepalive_max = 3;

  if let Some(path) = ssh_config::default_known_hosts_path()
    && let Ok(keys) = keys::known_hosts::known_host_keys_path(host, port, path)
  {
    let known_algorithms: Vec<Algorithm> = keys.iter().map(|(_, key)| key.algorithm()).collect();
    prioritize_known_host_key_algorithms(config.preferred.key.to_mut(), &known_algorithms);
  }

  info!(
    host,
    port,
    rekey_read_limit_mib = config.limits.rekey_read_limit / (1024 * 1024),
    rekey_write_limit_mib = config.limits.rekey_write_limit / (1024 * 1024),
    rekey_time_limit_secs = config.limits.rekey_time_limit.as_secs(),
    "SSH session key rotation policy"
  );

  Arc::new(config)
}

fn prioritize_known_host_key_algorithms(
  algorithms: &mut [Algorithm],
  known_algorithms: &[Algorithm],
) {
  algorithms.sort_by_key(|algorithm| {
    !known_algorithms.iter().any(|known| {
      known == algorithm
        || matches!(
          (known, algorithm),
          (Algorithm::Rsa { .. }, Algorithm::Rsa { .. })
        )
    })
  });
}

/// Map russh connection failures into application errors.
///
/// Unknown or changed host keys become permanent `AppError::SshHostKey`
/// errors containing a copyable remediation command for CLI and Web status.
fn map_ssh_connect_error(
  context: String,
  host: &str,
  port: u16,
  alias: Option<&str>,
  error: russh::Error,
) -> AppError {
  match &error {
    russh::Error::UnknownKey | russh::Error::KeyChanged { .. } => AppError::SshHostKey(format!(
      "{}: {} {}",
      context,
      error,
      host_key_remediation(host, port, alias, &error)
    )),
    _ => AppError::SshConnection(format!("{}: {}", context, error)),
  }
}

/// Build the verification and remediation text for an unknown or changed host key.
fn host_key_remediation(
  host: &str,
  port: u16,
  alias: Option<&str>,
  error: &russh::Error,
) -> String {
  let scan = format!(
    "`ssh-keyscan -p {} {} >> ~/.ssh/known_hosts`",
    port,
    shell_quote(host)
  );
  match error {
    russh::Error::UnknownKey => match alias {
      Some(alias) => format!(
        "Verify the fingerprint, then run {} or `ssh {}` once.",
        scan,
        shell_quote(alias)
      ),
      None => format!("Verify the fingerprint, then run {}.", scan),
    },
    russh::Error::KeyChanged { .. } => format!(
      "Verify the fingerprint, then remove the stale entry with `ssh-keygen -R {}`.",
      shell_quote(&known_hosts_key(host, port))
    ),
    _ => String::new(),
  }
}

/// Format the lookup key OpenSSH uses for a host in `known_hosts`.
fn known_hosts_key(host: &str, port: u16) -> String {
  if port == 22 {
    host.to_string()
  } else {
    format!("[{}]:{}", host, port)
  }
}

/// Quote one POSIX shell argument for the copyable remediation commands.
fn shell_quote(value: &str) -> String {
  format!("'{}'", value.replace('\'', "'\"'\"'"))
}

/// Establish the SSH session to the channel's target, optionally walking a
/// ProxyJump chain on the way. Returns the chain of jump handles (which must
/// be kept alive for the lifetime of the target session) plus the
/// authenticated terminal session.
///
/// Topology: first hop is dialed via plain TCP; each subsequent hop and the
/// terminal are reached by opening a `direct-tcpip` channel on the previous
/// session and laying a new SSH handshake on top of it.
async fn connect_via_chain<H>(
  config: &ChannelConfig,
  terminal_handler: H,
) -> Result<(Vec<client::Handle<JumpClientHandler>>, client::Handle<H>)>
where
  H: client::Handler<Error = russh::Error> + Send + 'static,
{
  let mut hops: Vec<client::Handle<JumpClientHandler>> =
    Vec::with_capacity(config.proxy_jumps.len());

  for (i, hop) in config.proxy_jumps.iter().enumerate() {
    let russh_cfg = make_client_config(&hop.host, hop.port);
    let handler = JumpClientHandler {
      alias: hop.alias.clone(),
      host: hop.host.clone(),
      port: hop.port,
    };

    let mut session = if i == 0 {
      info!(
          channel = %config.name,
          hop = %hop.alias,
          host = %hop.host,
          port = hop.port,
          "Connecting to ProxyJump (first hop, TCP)"
      );
      russh::client::connect(russh_cfg.clone(), (hop.host.as_str(), hop.port), handler)
        .await
        .map_err(|error| {
          map_ssh_connect_error(
            format!(
              "Failed to connect to ProxyJump '{}' ({}:{})",
              hop.alias, hop.host, hop.port
            ),
            &hop.host,
            hop.port,
            Some(&hop.alias),
            error,
          )
        })?
    } else {
      let prev_alias = config.proxy_jumps[i - 1].alias.clone();
      info!(
          channel = %config.name,
          hop = %hop.alias,
          via = %prev_alias,
          "Tunneling to next ProxyJump"
      );
      let prev = hops.last().expect("hops non-empty after first iteration");
      let channel = prev
        .channel_open_direct_tcpip(hop.host.as_str(), hop.port as u32, "127.0.0.1", 0u32)
        .await
        .map_err(|e| {
          AppError::SshConnection(format!(
            "Failed to open jump channel through '{}' to '{}': {:?}",
            prev_alias, hop.alias, e
          ))
        })?;
      let stream = JumpStream::new(channel.into_stream());
      russh::client::connect_stream(russh_cfg.clone(), stream, handler)
        .await
        .map_err(|error| {
          map_ssh_connect_error(
            format!(
              "SSH handshake with ProxyJump '{}' (via '{}') failed",
              hop.alias, prev_alias
            ),
            &hop.host,
            hop.port,
            Some(&hop.alias),
            error,
          )
        })?
    };

    authenticate_jump_publickey(&mut session, &hop.alias, &hop.username, &hop.key_path).await?;
    hops.push(session);
  }

  let russh_cfg = make_client_config(&config.host, config.port);
  let mut terminal: client::Handle<H> = if hops.is_empty() {
    russh::client::connect(
      russh_cfg.clone(),
      (config.host.as_str(), config.port),
      terminal_handler,
    )
    .await
    .map_err(|error| {
      map_ssh_connect_error(
        "Failed to connect".into(),
        &config.host,
        config.port,
        None,
        error,
      )
    })?
  } else {
    let prev_alias = config
      .proxy_jumps
      .last()
      .expect("hops non-empty")
      .alias
      .clone();
    info!(
        channel = %config.name,
        host = %config.host,
        port = config.port,
        via = %prev_alias,
        "Tunneling to target via final ProxyJump"
    );
    let prev = hops.last().expect("hops non-empty");
    let channel = prev
      .channel_open_direct_tcpip(config.host.as_str(), config.port as u32, "127.0.0.1", 0u32)
      .await
      .map_err(|e| {
        AppError::SshConnection(format!(
          "Failed to open target channel through ProxyJump '{}': {:?}",
          prev_alias, e
        ))
      })?;
    let stream = JumpStream::new(channel.into_stream());
    russh::client::connect_stream(russh_cfg, stream, terminal_handler)
      .await
      .map_err(|error| {
        map_ssh_connect_error(
          "SSH handshake with target failed".into(),
          &config.host,
          config.port,
          None,
          error,
        )
      })?
  };

  info!(channel = %config.name, "SSH connection established, authenticating");
  authenticate_terminal(&mut terminal, &config.username, &config.auth).await?;
  info!(channel = %config.name, "Authentication successful");

  Ok((hops, terminal))
}

struct LoadedKey {
  key: PrivateKey,
  rsa_fallback: HashAlg,
}

// Match the format-specific defaults used by russh-keys 0.45 before negotiation.
fn rsa_fallback(pem: &str) -> HashAlg {
  if pem
    .lines()
    .any(|line| line.trim() == "-----BEGIN OPENSSH PRIVATE KEY-----")
  {
    HashAlg::Sha512
  } else {
    HashAlg::Sha256
  }
}

fn decode_key(pem: &str, password: Option<&str>) -> std::result::Result<LoadedKey, keys::Error> {
  Ok(LoadedKey {
    key: keys::decode_secret_key(pem, password)?,
    rsa_fallback: rsa_fallback(pem),
  })
}

// russh interprets an absent RSA hash as SHA-1. Keep the previous SHA-2 policy
// even if the server omits the server-sig-algs extension.
fn rsa_signature_hash(advertised: Option<Option<HashAlg>>, fallback: HashAlg) -> Result<HashAlg> {
  match advertised {
    Some(Some(hash)) => Ok(hash),
    None => Ok(fallback),
    Some(None) => Err(AppError::SshAuthentication(
      "Server does not offer RSA SHA-2 signatures".into(),
    )),
  }
}

async fn signing_key<H: client::Handler>(
  session: &client::Handle<H>,
  LoadedKey { key, rsa_fallback }: LoadedKey,
) -> Result<PrivateKeyWithHashAlg> {
  let hash = if key.algorithm().is_rsa() {
    let advertised = session
      .best_supported_rsa_hash()
      .await
      .map_err(|e| AppError::SshConnection(format!("RSA signature negotiation failed: {e}")))?;
    Some(rsa_signature_hash(advertised, rsa_fallback)?)
  } else {
    None
  };
  Ok(PrivateKeyWithHashAlg::new(Arc::new(key), hash))
}

/// Authenticate a jump hop using publickey only. The key must be unencrypted —
/// daemons can't prompt for a passphrase.
async fn authenticate_jump_publickey(
  session: &mut client::Handle<JumpClientHandler>,
  alias: &str,
  username: &str,
  key_path: &Path,
) -> Result<()> {
  let key = load_jump_key(key_path, alias).await?;
  let key = signing_key(session, key).await?;
  let authenticated = session
    .authenticate_publickey(username, key)
    .await
    .map_err(|e| {
      AppError::SshAuthentication(format!(
        "Public-key auth failed at ProxyJump '{}': {}",
        alias, e
      ))
    })?;
  ensure_auth_succeeded(
    authenticated,
    format!("Public key at ProxyJump '{}'", alias),
  )?;
  Ok(())
}

/// Authenticate the terminal session using whichever AuthConfig the channel was
/// resolved with. Mirrors the original direct-connect path's auth logic.
async fn authenticate_terminal<H>(
  session: &mut client::Handle<H>,
  username: &str,
  auth: &AuthConfig,
) -> Result<()>
where
  H: client::Handler + Send,
{
  match auth {
    AuthConfig::Password { password } => {
      let authenticated = session
        .authenticate_password(username, password)
        .await
        .map_err(|e| {
          AppError::SshAuthentication(format!("Password authentication failed: {}", e))
        })?;
      ensure_auth_succeeded(authenticated, "Password")?;
    }
    AuthConfig::Key {
      key_path,
      passphrase,
    } => {
      let key = load_secret_key(key_path, passphrase.as_deref()).await?;
      let key = signing_key(session, key).await?;
      let authenticated = session
        .authenticate_publickey(username, key)
        .await
        .map_err(|e| AppError::SshAuthentication(format!("Key authentication failed: {}", e)))?;
      ensure_auth_succeeded(authenticated, "Public key")?;
    }
  }
  Ok(())
}

fn ensure_auth_succeeded(result: client::AuthResult, method: impl std::fmt::Display) -> Result<()> {
  let client::AuthResult::Failure {
    remaining_methods,
    partial_success,
  } = result
  else {
    return Ok(());
  };
  let outcome = if partial_success {
    "accepted, additional authentication required"
  } else {
    "rejected"
  };
  let methods = remaining_methods
    .iter()
    .map(<&str>::from)
    .collect::<Vec<_>>()
    .join(", ");
  let methods = if methods.is_empty() {
    "none advertised"
  } else {
    &methods
  };
  Err(AppError::SshAuthentication(format!(
    "{method} {outcome}. Remaining methods: {methods}"
  )))
}

/// Load an unencrypted private key for a jump hop. Surfaces a tailored error
/// when the key is passphrase-protected so the user knows daemon-mode can't
/// prompt and points them at the fix.
async fn load_jump_key(key_path: &Path, alias: &str) -> Result<LoadedKey> {
  let key_path = key_path.to_path_buf();
  let alias = alias.to_string();
  tokio::task::spawn_blocking(move || {
    let data = std::fs::read_to_string(&key_path).map_err(AppError::Io)?;
    match decode_key(&data, None) {
      Ok(k) => Ok(k),
      Err(keys::Error::KeyIsEncrypted) => Err(AppError::SshAuthentication(format!(
        "ProxyJump alias '{}' uses encrypted IdentityFile '{}'. This tool does \
         not prompt for passphrases on jump hosts — decrypt the key or point \
         IdentityFile at an unencrypted one.",
        alias,
        key_path.display()
      ))),
      Err(e) => Err(AppError::SshAuthentication(format!(
        "Failed to decode ProxyJump key for '{}' ({}): {}",
        alias,
        key_path.display(),
        e
      ))),
    }
  })
  .await
  .map_err(|e| AppError::SshAuthentication(format!("Task join error: {}", e)))?
}

/// Decode local credentials without opening an SSH session or sending secrets.
pub async fn check_auth_material(channel: &ChannelConfig) -> Result<()> {
  for hop in &channel.proxy_jumps {
    load_jump_key(&hop.key_path, &hop.alias).await?;
  }
  match &channel.auth {
    AuthConfig::Key {
      key_path,
      passphrase,
    } => {
      load_secret_key(key_path, passphrase.as_deref()).await?;
    }
    AuthConfig::Password { password } if password.is_empty() => {
      return Err(AppError::SshAuthentication("Empty password".into()));
    }
    _ => {}
  }
  Ok(())
}

/// Load SSH private key
async fn load_secret_key(key_path: &Path, passphrase: Option<&str>) -> Result<LoadedKey> {
  let key_path = key_path.to_path_buf();
  let passphrase = passphrase.map(|s| s.to_string());

  tokio::task::spawn_blocking(move || {
    let key_data = std::fs::read_to_string(&key_path).map_err(AppError::Io)?;

    decode_key(&key_data, passphrase.as_deref())
      .map_err(|e| AppError::SshAuthentication(format!("Failed to decode key: {}", e)))
  })
  .await
  .map_err(|e| AppError::SshAuthentication(format!("Task join error: {}", e)))?
}

fn direct_endpoints(params: &ChannelTypeParams) -> Option<(Endpoint, Endpoint)> {
  match params {
    ChannelTypeParams::DirectTcpIp {
      listen_host,
      local_port,
      dest_host,
      dest_port,
    } => Some((
      Endpoint::tcp(listen_host, *local_port),
      Endpoint::tcp(dest_host, *dest_port),
    )),
    ChannelTypeParams::Stream {
      direction: Direction::LocalToRemote,
      local,
      remote,
    } => Some((local.clone(), remote.clone())),
    _ => None,
  }
}

#[derive(Clone)]
struct DirectRoute {
  name: String,
  dest: Endpoint,
  traffic: Traffic,
}

async fn run_direct_listener(
  session: Arc<client::Handle<ClientHandler>>,
  route: DirectRoute,
  cancel: CancellationToken,
  listener: local::Listener,
  slots: Arc<Semaphore>,
  metrics: Metrics,
) -> Result<()> {
  // Dropping this listener aborts every in-flight open and established relay.
  let mut relays = JoinSet::new();
  loop {
    tokio::select! {
      biased;
      _ = cancel.cancelled() => {
        relays.shutdown().await;
        return Ok(());
      }
      Some(result) = relays.join_next(), if !relays.is_empty() => {
        match result {
          Ok(result) => result?,
          Err(error) => warn!(%error, "Direct relay task failed"),
        }
      }
      accepted = listener.accept() => {
        let (stream, peer) = match accepted {
          Ok(pair) => pair,
          Err(error) => {
            warn!(channel = %route.name, %error, "Accept failed");
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
          }
        };
        let Ok(slot) = slots.clone().try_acquire_owned() else {
          warn!(channel = %route.name, %peer, "SSH session relay limit reached");
          continue;
        };
        let session = session.clone();
        let metrics = metrics.clone();
        let route = route.clone();
        let cancel=cancel.clone();
        relays.spawn(async move {
          let _slot = slot;
          relay_direct(&session, stream, &route, &metrics,&cancel).await
        });
      }
    }
  }
}

async fn relay_direct(
  session: &client::Handle<ClientHandler>,
  mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
  route: &DirectRoute,
  metrics: &Metrics,
  cancel: &CancellationToken,
) -> Result<()> {
  let DirectRoute {
    name,
    dest,
    traffic,
  } = route;
  let open = async {
    match dest.unix_path() {
      Some(path) => session.channel_open_direct_streamlocal(path).await,
      None => {
        session
          .channel_open_direct_tcpip(dest.host.as_str(), u32::from(dest.port), "127.0.0.1", 0)
          .await
      }
    }
  };
  tokio::pin!(open);
  let mut channel = match tokio::time::timeout(OPEN_TIMEOUT, &mut open).await {
    Ok(Ok(channel)) => channel,
    Ok(Err(Error::ChannelOpenFailure(reason))) => {
      warn!(channel = name, ?reason, "Server refused direct channel");
      return Ok(());
    }
    Ok(Err(error)) => {
      return Err(AppError::SshConnection(format!(
        "Channel open failed: {error}"
      )));
    }
    Err(_) => {
      drop(stream);
      warn!(channel = name, "Direct channel open timed out");
      // SSH has no cancel-open request. Retain the slot until the peer answers
      // so late confirmations can be closed and pending opens stay bounded.
      // A peer that never completes the protocol must not exhaust all slots.
      return tokio::time::timeout(LATE_REPLY_GRACE, async {
        if let Ok(channel) = open.await {
          let _ = channel.close().await;
        }
      })
      .await
      .map_err(|_| {
        AppError::SshConnection(format!(
          "No channel-open completion for {name} after timeout grace period"
        ))
      });
    }
  };
  let _active = metrics.active_relay();
  {
    let writer = channel.make_writer();
    let mut tunnel = traffic.track(tokio::io::join(channel.make_reader(), writer));
    tokio::select! {
      biased;
      _ = cancel.cancelled()=>{},
      result = tokio::io::copy_bidirectional(&mut stream, &mut tunnel) => if let Err(error)=result {
        debug!(channel = name, %error, "Direct relay ended");
      }
    }
  }
  let _ = channel.close().await;
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn relay_exit_limits_are_shared_with_direct_forwards() {
    let slots = Arc::new(Semaphore::new(1));
    let live = LiveExit {
      slots: slots.clone(),
      requests: tokio::sync::mpsc::channel(1).0,
    };
    let entry = Arc::new(Semaphore::new(1));
    let permit = live.reserve(&entry).unwrap();
    assert!(live.reserve(&entry).is_err());
    assert!(live.reserve(&slots).unwrap().is_none());
    drop(permit);
    assert!(live.reserve(&entry).unwrap().is_some());
  }

  #[tokio::test]
  async fn reverse_destination_connects_by_local_hostname() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let local_port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
      let (mut stream, _) = listener.accept().await.unwrap();
      let mut request = [0; 4];
      stream.read_exact(&mut request).await.unwrap();
      assert_eq!(&request, b"ping");
      stream.write_all(b"pong").await.unwrap();
    });

    let destination = ReverseDestination {
      traffic: Traffic::default(),
      channel_name: "internal-api".into(),
      target: ReverseTarget::Fixed(Endpoint::tcp("localhost", local_port)),
    };
    let mut stream = destination.connect().await.unwrap();
    stream.write_all(b"ping").await.unwrap();
    let mut response = [0; 4];
    stream.read_exact(&mut response).await.unwrap();
    assert_eq!(&response, b"pong");
    server.await.unwrap();
  }

  #[test]
  fn history_keeps_eight_transitions_without_error_payloads() {
    let cell = ChannelCell::default();
    for attempt in 1..=10 {
      set_health(&cell, ChannelHealth::Connecting { attempt });
      set_health(&cell, ChannelHealth::Connecting { attempt });
      set_health(
        &cell,
        ChannelHealth::Reconnecting {
          attempt,
          last_error: "sensitive".into(),
        },
      );
    }
    let state = cell.lock().unwrap();
    assert_eq!(state.events.len(), 8);
    for (i, event) in state.events.iter().enumerate() {
      assert_eq!(
        event.health,
        if i % 2 == 0 {
          "Connecting"
        } else {
          "Reconnecting"
        }
      );
    }
    assert!(
      !serde_json::to_string(&state.events)
        .unwrap()
        .contains("sensitive")
    );
  }

  #[test]
  fn listener_is_cleared_on_loss_before_reassignment() {
    let cell = ChannelCell::default();
    publish_listener(&cell, Endpoint::tcp("localhost", 4101));
    set_health(
      &cell,
      ChannelHealth::Reconnecting {
        attempt: 1,
        last_error: "closed".into(),
      },
    );
    assert!(cell.lock().unwrap().listener.is_none());
    publish_listener(&cell, Endpoint::tcp("localhost", 4102));
    assert_eq!(cell.lock().unwrap().listener.as_ref().unwrap().port, 4102);
    set_failed_unless_already(&cell, "failed");
    assert!(cell.lock().unwrap().listener.is_none());
  }

  #[test]
  fn ambiguous_ports_never_dispatch_and_siblings_survive() {
    let cells = [
      ChannelCell::default(),
      ChannelCell::default(),
      ChannelCell::default(),
    ];
    let routes = finalize_routes(
      [("localhost", 9001), ("::1", 9001), ("localhost", 9002)]
        .into_iter()
        .enumerate()
        .map(|(i, (host, port))| {
          (
            RegisteredRoute {
              bind: ReverseBind::Tcp(port.into()),
              bound: Endpoint::tcp(host, port),
              destination: ReverseDestination {
                traffic: Traffic::default(),
                channel_name: i.to_string(),
                target: ReverseTarget::Fixed(Endpoint::tcp("localhost", 80)),
              },
            },
            &cells[i],
          )
        })
        .collect(),
    );
    assert_eq!(routes.len(), 1);
    assert!(routes.contains_key(&ReverseBind::Tcp(9002)));
    for (i, cell) in cells.iter().enumerate() {
      assert_eq!(cell.lock().unwrap().listener.is_some(), i == 2);
    }
  }

  #[test]
  fn reverse_destination_brackets_ipv6_local_address() {
    let destination = ReverseDestination {
      traffic: Traffic::default(),
      channel_name: "internal-api".into(),
      target: ReverseTarget::Fixed(Endpoint::tcp("::1", 443)),
    };

    assert_eq!(destination.local_addr(), "[::1]:443");
  }

  #[test]
  fn auth_result_reports_partial_and_rejected_methods() {
    assert!(ensure_auth_succeeded(client::AuthResult::Success, "Password").is_ok());
    for partial_success in [true, false] {
      let mut remaining_methods = MethodSet::empty();
      remaining_methods.push(MethodKind::KeyboardInteractive);
      let error = ensure_auth_succeeded(
        client::AuthResult::Failure {
          remaining_methods,
          partial_success,
        },
        "Public key at ProxyJump 'edge'",
      )
      .unwrap_err();
      assert!(!error.is_retryable());
      let message = error.to_string();
      assert!(message.contains("edge") && message.contains("keyboard-interactive"));
      assert_eq!(
        message.contains("additional authentication required"),
        partial_success
      );
      assert_eq!(message.contains("rejected"), !partial_success);
    }
  }

  #[test]
  fn host_key_errors_include_web_remediation_command() {
    let error = map_ssh_connect_error(
      "Failed to connect".into(),
      "db.example.com",
      2222,
      None,
      russh::Error::UnknownKey,
    );
    let message = error.to_string();
    assert!(message.contains("ssh-keyscan -p 2222 'db.example.com' >> ~/.ssh/known_hosts"));

    let jump_error = map_ssh_connect_error(
      "ProxyJump failed".into(),
      "bastion.example.com",
      22,
      Some("bastion"),
      russh::Error::UnknownKey,
    );
    assert!(jump_error.to_string().contains("ssh 'bastion'"));
  }

  #[test]
  fn changed_host_key_errors_include_remediation_command() {
    let error = map_ssh_connect_error(
      "Failed to connect".into(),
      "db.example.com",
      2222,
      None,
      russh::Error::KeyChanged { line: 7 },
    );
    assert!(
      error
        .to_string()
        .contains("ssh-keygen -R '[db.example.com]:2222'")
    );
  }

  #[test]
  fn remediation_shell_arguments_escape_single_quotes() {
    assert_eq!(shell_quote("host'alias"), "'host'\"'\"'alias'");
  }

  #[test]
  fn known_host_key_algorithms_are_negotiated_first() {
    let mut algorithms = russh::Preferred::default().key.into_owned();

    let known = Algorithm::Ecdsa {
      curve: keys::EcdsaCurve::NistP256,
    };
    let original = algorithms.clone();
    prioritize_known_host_key_algorithms(&mut algorithms, std::slice::from_ref(&known));

    assert_eq!(algorithms[0], known);
    assert_eq!(
      algorithms[1..],
      original
        .into_iter()
        .filter(|a| *a != known)
        .collect::<Vec<_>>()
    );
  }

  #[test]
  fn rsa_authentication_requires_sha2_even_without_server_extensions() {
    for hash in [HashAlg::Sha256, HashAlg::Sha512] {
      assert_eq!(
        rsa_signature_hash(Some(Some(hash)), HashAlg::Sha256).unwrap(),
        hash
      );
    }
    for (header, expected) in [
      ("-----BEGIN OPENSSH PRIVATE KEY-----", HashAlg::Sha512),
      ("-----BEGIN PRIVATE KEY-----", HashAlg::Sha256),
      ("-----BEGIN RSA PRIVATE KEY-----", HashAlg::Sha256),
    ] {
      assert_eq!(
        rsa_signature_hash(None, rsa_fallback(header)).unwrap(),
        expected
      );
    }
    assert!(
      !rsa_signature_hash(Some(None), HashAlg::Sha512)
        .unwrap_err()
        .is_retryable()
    );
  }

  #[test]
  fn known_rsa_key_preserves_signature_preference_order() {
    let sha512 = Algorithm::Rsa {
      hash: Some(HashAlg::Sha512),
    };
    let sha256 = Algorithm::Rsa {
      hash: Some(HashAlg::Sha256),
    };
    let mut algorithms = [Algorithm::Ed25519, sha512.clone(), sha256.clone()];
    prioritize_known_host_key_algorithms(&mut algorithms, &[Algorithm::Rsa { hash: None }]);
    assert_eq!(algorithms, [sha512, sha256, Algorithm::Ed25519]);
  }

  #[test]
  fn proxy_jump_route_displays_the_full_chain() {
    let jump = |alias: &str| JumpHopConfig {
      alias: alias.to_string(),
      host: String::new(),
      port: 22,
      username: String::new(),
      key_path: Path::new("").to_path_buf(),
    };

    assert_eq!(proxy_jump_route(&[]), "direct");
    assert_eq!(
      proxy_jump_route(&[jump("edge"), jump("inner")]),
      "edge -> inner"
    );
  }

  #[test]
  fn only_transient_errors_reset_an_established_session_retry_cycle() {
    assert!(
      established_session_outcome(AppError::SshConnection("reset".into())).is_ok(),
      "a dropped working session should start a fresh retry cycle"
    );
    assert!(
      established_session_outcome(AppError::SshChannel("listener failed".into())).is_err(),
      "permanent errors must not be swallowed after a session was established"
    );
  }

  #[test]
  fn remote_forward_request_denied_retries_only_for_previously_connected_channel() {
    let has_ever_connected = [AtomicBool::new(true), AtomicBool::new(false)];
    assert!(
      map_forward_error(
        russh::Error::RequestDenied,
        has_ever_connected[0].load(Ordering::Relaxed),
      )
      .is_retryable()
    );
    assert!(
      !map_forward_error(
        russh::Error::RequestDenied,
        has_ever_connected[1].load(Ordering::Relaxed),
      )
      .is_retryable()
    );
  }
}
