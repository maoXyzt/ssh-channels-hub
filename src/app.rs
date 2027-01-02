use crate::diagnostic::{self, Advice};
mod channels;
mod daemon;
mod doctor;
mod init;
use crate::{cli, config, host_check, port_check, service, ssh_config, ui, web};
use anyhow::{Context as AnyhowContext, Result as AnyhowResult};
use clap::{CommandFactory, FromArgMatches};
use cli::{Cli, Commands, HostOutputFormat};
use config::AppConfig;
use host_check::{HostSupportReport, HostSupportStatus, analyze_hosts};
use port_check::test_port_connection;
use service::{ServiceManager, ServiceState};
use ssh_config::{default_ssh_config_path, parse_ssh_config};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use std::sync::Arc;

use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use tracing_subscriber::EnvFilter;

pub fn cli_main(name: &'static str) -> AnyhowResult<()> {
  let mut command = Cli::command().name(name).bin_name(name);
  let cli =
    Cli::from_arg_matches_mut(&mut command.clone().get_matches()).unwrap_or_else(|e| e.exit());
  if let Commands::Completions { shell } = cli.command {
    clap_complete::generate(shell, &mut command, name, &mut std::io::stdout());
    return Ok(());
  }

  // Honor --no-color (NO_COLOR env var is already respected by owo-colors).
  if cli.no_color {
    ui::disable_colors();
  }

  // Initialize logging
  init_logging(
    cli.debug,
    matches!(
      cli.command,
      Commands::Status { json: true, .. }
        | Commands::Validate { json: true, .. }
        | Commands::Config { .. }
        | Commands::List { json: true, .. }
        | Commands::Test { json: true }
        | Commands::Doctor { json: true, .. }
        | Commands::Port { .. }
        | Commands::Hosts {
          format: HostOutputFormat::Json,
          ..
        }
    ),
  )?;

  // Determine config path
  let config_path = cli.config.clone().unwrap_or_else(AppConfig::default_path);

  let _instance = if matches!(cli.command, Commands::Start { daemon: false }) {
    Some(daemon::Instance::acquire(&config_path)?)
  } else {
    None
  };
  run(cli, config_path)
}

#[tokio::main]
async fn run(cli: Cli, config_path: PathBuf) -> AnyhowResult<()> {
  // Handle commands
  match cli.command {
    Commands::Completions { .. } => unreachable!("completions handled before initialization"),
    Commands::Start { daemon } => {
      handle_start(config_path, daemon, cli.debug).await?;
    }
    Commands::Port { name } => {
      let status = query_status_via_ipc(&config_path).await?;
      println!("{}", status.listener_port(&name)?);
    }
    Commands::Stop => {
      handle_stop(config_path).await?;
    }
    Commands::Restart => {
      handle_restart(config_path, cli.debug).await?;
    }
    Commands::Status {
      view,
      watch,
      interval,
      json,
      require_all,
    } => {
      handle_status(config_path, watch, interval, json, require_all, view).await?;
    }
    Commands::Wait { timeout, channel } => {
      wait_ready(&config_path, timeout, channel.as_deref()).await?
    }
    Commands::Doctor { json, timeout } => {
      let mut report = CheckReport::default();
      let result = doctor::run(
        config_path,
        Duration::from_secs(timeout.into()),
        json,
        &mut report,
      )
      .await;
      report.finish(result, json)?;
    }
    Commands::Validate {
      config,
      strict,
      json,
    } => {
      let mut report = CheckReport {
        failure: Some(diagnostic::CONFIG),
        ..Default::default()
      };
      let result =
        handle_validate(&config.unwrap_or(config_path), strict, json, &mut report).map(|_| ());
      report.finish(result, json)?;
    }
    Commands::Config {
      command: cli::ConfigCommand::Expand { json },
    } => tokio::task::spawn_blocking(move || channels::expand(&config_path, json)).await??,
    Commands::List { json, all } => {
      tokio::task::spawn_blocking(move || channels::list(&config_path, json, all)).await??
    }
    Commands::Add {
      name,
      host,
      local,
      reverse,
      via_ssh,
    } => {
      tokio::task::spawn_blocking(move || {
        let (channel, spec) = channels::forward(name, host, local, reverse, via_ssh)?;
        channels::edit(
          &config_path,
          &channel.name,
          channels::Edit::Add(&channel, &spec),
        )
      })
      .await??
    }
    Commands::Enable { name } => {
      tokio::task::spawn_blocking(move || {
        channels::edit(&config_path, &name, channels::Edit::SetEnabled(true))
      })
      .await??
    }
    Commands::Disable { name } => {
      tokio::task::spawn_blocking(move || {
        channels::edit(&config_path, &name, channels::Edit::SetEnabled(false))
      })
      .await??
    }
    Commands::Remove { name } => {
      tokio::task::spawn_blocking(move || {
        channels::edit(&config_path, &name, channels::Edit::Remove)
      })
      .await??
    }
    Commands::Init { ssh_config } => {
      let output = config_path.clone();
      if tokio::task::spawn_blocking(move || init::run(output, ssh_config)).await?? {
        handle_start(config_path, true, cli.debug).await?;
      }
    }
    Commands::Generate {
      ssh_config,
      output,
      force,
    } => {
      handle_generate(ssh_config, output, force).await?;
    }
    Commands::Hosts { ssh_config, format } => {
      handle_hosts(ssh_config, format).await?;
    }
    Commands::Test { json } => {
      let mut report = CheckReport {
        failure: Some(diagnostic::TEST),
        ..Default::default()
      };
      let result = handle_test(config_path, json, &mut report).await;
      report.finish(result, json)?;
    }
  }

  Ok(())
}

async fn spawn_daemon(config_path: &Path, debug: bool) -> AnyhowResult<()> {
  daemon::spawn(config_path, debug).await?;
  ui::success("Service started in daemon mode");
  if let Ok(port) = read_web_port(config_path) {
    ui::web_address(format!("http://127.0.0.1:{port}"));
  }
  if config_path == AppConfig::default_path() {
    ui::daemon_commands();
  } else {
    ui::hint(format!(
      "Repeat -c FILE for status, restart and stop. Current configuration: {}",
      config_path.display()
    ));
  }
  Ok(())
}

/// Initialize logging subsystem
fn init_logging(debug: bool, machine_output: bool) -> AnyhowResult<()> {
  let filter = if debug {
    EnvFilter::new("debug")
  } else {
    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))
  };

  // Detached startup reserves stderr for the readiness handshake.
  use tracing_subscriber::fmt::writer::BoxMakeWriter;
  let writer = if !machine_output {
    BoxMakeWriter::new(std::io::stdout)
  } else {
    BoxMakeWriter::new(std::io::stderr)
  };
  tracing_subscriber::fmt()
    .with_writer(writer)
    .with_env_filter(filter)
    .with_target(true)
    .init();

  Ok(())
}

/// Handle start command
async fn handle_start(
  config_path: std::path::PathBuf,
  daemon: bool,
  debug: bool,
) -> AnyhowResult<()> {
  if daemon {
    spawn_daemon(&config_path, debug).await?;
    return Ok(());
  }

  ui::header("🚀", "Starting ssh-channels-hub");
  ui::kv_dim("Config", config_path.display());

  let config = AppConfig::from_file(&config_path).context("Failed to load configuration")?;
  let web_port = config
    .checked_web_port()
    .context("Failed local listener validation")?;
  let ssh_config_path = config.ssh_config_path();
  ui::kv("Channels", config.active_channels().count());
  ui::kv_dim("SSH config", ssh_config_path.display());

  info!("Configuration loaded successfully");

  let mut web_config = config.web.clone();
  if let Some(port) = web_port {
    web_config.port = port;
  }
  let reserved_ports = configured_listener_ports(&config);
  let service_manager = Arc::new(ServiceManager::new(config));

  // Start the service
  service_manager
    .start()
    .await
    .context("Failed to start service")?;

  let cancel = CancellationToken::new();
  let web_port = if web_config.enabled {
    let result = web::start(
      &web_config,
      Arc::clone(&service_manager),
      cancel.clone(),
      &config_path,
      &ssh_config_path,
    )
    .await;
    match result {
      Ok(port) => Some(port),
      Err(error) => {
        let web_error = anyhow::Error::new(error).context("Failed to start Web status page");
        if let Err(stop_error) = service_manager.stop().await {
          warn!(error = ?stop_error, "Failed to stop service after Web startup failure");
        }
        return Err(web_error);
      }
    }
  } else {
    None
  };

  // Start IPC listener so "status" command can query this process
  let port = start_ipc_listener(
    &reserved_ports,
    Arc::clone(&service_manager),
    cancel.clone(),
    instance_suffix(&config_path),
  )
  .await
  .context("Failed to start IPC listener for status queries")?;
  write_pid_file(&pid_file_path(&config_path)).context("Write PID file")?;
  debug!(
    "Status query listener on 127.0.0.1:{} (status command will connect here)",
    port
  );

  if let Some(web_port) = web_port {
    write_web_port(&web_port_file_path(&config_path), web_port).context("Write Web port file")?;
    ui::web_address(format!("http://127.0.0.1:{}", web_port));
  } else {
    let _ = std::fs::remove_file(web_port_file_path(&config_path));
  }

  println!();
  ui::info("Service running in foreground. Press Ctrl+C to stop.");
  ui::hint("Use `ssh-channels-hub start -D` to run in daemon mode.");
  println!();

  write_port_file(&port_file_path(&config_path), port)?;
  daemon::ready()?;
  tokio::select! {
      _ = tokio::signal::ctrl_c() => {}
      _ = cancel.cancelled() => {}
  }

  println!();
  ui::step("Shutdown signal received, stopping service...");

  cancel.cancel();
  service_manager
    .stop()
    .await
    .context("Failed to stop service")?;

  ui::success("Service stopped cleanly.");
  Ok(())
}

// ----- IPC: status command connects to main process -----

fn run_dir(config_path: &Path) -> PathBuf {
  config_path
    .parent()
    .unwrap_or_else(|| Path::new("."))
    .to_path_buf()
}

/// Identity is the directory entry used by the CLI. Never resolve the file
/// again during teardown: it may have been edited, removed or relinked.
fn instance_suffix(config: &Path) -> String {
  use sha2::{Digest, Sha256};
  let name = config.file_name().unwrap_or_default();
  if name == "config.toml" {
    String::new()
  } else {
    // Keep runtime names bounded even for long or non-UTF-8 config names.
    let digest = Sha256::digest(name.as_encoded_bytes());
    use std::fmt::Write;
    let mut prefix = String::with_capacity(1 + 2 * digest.len());
    prefix.push('-');
    for byte in digest {
      write!(prefix, "{byte:02x}").expect("writing to a String cannot fail");
    }
    prefix
  }
}

fn runtime_file(config: &Path, suffix: &str) -> PathBuf {
  run_dir(config).join(format!(
    "ssh-channels-hub{}.{suffix}",
    instance_suffix(config)
  ))
}

fn pid_file_path(config_path: &Path) -> PathBuf {
  runtime_file(config_path, "pid")
}

fn port_file_path(config_path: &Path) -> PathBuf {
  runtime_file(config_path, "port")
}

fn web_port_file_path(config_path: &Path) -> PathBuf {
  runtime_file(config_path, "web.port")
}

/// Write PID file (plain text, one number) - standard for Linux daemons.
fn write_pid_file(path: &Path) -> AnyhowResult<()> {
  let pid = std::process::id();
  std::fs::write(path, pid.to_string()).context("Write PID file")?;
  Ok(())
}

/// Write port file (plain text, one number) so status command knows where to connect.
fn write_port_file(path: &Path, port: u16) -> AnyhowResult<()> {
  std::fs::write(path, port.to_string()).context("Write port file")?;
  Ok(())
}

fn write_web_port(path: &Path, port: u16) -> AnyhowResult<()> {
  std::fs::write(path, port.to_string()).context("Write Web port file")?;
  Ok(())
}

fn read_web_port(config_path: &Path) -> AnyhowResult<u16> {
  std::fs::read_to_string(web_port_file_path(config_path))
    .context("Read Web port file")?
    .trim()
    .parse()
    .context("Parse Web port file")
}

/// Wire format for the IPC `status` reply. Distinct from `ServiceStatus` so
/// the runtime types can carry richer enums (with payload) while the on-wire
/// schema stays TOML-friendly.
#[derive(serde::Serialize, serde::Deserialize)]
struct ServiceStatusWire {
  state: String,
  #[serde(default)]
  channels: Vec<ChannelStatusWire>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ChannelStatusWire {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  relay: Option<service::RelayStatus>,
  #[serde(default)]
  activity: service::ChannelActivity,
  #[serde(default)]
  session: Option<service::SessionDiagnostics>,
  #[serde(default)]
  listener: Option<config::Endpoint>,
  name: String,
  #[serde(default)]
  hostname: String,
  #[serde(default)]
  mode: crate::config::ChannelMode,
  direction: String, // "local->remote" / "remote->local"
  local: String,
  remote: String,
  health: String, // "Stopped" / "Connecting" / "Connected" / "Reconnecting" / "Failed"
  #[serde(default)]
  attempt: u32, // 0 when N/A
  #[serde(default)]
  last_error: String, // "" when N/A
}

fn service_state_label(s: &ServiceState) -> &'static str {
  match s {
    ServiceState::Running => "Running",
    ServiceState::Stopped => "Stopped",
    ServiceState::Starting => "Starting",
    ServiceState::Stopping => "Stopping",
    ServiceState::Error(_) => "Error",
  }
}

fn channel_status_to_wire(c: &service::ChannelStatus) -> ChannelStatusWire {
  use service::ChannelHealth;
  let (attempt, last_error) = match &c.health {
    ChannelHealth::Connecting { attempt } => (*attempt, String::new()),
    ChannelHealth::Reconnecting {
      attempt,
      last_error,
    } => (*attempt, last_error.clone()),
    ChannelHealth::Failed { error } => (0, error.clone()),
    _ => (0, String::new()),
  };
  ChannelStatusWire {
    relay: c.relay.clone(),
    activity: c.activity.clone(),
    session: c.session.clone(),
    listener: c.listener.clone(),
    name: c.name.clone(),
    hostname: c.hostname.clone(),
    mode: c.mode,
    direction: c.direction.as_arrow().to_string(),
    local: c.local.clone(),
    remote: c.remote.clone(),
    health: c.health.label().to_owned(),
    attempt,
    last_error,
  }
}

fn wire_to_channel_status(w: ChannelStatusWire) -> AnyhowResult<service::ChannelStatus> {
  use crate::config::Direction;
  let direction = match w.direction.as_str() {
    "local->remote" => Direction::LocalToRemote,
    "remote->local" => Direction::RemoteToLocal,
    other => return Err(anyhow::anyhow!("Unknown direction in IPC: {}", other)),
  };
  let health = match w.health.as_str() {
    "Stopped" => service::ChannelHealth::Stopped,
    "Connecting" => service::ChannelHealth::Connecting { attempt: w.attempt },
    "Connected" => service::ChannelHealth::Connected,
    "Reconnecting" => service::ChannelHealth::Reconnecting {
      attempt: w.attempt,
      last_error: w.last_error,
    },
    "Failed" => service::ChannelHealth::Failed {
      error: w.last_error,
    },
    other => return Err(anyhow::anyhow!("Unknown health in IPC: {}", other)),
  };
  Ok(service::ChannelStatus {
    relay: w.relay,
    activity: w.activity,
    session: w.session,
    listener: w.listener,
    name: w.name,
    hostname: w.hostname,
    direction,
    mode: w.mode,
    local: w.local,
    remote: w.remote,
    health,
  })
}

/// Serialize ServiceStatus to TOML (one-way protocol: server sends, client reads).
fn status_to_toml(status: &service::ServiceStatus) -> String {
  let wire = ServiceStatusWire {
    state: service_state_label(&status.state).to_string(),
    channels: status.channels.iter().map(channel_status_to_wire).collect(),
  };
  // Keep the legacy empty response on serialization failure.
  toml::to_string(&wire).unwrap_or_default()
}

// Match the stale-metadata guard in checked_live_status without resolving DNS.
// Disabled definitions can still refer to listeners from a previous configuration.
fn configured_listener_ports(config: &AppConfig) -> HashSet<u16> {
  config
    .channels
    .iter()
    .filter_map(|c| c.listener())
    .filter(|e| e.unix_path().is_none() && e.port != 0)
    .map(|e| e.port)
    .collect()
}

async fn select_ipc_listener(
  mut listener: TcpListener,
  reserved: &HashSet<u16>,
) -> AnyhowResult<TcpListener> {
  const MAX_IPC_RETRIES: usize = 32;
  // Keep rejected sockets until selection completes so the OS cannot repeat a port.
  let mut rejected = Vec::new();
  while reserved.contains(&listener.local_addr()?.port()) {
    anyhow::ensure!(
      rejected.len() < MAX_IPC_RETRIES,
      "Could not allocate an IPC port distinct from configured listeners"
    );
    rejected.push(listener);
    listener = TcpListener::bind("127.0.0.1:0")
      .await
      .context("Retry IPC listener bind")?;
  }
  Ok(listener)
}

async fn start_ipc_listener(
  reserved: &HashSet<u16>,
  service_manager: Arc<ServiceManager>,
  cancel: CancellationToken,
  suffix: String,
) -> AnyhowResult<u16> {
  let listener = TcpListener::bind("127.0.0.1:0")
    .await
    .context("Bind IPC listener")?;
  let listener = select_ipc_listener(listener, reserved).await?;
  let port = listener
    .local_addr()
    .context("Get IPC listener port")?
    .port();

  tokio::spawn(async move {
    loop {
      tokio::select! {
          _ = cancel.cancelled() => {
              debug!("IPC listener cancelled");
              break;
          }
          accept_result = listener.accept() => {
              match accept_result {
                  Ok((stream, _addr)) => {
                      let manager = Arc::clone(&service_manager);
                      let shutdown = cancel.clone();
                      let suffix = suffix.clone();
                      tokio::spawn(async move {
                          if let Err(e) = handle_ipc_connection(stream, manager, shutdown, &suffix).await {
                              debug!(error = ?e, "IPC connection handler error");
                          }
                      });
                  }
                  Err(e) => {
                      if !cancel.is_cancelled() {
                          debug!(error = ?e, "IPC accept error");
                      }
                      break;
                  }
              }
          }
      }
    }
  });

  Ok(port)
}

/// Read one line (until \n) from stream.
async fn read_line_async(stream: &mut TcpStream) -> AnyhowResult<String> {
  let mut buf = Vec::new();
  let mut one = [0u8; 1];
  loop {
    let n = stream.read(&mut one).await?;
    if n == 0 {
      break;
    }
    if one[0] == b'\n' {
      break;
    }
    anyhow::ensure!(buf.len() < 128, "IPC command too long");
    buf.push(one[0]);
  }
  Ok(String::from_utf8(buf).unwrap_or_default())
}

/// Reject requests for a sibling instance before reading state or cancelling.
/// The default config retains the legacy commands. This guards against stale
/// port files, not malicious clients on the same machine.
async fn handle_ipc_connection(
  mut stream: TcpStream,
  service_manager: Arc<ServiceManager>,
  shutdown: CancellationToken,
  suffix: &str,
) -> AnyhowResult<()> {
  let cmd = read_line_async(&mut stream).await?.trim().to_lowercase();
  if cmd == format!("stop{suffix}") {
    let reply = stream.write_all(b"ok\n").await;
    shutdown.cancel();
    reply?;
    return Ok(());
  }
  anyhow::ensure!(
    cmd == format!("status{suffix}"),
    "Unexpected IPC request or instance"
  );
  let status = service_manager.status().await;
  let body = status_to_toml(&status);
  stream.write_all(body.as_bytes()).await?;
  stream.shutdown().await?;
  Ok(())
}

/// Read port file (plain text) and connect to main process to fetch status.
async fn query_status_via_ipc(config_path: &Path) -> AnyhowResult<service::ServiceStatus> {
  let port = daemon::read_port(config_path)
    .context("Read port file")?
    .context("Read port file (is service running?)")?;
  tokio::time::timeout(Duration::from_secs(3), query_status_port(port, config_path))
    .await
    .context("Status timeout")?
}

async fn query_status_port(port: u16, config: &Path) -> AnyhowResult<service::ServiceStatus> {
  let mut stream = TcpStream::connect(format!("127.0.0.1:{}", port))
    .await
    .context("Connect to service (is it running?)")?;
  stream
    .write_all(format!("status{}\n", instance_suffix(config)).as_bytes())
    .await?;
  stream.shutdown().await?;
  let mut buf = Vec::new();
  stream.read_to_end(&mut buf).await?;
  let body = String::from_utf8(buf).context("IPC response not UTF-8")?;
  parse_status_toml(&body).context("Parse status response")
}

fn is_daemon_unreachable(error: &anyhow::Error) -> bool {
  error.chain().any(|cause| {
    let msg = cause.to_string();
    msg.contains("Read port file")
      || msg.contains("Parse port file")
      || msg.contains("Connect to service")
  })
}

fn parse_status_toml(s: &str) -> AnyhowResult<service::ServiceStatus> {
  let r: ServiceStatusWire = toml::from_str(s).context("Parse status TOML")?;
  let state = match r.state.as_str() {
    "Running" => ServiceState::Running,
    "Stopped" => ServiceState::Stopped,
    "Starting" => ServiceState::Starting,
    "Stopping" => ServiceState::Stopping,
    "Error" => ServiceState::Error(String::new()),
    other => return Err(anyhow::anyhow!("Unknown state: {}", other)),
  };
  let channels: AnyhowResult<Vec<_>> = r.channels.into_iter().map(wire_to_channel_status).collect();
  Ok(service::ServiceStatus {
    state,
    channels: channels?,
  })
}

/// Send "stop" via IPC so daemon exits gracefully; then remove run files.
async fn send_stop_via_ipc(mut stream: TcpStream, config: &Path) -> AnyhowResult<()> {
  stream
    .write_all(format!("stop{}\n", instance_suffix(config)).as_bytes())
    .await?;
  stream.shutdown().await?;
  let mut reply = [0; 3];
  stream
    .read_exact(&mut reply)
    .await
    .context("Read shutdown acknowledgment")?;
  anyhow::ensure!(&reply == b"ok\n", "Invalid shutdown acknowledgment");
  Ok(())
}

async fn handle_stop(config_path: PathBuf) -> AnyhowResult<()> {
  ui::header("🛑", "Stopping ssh-channels-hub");
  daemon::stop(&config_path).await?;
  ui::success("Service stopped.");
  Ok(())
}

async fn handle_restart(config_path: PathBuf, debug: bool) -> AnyhowResult<()> {
  ui::header("🔄", "Restarting ssh-channels-hub");
  let config = AppConfig::from_file(&config_path)?;
  config.checked_web_port()?;
  let channels = config.build_channels()?;
  let preflight = config::check_jump_preflight(&channels, None);
  anyhow::ensure!(
    preflight.errors.is_empty(),
    "{}",
    preflight.errors.join(", ")
  );
  service::group_channels(channels)?;
  daemon::stop(&config_path).await?;
  ui::step("Spawning service in daemon mode…");
  spawn_daemon(&config_path, debug)
    .await
    .context("Failed to start service after restart")?;
  ui::success("Service restarted.");
  Ok(())
}

/// What `render_status_once` produces — the bits needed to draw one frame.
struct StatusFrame {
  status: service::ServiceStatus,
  pid: Option<String>,
  note: Option<String>,
  config_missing: bool,
  config_error: Option<(String, Advice)>,
}

/// Compose the next status frame. Tries IPC first; falls back to reading
/// config.toml and showing each channel as `Stopped`. Both paths are
/// non-blocking enough for the watch loop.
async fn render_status_once(config_path: &Path) -> StatusFrame {
  // IPC fast path — daemon is alive
  match query_status_via_ipc(config_path).await {
    Ok(status) => {
      let pid = std::fs::read_to_string(pid_file_path(config_path))
        .ok()
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
      return StatusFrame {
        status,
        pid,
        note: None,
        config_missing: false,
        config_error: None,
      };
    }
    Err(e) if !is_daemon_unreachable(&e) => {
      return StatusFrame {
        status: service::ServiceStatus {
          state: ServiceState::Stopped,
          channels: Vec::new(),
        },
        pid: None,
        note: None,
        config_missing: false,
        config_error: Some((
          format!("Failed to query daemon status: {}", e),
          diagnostic::IPC,
        )),
      };
    }
    Err(_) => {}
  }

  if !config_path.exists() {
    return StatusFrame {
      status: service::ServiceStatus {
        state: ServiceState::Stopped,
        channels: Vec::new(),
      },
      pid: None,
      note: None,
      config_missing: true,
      config_error: None,
    };
  }

  match AppConfig::from_file(config_path) {
    Ok(config) => {
      // Build a Stopped ServiceStatus from the declared channels so the
      // renderer can show the topology the user is going to bring up.
      let channels: Vec<service::ChannelStatus> = config
        .active_channels()
        .map(|c| service::ChannelStatus {
          relay: c
            .via_ssh
            .as_ref()
            .zip(c.target.as_ref())
            .map(|(alias, target)| service::RelayStatus {
              via_ssh: alias.clone(),
              target: target.clone(),
            }),
          name: c.name.clone(),
          hostname: c.hostname.clone(),
          direction: c.direction,
          mode: c.mode,
          local: c
            .relay_label()
            .or_else(|| c.local.as_ref().map(ToString::to_string))
            .unwrap_or_else(|| c.mode.label().into()),
          remote: c.remote.to_string(),
          activity: Default::default(),
          listener: None,
          session: None,
          health: service::ChannelHealth::Stopped,
        })
        .collect();
      StatusFrame {
        status: service::ServiceStatus {
          state: ServiceState::Stopped,
          channels,
        },
        pid: None,
        note: Some(
          "Service is not running. Run `schub start -D` with the same -c option.".to_string(),
        ),
        config_missing: false,
        config_error: None,
      }
    }
    Err(_) => StatusFrame {
      status: service::ServiceStatus {
        state: ServiceState::Stopped,
        channels: Vec::new(),
      },
      pid: None,
      note: None,
      config_missing: false,
      config_error: Some((
        "Could not read or parse configuration".into(),
        diagnostic::CONFIG,
      )),
    },
  }
}

fn selected_rows<'a>(
  frame: &'a StatusFrame,
  view: &cli::StatusView,
) -> Result<Vec<&'a service::ChannelStatus>, &'static str> {
  if frame.config_missing {
    return Err("configuration missing");
  }
  if frame.config_error.is_some() {
    return Err("status unavailable");
  }
  let rows = &frame.status.channels;
  if let Some(name) = &view.name {
    let mut matched = rows.iter().filter(|row| row.name == *name);
    let row = matched.next().ok_or("channel not found")?;
    if matched.next().is_some() {
      return Err("ambiguous channel name");
    }
    return Ok(vec![row]);
  }
  Ok(
    rows
      .iter()
      .filter(|row| !view.failed || row.needs_attention())
      .collect(),
  )
}

fn draw_status_frame(
  frame: &StatusFrame,
  path: &Path,
  view: &cli::StatusView,
  json: bool,
) -> AnyhowResult<()> {
  let rows = selected_rows(frame, view);
  let issue = if frame.config_missing {
    diagnostic::CONFIG
  } else if let Some((_, advice)) = &frame.config_error {
    *advice
  } else {
    diagnostic::SELECTION
  };
  if json {
    let mut snapshot = serde_json::json!({
      "state":service_state_label(&frame.status.state),
      "ready":ready(&frame.status,None),
      "error":rows.as_ref().err(),
      "channels":rows.as_deref().unwrap_or_default().iter().map(|row|channel_status_to_wire(row)).collect::<Vec<_>>(),
    });
    if rows.is_err() {
      snapshot["advice"] = serde_json::json!(issue);
    }
    println!("{snapshot}");
  } else if frame.config_missing {
    ui::header("📋", "Service Status");
    ui::fail(format!(
      "Configuration file not found: {}",
      ui::single_line(&path.display().to_string())
    ));
    ui::hint(issue.to_string());
    ui::hint("Run `schub generate` to scaffold a config.toml from ~/.ssh/config.");
    if view.name.is_none() {
      return Ok(());
    }
  } else if let Some((err, _)) = &frame.config_error {
    ui::fail(format!("Status unavailable: {}", ui::single_line(err)));
    ui::hint(issue.to_string());
  } else if let Ok(rows) = &rows {
    ui::print_status_view(
      &frame.status,
      rows,
      path,
      frame.pid.as_deref(),
      frame.note.as_deref(),
      view.verbose || view.name.is_some(),
    );
  } else if let Err(reason) = rows {
    ui::hint(issue.to_string());
    ui::fail(format!(
      "{}: {reason}",
      ui::single_line(view.name.as_deref().unwrap_or("status"))
    ));
  }
  rows.map(|_| ()).map_err(anyhow::Error::msg)
}

/// ANSI clear screen + cursor-home. Used at the start of each watch frame so
/// the new render replaces the previous one in place.
const ANSI_CLEAR_HOME: &str = "\x1b[2J\x1b[H";

/// Handle status command: one-shot render by default; with `--watch`, re-render
/// every `interval` seconds until Ctrl+C.
fn ready(status: &service::ServiceStatus, channel: Option<&str>) -> bool {
  if status.state != ServiceState::Running {
    return false;
  }
  if let Some(name) = channel {
    let mut rows = status.channels.iter().filter(|c| c.name == name);
    return rows.next().is_some_and(|c| c.health.is_connected()) && rows.next().is_none();
  }
  !status.channels.is_empty() && status.connected_count() == status.channels.len()
}

async fn wait_ready(path: &Path, timeout: u32, channel: Option<&str>) -> AnyhowResult<()> {
  let poll = async {
    loop {
      if let Ok(status) = query_status_via_ipc(path).await
        && ready(&status, channel)
      {
        return;
      }
      tokio::time::sleep(Duration::from_millis(250)).await;
    }
  };
  tokio::select! {
    _ = tokio::signal::ctrl_c() => anyhow::bail!("Wait interrupted"),
    result = tokio::time::timeout(Duration::from_secs(timeout.into()),poll) =>
      result.with_context(|| format!("Timed out after {timeout}s waiting for {}",channel.unwrap_or("all channels"))),
  }
}

async fn handle_status(
  config_path: PathBuf,
  watch: bool,
  interval: u64,
  json: bool,
  require_all: bool,
  view: cli::StatusView,
) -> AnyhowResult<()> {
  if !watch {
    let frame = render_status_once(&config_path).await;
    draw_status_frame(&frame, &config_path, &view, json)?;
    anyhow::ensure!(
      !require_all || ready(&frame.status, None),
      "Service is not ready"
    );
    return Ok(());
  }

  let interval = interval.max(1);
  let mut ticker = tokio::time::interval(Duration::from_secs(interval));
  // If a render takes longer than `interval`, drop the missed ticks rather
  // than burst-firing — we always want one render per real-time interval.
  ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

  use std::io::Write;
  loop {
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            if json {return Ok(());}
            // Leave the user's terminal in a clean state on exit.
            println!();
            ui::info("Exited watch mode.");
            return Ok(());
        }
        _ = ticker.tick() => {}
    }

    let frame = render_status_once(&config_path).await;
    if json {
      let _ = draw_status_frame(&frame, &config_path, &view, true);
      continue;
    }
    // Best-effort clear; if the terminal doesn't support ANSI (e.g. legacy
    // cmd.exe), output appends and the user still sees the latest frame.
    print!("{}", ANSI_CLEAR_HOME);
    // In watch mode we swallow config-load errors — the frame's already been
    // rendered (the error path inside draw_status_frame prints before
    // returning) and we want to keep polling so the user sees recovery the
    // moment they fix the file.
    let _ = draw_status_frame(&frame, &config_path, &view, false);
    println!();
    ui::hint(format!(
      "↻ Refreshing every {}s. Press Ctrl+C to exit.",
      interval
    ));
    let _ = std::io::stdout().flush();
  }
}

#[derive(Default, serde::Serialize)]
struct CheckReport {
  failure: Option<Advice>,
  warnings: Vec<String>,
  errors: Vec<String>,
  channels: Vec<serde_json::Value>,
}

impl CheckReport {
  fn finish(mut self, result: AnyhowResult<()>, json: bool) -> AnyhowResult<()> {
    let advice = result.is_err().then_some(self.failure).flatten();
    if let Some(help) = advice
      && !json
    {
      crate::ui::hint(help.to_string());
      crate::ui::hint(diagnostic::GUIDE);
    }
    if json {
      if let Err(error) = &result {
        self.errors.push(error.to_string());
      }
      let mut output = serde_json::json!({"ok":result.is_ok(),"warnings":self.warnings,"errors":self.errors,"channels":self.channels});
      if let Some(help) = advice {
        output["advice"] = serde_json::json!(help);
        output["help_url"] = diagnostic::GUIDE.into();
      }
      println!("{output}");
    }
    result
  }
}

fn print_diagnostics(warnings: &[String], errors: &[String]) {
  for warning in warnings {
    ui::warn(warning);
  }
  for error in errors {
    ui::fail(error);
  }
}

fn handle_validate(
  path: &Path,
  strict: bool,
  json: bool,
  report: &mut CheckReport,
) -> AnyhowResult<(AppConfig, Vec<config::ChannelConfig>)> {
  if !json {
    ui::header("🔍", "Validating configuration");
    ui::kv_dim("Config", path.display());
  }
  let (config, warnings) = AppConfig::load_for_validation(path).map_err(|error| {
    if json {
      anyhow::anyhow!("Cannot read or parse configuration")
    } else {
      anyhow::anyhow!("Invalid configuration: {error}")
    }
  })?;
  report.warnings = warnings;
  for channel in &config.channels {
    if let Err(error) = channel.validate() {
      report.errors.push(error.to_string());
    }
  }
  if !json {
    print_diagnostics(&report.warnings, &report.errors);
  }
  anyhow::ensure!(
    report.errors.is_empty(),
    "Invalid configuration: {} invalid channel(s)",
    report.errors.len()
  );
  if let Some(port) = config.checked_web_port()?
    && port != config.web.port
    && !json
  {
    ui::hint(format!(
      "Web status port {} conflicts with a channel; it will use {}.",
      config.web.port, port
    ));
  }
  if !json {
    ui::kv_dim("SSH config", config.ssh_config_path().display());
  }
  let channels = config.build_channels().inspect_err(|_| {
    if !json {
      ui::hint("Check that each hostname matches an SSH Host alias with HostName and User set.");
    }
  })?;
  let preflight = config::check_jump_preflight(&channels, None);
  if !json {
    print_diagnostics(&preflight.warnings, &preflight.errors);
  }
  report.warnings.extend(preflight.warnings);
  report.errors.extend(preflight.errors);
  anyhow::ensure!(
    report.errors.is_empty(),
    "ProxyJump preflight failed: {} error(s)",
    report.errors.len()
  );
  service::group_channels(channels.clone())?;
  if json {
    report.channels = channels
      .iter()
      .map(|c| {
        let mut row = serde_json::json!({"name":c.name,"hostname":c.hostname});
        if let config::ChannelTypeParams::Relay { via, target, .. } = &c.params {
          row["via_ssh"] = serde_json::json!(via.hostname);
          row["target"] = serde_json::json!(target);
        }
        row
      })
      .collect();
  }
  let count = report.warnings.len();
  anyhow::ensure!(
    !strict || count == 0,
    "Strict validation failed with {count} warning(s)"
  );
  if !json {
    ui::success(format!(
      "Configuration is valid — {} channel(s) resolved.",
      channels.len()
    ));
    if !channels.is_empty() {
      ui::subheader("  Resolved channels:");
      for ch in &channels {
        ui::resolved_channel_line(&ch.name, &ch.username, &ch.host, ch.port, &ch.params);
      }
    }
  }
  Ok((config, channels))
}

fn write_scaffold(input: &Path, output: &Path, scaffold: &str, force: bool) -> AnyhowResult<()> {
  use std::io::{ErrorKind, Write};
  let replace = if force {
    match output.symlink_metadata() {
      Ok(metadata) => {
        anyhow::ensure!(
          metadata.is_file(),
          "Refusing to replace a symlink or non-regular file: {}",
          output.display()
        );
        anyhow::ensure!(
          !same_file::is_same_file(ssh_config::expand_tilde(input)?, output)?,
          "Refusing to replace the input SSH configuration"
        );
        true
      }
      Err(e) if e.kind() == ErrorKind::NotFound => false,
      Err(e) => return Err(e.into()),
    }
  } else {
    false
  };
  let dir = output
    .parent()
    .filter(|p| !p.as_os_str().is_empty())
    .unwrap_or(Path::new("."));
  let mut file = tempfile::NamedTempFile::new_in(dir).context("Create temporary scaffold")?;
  file
    .write_all(scaffold.as_bytes())
    .context("Write configuration scaffold")?;
  if replace {
    file.persist(output).context("Replace configuration file")?;
  } else if let Err(error) = file.persist_noclobber(output) {
    if error.error.kind() == ErrorKind::AlreadyExists {
      anyhow::bail!(
        "{} already exists. Choose a new path or use --force to replace a regular file",
        output.display()
      );
    }
    return Err(error).context("Create configuration file");
  }
  Ok(())
}

/// Handle generate command: scaffold a config.toml from existing SSH config aliases.
///
/// Emits one commented-out `[[channels]]` template per SSH alias plus a
/// `[reconnection]` default block. The user uncomments the channels they want
/// and fills in ports.
async fn handle_generate(
  ssh_config: Option<std::path::PathBuf>,
  output: Option<std::path::PathBuf>,
  force: bool,
) -> AnyhowResult<()> {
  let ssh_config_path = ssh_config.unwrap_or_else(default_ssh_config_path);

  ui::header("📝", "Generating config.toml scaffold");
  ui::kv_dim("SSH config", ssh_config_path.display());

  let entries = parse_ssh_config(&ssh_config_path).context("Failed to parse SSH config file")?;

  if entries.is_empty() {
    ui::warn(format!(
      "No usable Host blocks found in {}",
      ssh_config_path.display()
    ));
    ui::hint("Add at least one Host with HostName and User, then re-run `generate`.");
  }

  let output_path = output.unwrap_or_else(|| {
    std::env::current_dir()
      .unwrap_or_else(|_| std::path::PathBuf::from("."))
      .join("config.toml")
  });

  let scaffold = AppConfig::generate_scaffold(&entries);

  write_scaffold(&ssh_config_path, &output_path, &scaffold, force)?;

  ui::kv("Output", output_path.display());
  ui::kv("Templates", entries.len());

  println!();
  ui::success("Configuration scaffold written.");

  if !entries.is_empty() {
    println!();
    ui::subheader("  Hosts found in SSH config:");
    for entry in &entries {
      let target = entry.hostname.as_deref().unwrap_or("?");
      let key_info = match &entry.identity_file {
        Some(path) => format!("key: {}", path.display()),
        None => "no IdentityFile (password required)".to_string(),
      };
      ui::host_entry_line(
        &entry.host,
        target,
        &key_info,
        entry.identity_file.is_some(),
      );
    }
  }

  let needs_password: Vec<_> = entries
    .iter()
    .filter(|e| e.identity_file.is_none())
    .collect();
  if !needs_password.is_empty() {
    println!();
    ui::warn(format!(
      "{} host(s) have no IdentityFile — fill in [auth.<alias>].password in {}",
      needs_password.len(),
      output_path.display()
    ));
  }

  println!();
  ui::hint("All [[channels]] entries are commented out. Uncomment the ones you need");
  ui::hint("and replace LOCAL_PORT / REMOTE_PORT with concrete ports (or host:port).");

  Ok(())
}

/// Handle hosts command: report whether SSH config aliases are usable here.
async fn handle_hosts(
  ssh_config: Option<std::path::PathBuf>,
  format: HostOutputFormat,
) -> AnyhowResult<()> {
  let ssh_config_path = ssh_config.unwrap_or_else(default_ssh_config_path);
  let entries = parse_ssh_config(&ssh_config_path).context("Failed to parse SSH config file")?;
  let reports = analyze_hosts(&entries);

  match format {
    HostOutputFormat::Json => {
      println!(
        "{}",
        serde_json::to_string_pretty(&reports).context("Serialize host report as JSON")?
      );
    }
    HostOutputFormat::Table => {
      render_hosts_table(&ssh_config_path, &reports);
    }
  }

  Ok(())
}

fn render_hosts_table(ssh_config_path: &Path, reports: &[HostSupportReport]) {
  ui::header("🖥️", "SSH host support");
  ui::kv_dim("SSH config", ssh_config_path.display());
  ui::kv("Hosts", reports.len());

  if reports.is_empty() {
    println!();
    ui::warn("No Host blocks found.");
    ui::hint("Add Host aliases to SSH config, then re-run `ssh-channels-hub hosts`.");
    return;
  }

  println!();
  for report in reports {
    let target = report.hostname.as_deref().unwrap_or("?");
    let status = match report.status {
      HostSupportStatus::Supported => "supported",
      HostSupportStatus::Unsupported => "unsupported",
    };

    println!("  [{}] -> {}  {}", report.alias, target, status);

    match report.status {
      HostSupportStatus::Supported => {
        for warning in &report.warnings {
          println!("      warning: {}", warning);
        }
      }
      HostSupportStatus::Unsupported => {
        for reason in &report.reasons {
          println!("      reason: {}", reason);
        }
      }
    }
  }
}

fn matches_channel(conn: &config::ConnectionConfig, row: &service::ChannelStatus) -> bool {
  // Older IPC snapshots render TCP IPv6 addresses without brackets.
  fn endpoint_matches(endpoint: &config::Endpoint, value: &str) -> bool {
    endpoint.to_string() == value
      || (endpoint.unix_path().is_none()
        && endpoint.host.contains(':')
        && format!("{}:{}", endpoint.host, endpoint.port) == value)
  }
  conn.name == row.name
    && conn.hostname == row.hostname
    && conn.direction == row.direction
    && conn.mode == row.mode
    && endpoint_matches(&conn.remote, &row.remote)
    && match (&conn.via_ssh, &conn.target, &row.relay) {
      (Some(alias), Some(target), Some(relay)) => {
        alias == &relay.via_ssh && target == &relay.target
      }
      (None, None, None) => match &conn.local {
        Some(local) => endpoint_matches(local, &row.local),
        None => conn.mode.label() == row.local,
      },
      _ => false,
    }
}

async fn check_channel(
  conn: &config::ConnectionConfig,
  rows: &mut Vec<service::ChannelStatus>,
) -> AnyhowResult<&'static str> {
  let mut matches = rows
    .iter()
    .enumerate()
    .filter(|(_, row)| matches_channel(conn, row));
  let (index, _) = matches
    .next()
    .context("no matching channel in the running service")?;
  anyhow::ensure!(
    matches.next().is_none(),
    "ambiguous channel in the running service"
  );
  let row = rows.swap_remove(index);
  anyhow::ensure!(
    row.health.is_connected(),
    "channel is not connected ({:?})",
    row.health
  );
  let Some(local) = conn.listener() else {
    return Ok("remote listener registered (reported by service)");
  };
  #[cfg(unix)]
  if let Some(path) = local.unix_path() {
    tokio::time::timeout(
      Duration::from_secs(2),
      tokio::net::UnixStream::connect(path),
    )
    .await
    .context("local socket timed out")?
    .context("local socket unavailable")?;
    return Ok("connected channel, local socket accepted a connection");
  }
  // Legacy daemons report only the configured endpoint.
  let bound = row.listener.as_ref().unwrap_or(local);
  anyhow::ensure!(
    bound.unix_path().is_none() && bound.port != 0 && (local.port == 0 || local.port == bound.port),
    "Invalid or unavailable TCP listener"
  );
  anyhow::ensure!(
    test_port_connection(&bound.host, bound.port).await?,
    "local listener {bound} unavailable"
  );
  Ok("connected channel, local TCP listener accepted a connection")
}

fn overlaps_ipc(ip: std::net::IpAddr) -> bool {
  let ip = ip.to_canonical();
  ip.is_unspecified() || ip == std::net::Ipv4Addr::LOCALHOST
}

async fn checked_live_status(
  config_path: &Path,
  config: &AppConfig,
  port: u16,
) -> AnyhowResult<service::ServiceStatus> {
  // Do not send an IPC command to a configured listener via stale metadata.
  // A disabled listener may still be running until the next restart.
  for local in config.channels.iter().filter_map(|c| c.listener()) {
    if local.port == port && local.unix_path().is_none() {
      let mut addresses = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::net::lookup_host((local.host.as_str(), port)),
      )
      .await
      .context("Listener lookup timed out")??
      .peekable();
      anyhow::ensure!(
        addresses.peek().is_some(),
        "Could not resolve local listener {local}"
      );
      anyhow::ensure!(
        !addresses.any(|addr| overlaps_ipc(addr.ip())),
        "IPC port overlaps a configured local listener"
      );
    }
  }
  let status = tokio::time::timeout(Duration::from_secs(3), query_status_port(port, config_path))
    .await
    .context("Timed out waiting for service status")?
    .context("Cannot verify channels without live service status")?;
  anyhow::ensure!(
    status.state == ServiceState::Running,
    "Service is not running"
  );

  Ok(status)
}

async fn handle_test(
  config_path: PathBuf,
  json: bool,
  report: &mut CheckReport,
) -> AnyhowResult<()> {
  if !json {
    ui::header("🧪", "Testing channels");
    ui::kv_dim("Config", config_path.display());
  }
  let config = AppConfig::from_file(&config_path).context("Failed to load configuration");
  let config = if json {
    config.map_err(|_| anyhow::anyhow!("Failed to load configuration"))?
  } else {
    config?
  };
  if config.active_channels().next().is_none() {
    if !json {
      ui::warn("No enabled channels.");
    }
    report.warnings.push("No enabled channels.".into());
    return Ok(());
  }
  let port = daemon::read_port(&config_path)?
    .context("Cannot verify channels without live service status")?;
  let mut status = checked_live_status(&config_path, &config, port).await?;
  let mut failed = 0;
  for conn in config.active_channels() {
    let check = check_channel(conn, &mut status.channels).await;
    let ok = check.is_ok();
    let message = match check {
      Ok(message) => message.to_owned(),
      Err(error) => {
        failed += 1;
        format!("{error:#}")
      }
    };
    if json {
      report
        .channels
        .push(serde_json::json!({"name":conn.name,"ok":ok,"message":message}));
    } else {
      let line = ui::single_line(&format!("{} — {message}", conn.name));
      if ok {
        ui::success(line)
      } else {
        ui::fail(line)
      }
    }
  }
  if !json {
    ui::kv("Passed", config.active_channels().count() - failed);
    ui::kv("Failed", failed);
    ui::hint(
      "Application reachability was not tested. Use a protocol client from the listener side.",
    );
  }
  anyhow::ensure!(failed == 0, "{failed} channel check(s) failed");
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::config::Direction;
  use crate::service::{ChannelHealth, ChannelStatus, ServiceState, ServiceStatus};

  #[tokio::test]
  async fn ipc_reselects_a_port_reserved_by_a_disabled_listener() {
    let first = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = first.local_addr().unwrap().port();
    let config: AppConfig = toml::from_str(&format!(
      r#"
      [hosts.demo]
      inactive = {{ L = {port}, enabled = false }}
      dynamic = {{ L = "auto:5432" }}
      remote = {{ R = 80 }}
      active = {{ L = 443 }}
    "#
    ))
    .unwrap();
    let reserved = configured_listener_ports(&config);
    assert_eq!(reserved, HashSet::from([port, 443]));
    let selected = select_ipc_listener(first, &reserved).await.unwrap();
    assert!(!reserved.contains(&selected.local_addr().unwrap().port()));
  }

  #[tokio::test]
  async fn ipc_selection_fails_when_every_port_is_reserved() {
    let first = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let reserved = (1..=u16::MAX).collect();
    let error = select_ipc_listener(first, &reserved).await.unwrap_err();
    assert!(error.to_string().contains("Could not allocate an IPC port"));
  }

  fn ch(name: &str, health: ChannelHealth) -> ChannelStatus {
    ChannelStatus {
      relay: None,
      activity: Default::default(),
      listener: None,
      session: None,
      name: name.to_string(),
      hostname: "db-server".to_string(),
      direction: Direction::LocalToRemote,
      mode: crate::config::ChannelMode::Tcp,
      local: "127.0.0.1:3306".to_string(),
      remote: "db.internal:3306".to_string(),
      health,
    }
  }

  #[test]
  fn filtering_keeps_service_readiness_and_includes_degraded_gateways() {
    let mut degraded = ch("gateway", ChannelHealth::Connected);
    degraded.mode = crate::config::ChannelMode::HttpGateway;
    degraded.activity.gateway = Some(crate::http_gateway::GatewayStats {
      health: crate::http_gateway::stats::UpstreamHealth::Degraded,
      ..Default::default()
    });
    let mut frame = StatusFrame {
      status: ServiceStatus {
        state: ServiceState::Running,
        channels: vec![ch("ok", ChannelHealth::Connected), degraded],
      },
      pid: None,
      note: None,
      config_error: None,
      config_missing: false,
    };
    let view = cli::StatusView {
      failed: true,
      ..Default::default()
    };
    assert_eq!(selected_rows(&frame, &view).unwrap().len(), 1);
    assert!(ready(&frame.status, None));
    frame.status.channels.push(ch(
      "retry",
      ChannelHealth::Reconnecting {
        attempt: 1,
        last_error: "offline".into(),
      },
    ));
    frame.status.channels.push(ch(
      "failed",
      ChannelHealth::Failed {
        error: "bad key".into(),
      },
    ));
    assert_eq!(selected_rows(&frame, &view).unwrap().len(), 3);
    assert!(!ready(&frame.status, None));
  }

  #[test]
  fn readiness_requires_a_running_nonempty_set_and_unambiguous_selection() {
    let mut snapshot = ServiceStatus {
      state: ServiceState::Running,
      channels: vec![],
    };
    assert!(!ready(&snapshot, None));
    snapshot.channels.push(ch("db", ChannelHealth::Connected));
    assert!(ready(&snapshot, None));
    assert!(ready(&snapshot, Some("db")));
    snapshot.channels.push(ch("db", ChannelHealth::Connected));
    assert!(!ready(&snapshot, Some("db")));
    snapshot.state = ServiceState::Stopped;
    assert!(!ready(&snapshot, None));
  }

  #[tokio::test(start_paused = true)]
  async fn wait_honors_overall_timeout_when_daemon_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let start = tokio::time::Instant::now();
    let err = wait_ready(&dir.path().join("config.toml"), 2, None)
      .await
      .unwrap_err();
    assert!(err.to_string().contains("Timed out"));
    assert!(start.elapsed() >= Duration::from_secs(2));
  }

  #[test]
  fn port_requires_a_unique_connected_tcp_listener() {
    let mut row = ch("db", ChannelHealth::Connected);
    row.listener = Some(config::Endpoint::tcp("::1", 1234));
    let mut snapshot = ServiceStatus {
      state: ServiceState::Running,
      channels: vec![row.clone()],
    };
    assert_eq!(snapshot.listener_port("db").unwrap(), 1234);
    assert!(snapshot.listener_port("other").is_err());
    snapshot.channels.push(row);
    assert!(snapshot.listener_port("db").is_err());
    snapshot.channels.pop();
    snapshot.channels[0].health = ChannelHealth::Stopped;
    assert!(snapshot.listener_port("db").is_err());
  }

  #[test]
  fn ipc_overlap_checks_resolved_addresses() {
    for ip in [
      "::ffff:0.0.0.0",
      "::ffff:127.0.0.1",
      "0.0.0.0",
      "::",
      "127.0.0.1",
    ] {
      assert!(overlaps_ipc(ip.parse().unwrap()));
    }
    for ip in ["127.0.0.2", "::1", "::ffff:127.0.0.2"] {
      assert!(!overlaps_ipc(ip.parse().unwrap()));
    }
  }

  #[test]
  fn matches_legacy_ipv6_status_endpoints() {
    let config: config::ConnectionConfig = toml::from_str(
      r#"
name="db"
hostname="db-server"
direction="local->remote"
local="[::1]:3306"
remote="db.internal:3306"
"#,
    )
    .unwrap();
    let mut row = ch("db", ChannelHealth::Connected);
    row.local = "::1:3306".into();
    assert!(matches_channel(&config, &row));
    row.local = "[::1]:3306".into();
    assert!(matches_channel(&config, &row));
    row.local = "::1:3307".into();
    assert!(!matches_channel(&config, &row));
  }

  fn round_trip(status: ServiceStatus) -> ServiceStatus {
    let toml = status_to_toml(&status);
    parse_status_toml(&toml).expect("parse round-trip")
  }

  #[test]
  fn status_preserves_gateway_mode_and_defaults_legacy_status_to_tcp() {
    let mut channel = ch("gateway", ChannelHealth::Connected);
    channel.mode = crate::config::ChannelMode::HttpGateway;
    channel.direction = Direction::RemoteToLocal;
    let status = ServiceStatus {
      state: ServiceState::Running,
      channels: vec![channel],
    };
    let encoded = status_to_toml(&status);
    let parsed = parse_status_toml(&encoded).unwrap();
    assert_eq!(
      parsed.channels[0].mode,
      crate::config::ChannelMode::HttpGateway
    );
    let legacy = encoded.replace("mode = \"http-gateway\"\n", "");
    let parsed = parse_status_toml(&legacy).unwrap();
    assert_eq!(parsed.channels[0].mode, crate::config::ChannelMode::Tcp);
  }

  #[test]
  fn session_diagnostics_round_trip_through_daemon_status() {
    let mut channel = ch("db", ChannelHealth::Connected);
    let session = service::SessionDiagnostics {
      active_relays: 3,
      rtt_ms: Some(21),
      kex: "test".into(),
      last_disconnect: Some("reset".into()),
      ..Default::default()
    };
    channel.session = Some(session.clone());
    let status = round_trip(ServiceStatus {
      state: ServiceState::Running,
      channels: vec![channel],
    });
    assert_eq!(status.channels[0].session, Some(session));
  }

  #[test]
  fn status_roundtrips_connected_channel() {
    let s = ServiceStatus {
      state: ServiceState::Running,
      channels: vec![ch("db", ChannelHealth::Connected)],
    };
    let r = round_trip(s);
    assert_eq!(r.state, ServiceState::Running);
    assert_eq!(r.channels.len(), 1);
    assert!(matches!(r.channels[0].health, ChannelHealth::Connected));
    assert_eq!(r.channels[0].name, "db");
    assert_eq!(r.channels[0].hostname, "db-server");
    assert_eq!(r.channels[0].direction, Direction::LocalToRemote);
  }

  #[test]
  fn status_roundtrips_reconnecting_with_attempt_and_error() {
    let s = ServiceStatus {
      state: ServiceState::Running,
      channels: vec![ch(
        "web",
        ChannelHealth::Reconnecting {
          attempt: 7,
          last_error: "connection refused".to_string(),
        },
      )],
    };
    let r = round_trip(s);
    match &r.channels[0].health {
      ChannelHealth::Reconnecting {
        attempt,
        last_error,
      } => {
        assert_eq!(*attempt, 7);
        assert_eq!(last_error, "connection refused");
      }
      other => panic!("expected Reconnecting, got {:?}", other),
    }
  }

  #[test]
  fn status_roundtrips_failed_with_error() {
    let s = ServiceStatus {
      state: ServiceState::Error("boom".to_string()),
      channels: vec![ch(
        "db",
        ChannelHealth::Failed {
          error: "auth failed".to_string(),
        },
      )],
    };
    let r = round_trip(s);
    // ServiceState::Error message isn't preserved on the wire — only the kind
    // is. That's intentional (the wire stays flat), document via assert.
    assert_eq!(r.state, ServiceState::Error(String::new()));
    match &r.channels[0].health {
      ChannelHealth::Failed { error } => assert_eq!(error, "auth failed"),
      other => panic!("expected Failed, got {:?}", other),
    }
  }

  #[test]
  fn status_roundtrips_connecting_with_attempt() {
    let s = ServiceStatus {
      state: ServiceState::Starting,
      channels: vec![ch("db", ChannelHealth::Connecting { attempt: 3 })],
    };
    let r = round_trip(s);
    match &r.channels[0].health {
      ChannelHealth::Connecting { attempt } => assert_eq!(*attempt, 3),
      other => panic!("expected Connecting, got {:?}", other),
    }
  }

  #[test]
  fn status_roundtrips_stopped_with_empty_channels() {
    let s = ServiceStatus {
      state: ServiceState::Stopped,
      channels: vec![],
    };
    let r = round_trip(s);
    assert_eq!(r.state, ServiceState::Stopped);
    assert!(r.channels.is_empty());
  }

  #[test]
  fn parse_rejects_unknown_state() {
    let bogus = r#"state = "Levitating"
"#;
    assert!(parse_status_toml(bogus).is_err());
  }

  #[test]
  fn parse_rejects_unknown_health() {
    let bogus = r#"state = "Running"
[[channels]]
name = "x"
direction = "local->remote"
local = "127.0.0.1:1"
remote = "127.0.0.1:2"
health = "Floating"
"#;
    assert!(parse_status_toml(bogus).is_err());
  }

  #[test]
  fn parse_rejects_unknown_direction() {
    let bogus = r#"state = "Running"
[[channels]]
name = "x"
direction = "sideways"
local = "127.0.0.1:1"
remote = "127.0.0.1:2"
health = "Connected"
"#;
    assert!(parse_status_toml(bogus).is_err());
  }

  #[tokio::test]
  async fn render_status_reports_daemon_protocol_errors() {
    let unique = format!(
      "ssh-channels-hub-status-test-{}-{}",
      std::process::id(),
      std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
    );
    let dir = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(&dir).unwrap();
    let config_path = dir.join("config.toml");
    std::fs::write(&config_path, "[reconnection]\n").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    write_port_file(&port_file_path(&config_path), port).unwrap();
    let server = tokio::spawn(async move {
      let (mut stream, _) = listener.accept().await.unwrap();
      let _ = read_line_async(&mut stream).await.unwrap();
      stream.write_all(b"not valid toml").await.unwrap();
      stream.shutdown().await.unwrap();
    });

    let frame = render_status_once(&config_path).await;
    server.await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
      frame
        .config_error
        .as_ref()
        .is_some_and(|(e, _)| e.contains("Failed to query daemon status")),
      "expected daemon query error, got {:?}",
      frame.config_error
    );
  }

  #[test]
  fn parse_back_compat_defaults_attempt_and_error_to_zero_and_empty() {
    // Minimal channel TOML — attempt/last_error omitted — should still parse
    // (serde defaults). Ensures the wire stays forgiving across versions.
    let minimal = r#"state = "Running"
[[channels]]
name = "x"
direction = "local->remote"
local = "127.0.0.1:1"
remote = "127.0.0.1:2"
health = "Connected"
"#;
    let r = parse_status_toml(minimal).expect("minimal channel parses");
    assert_eq!(r.channels.len(), 1);
    assert!(r.channels[0].hostname.is_empty());
    assert!(matches!(r.channels[0].health, ChannelHealth::Connected));
  }
}
