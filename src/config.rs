use crate::error::{AppError, Result};
use crate::ssh_config;
mod shorthand;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
pub(crate) use shorthand::forward_endpoints;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};

const WEB_HOST: &str = "127.0.0.1";

#[cfg(not(windows))]
fn resolve_unix_config_dir(
  xdg_config_home: Option<PathBuf>,
  home_dir: Option<PathBuf>,
) -> Option<PathBuf> {
  xdg_config_home
    .filter(|path| path.is_absolute())
    .or_else(|| home_dir.map(|home| home.join(".config")))
}

/// Tunnel direction. `LocalToRemote` ≈ `ssh -L`, `RemoteToLocal` ≈ `ssh -R`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
  LocalToRemote,
  RemoteToLocal,
}

impl Direction {
  pub fn as_arrow(self) -> &'static str {
    match self {
      Direction::LocalToRemote => "local->remote",
      Direction::RemoteToLocal => "remote->local",
    }
  }
}

impl<'de> Deserialize<'de> for Direction {
  fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
  where
    D: Deserializer<'de>,
  {
    let s = String::deserialize(deserializer)?;
    match s.as_str() {
      "local->remote" => Ok(Direction::LocalToRemote),
      "remote->local" => Ok(Direction::RemoteToLocal),
      other => Err(serde::de::Error::custom(format!(
        "invalid direction '{}', expected \"local->remote\" or \"remote->local\"",
        other
      ))),
    }
  }
}

impl Serialize for Direction {
  fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
  where
    S: Serializer,
  {
    serializer.serialize_str(self.as_arrow())
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointScheme {
  Unix,
  Http,
  Https,
}

impl EndpointScheme {
  fn as_str(self) -> &'static str {
    match self {
      Self::Unix => "unix",
      Self::Http => "http",
      Self::Https => "https",
    }
  }
}

/// `host:port`, `[ipv6]:port`, bare `port` (host defaults to 127.0.0.1), or an
/// HTTP/HTTPS URL (path components are ignored). For unix:/absolute/path,
/// host holds the socket path and port is unused.
///
/// Examples:
/// - `"3306"`                        → `127.0.0.1:3306`
/// - `"0.0.0.0:8022"`                → `0.0.0.0:8022`
/// - `"db.internal:5432"`            → `db.internal:5432`
/// - `"[::1]:3306"`                  → `::1:3306`
/// - `"https://api.internal/v1"`     → `api.internal:443`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
  pub host: String,
  pub port: u16,
  pub scheme: Option<EndpointScheme>,
}

impl Endpoint {
  pub fn unix_path(&self) -> Option<&str> {
    (self.scheme == Some(EndpointScheme::Unix)).then_some(&self.host)
  }

  pub(crate) fn tcp(host: &str, port: u16) -> Self {
    Self {
      host: host.into(),
      port,
      scheme: None,
    }
  }

  pub(crate) fn parse(s: &str) -> Result<Self> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
      return Err(AppError::Config(
        "endpoint cannot be empty; expected \"port\", \"host:port\", or an HTTP/HTTPS URL"
          .to_string(),
      ));
    }

    if let Some(path) = trimmed.strip_prefix("unix:/") {
      if path.split('/').any(|part| matches!(part, "" | "." | ".."))
        || path.chars().any(char::is_control)
        || s != trimmed
      {
        return Err(AppError::Config(format!(
          "invalid Unix socket path {s:?}, expected unix:/absolute/path"
        )));
      }
      return Ok(Self {
        host: format!("/{path}"),
        port: 0,
        scheme: Some(EndpointScheme::Unix),
      });
    }

    if trimmed.contains("://") {
      return Self::parse_url(trimmed);
    }

    if let Ok(port) = trimmed.parse::<u16>() {
      return Ok(Endpoint {
        host: "127.0.0.1".to_string(),
        port,
        scheme: None,
      });
    }

    if let Some(rest) = trimmed.strip_prefix('[') {
      let (host, port_str) = rest.split_once("]:").ok_or_else(|| {
        AppError::Config(format!(
          "invalid endpoint '{}': bracketed IPv6 must be in \"[addr]:port\" form",
          s
        ))
      })?;
      if host.is_empty() {
        return Err(AppError::Config(format!(
          "invalid endpoint '{}': empty IPv6 host",
          s
        )));
      }
      let port = port_str
        .parse::<u16>()
        .map_err(|e| AppError::Config(format!("invalid endpoint '{}': bad port: {}", s, e)))?;
      return Ok(Endpoint {
        host: host.to_string(),
        port,
        scheme: None,
      });
    }

    // rsplit so bare IPv6 (ambiguous) is forced into the [] branch above.
    let (host, port_str) = trimmed.rsplit_once(':').ok_or_else(|| {
      AppError::Config(format!(
        "invalid endpoint '{}': expected \"port\", \"host:port\", or an HTTP/HTTPS URL",
        s
      ))
    })?;
    if host.is_empty() {
      return Err(AppError::Config(format!(
        "invalid endpoint '{}': host cannot be empty",
        s
      )));
    }
    let port = port_str
      .parse::<u16>()
      .map_err(|e| AppError::Config(format!("invalid endpoint '{}': bad port: {}", s, e)))?;
    Ok(Endpoint {
      host: host.to_string(),
      port,
      scheme: None,
    })
  }

  fn parse_url(s: &str) -> Result<Self> {
    let (scheme, rest) = s
      .split_once("://")
      .expect("URL parsing is only attempted when a scheme separator is present");
    let (scheme, default_port) = if scheme.eq_ignore_ascii_case("http") {
      (EndpointScheme::Http, 80)
    } else if scheme.eq_ignore_ascii_case("https") {
      (EndpointScheme::Https, 443)
    } else {
      return Err(AppError::Config(format!(
        "invalid endpoint '{}': unsupported URL scheme '{}'; expected \"http\" or \"https\"",
        s, scheme
      )));
    };

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
      return Err(AppError::Config(format!(
        "invalid endpoint '{}': URL host cannot be empty",
        s
      )));
    }
    if authority.contains('@') {
      return Err(AppError::Config(format!(
        "invalid endpoint '{}': URL userinfo is not supported",
        s
      )));
    }

    let endpoint = if authority.starts_with('[') {
      if authority.contains("]:") {
        authority.to_string()
      } else {
        format!("{}:{}", authority, default_port)
      }
    } else {
      match authority.matches(':').count() {
        0 => format!("{}:{}", authority, default_port),
        1 => authority.to_string(),
        _ => {
          return Err(AppError::Config(format!(
            "invalid endpoint '{}': IPv6 URL hosts must be bracketed",
            s
          )));
        }
      }
    };

    let mut parsed = Self::parse(&endpoint)?;
    parsed.scheme = Some(scheme);
    Ok(parsed)
  }
}

impl<'de> Deserialize<'de> for Endpoint {
  fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
  where
    D: Deserializer<'de>,
  {
    let s = String::deserialize(deserializer)?;
    Endpoint::parse(&s).map_err(serde::de::Error::custom)
  }
}

impl Serialize for Endpoint {
  fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
  where
    S: Serializer,
  {
    if self.unix_path().is_some() {
      return serializer.collect_str(self);
    }
    let authority = if self.host.contains(':') {
      format!("[{}]:{}", self.host, self.port)
    } else {
      format!("{}:{}", self.host, self.port)
    };
    match self.scheme {
      Some(scheme) => serializer.serialize_str(&format!("{}://{}", scheme.as_str(), authority)),
      None => serializer.serialize_str(&authority),
    }
  }
}

impl std::fmt::Display for Endpoint {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    if let Some(path) = self.unix_path() {
      write!(f, "unix:{path}")
    } else if self.host.contains(':') {
      write!(f, "[{}]:{}", self.host, self.port)
    } else {
      write!(f, "{}:{}", self.host, self.port)
    }
  }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChannelMode {
  #[default]
  Tcp,
  HttpGateway,
  Socks5,
  Http,
  Mixed,
}

impl ChannelMode {
  pub fn label(self) -> &'static str {
    match self {
      Self::Tcp => "TCP",
      Self::HttpGateway => "HTTP gateway",
      Self::Socks5 => "SOCKS5",
      Self::Http => "HTTP",
      Self::Mixed => "Mixed (SOCKS5/HTTP)",
    }
  }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GatewayTimeouts {
  pub connect_secs: Option<std::num::NonZeroU32>,
  pub response_header_secs: Option<std::num::NonZeroU32>,
}

/// Channel definition referencing an SSH config Host alias.
///
/// `local` / `remote` always name the address on that side; `direction` picks
/// which side listens:
/// - `local->remote` (ssh -L): listen on `local`, forward to `remote`.
/// - `remote->local` (ssh -R): server binds `remote`, bridge to `local` here.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "shorthand::RawChannel")]
pub struct ConnectionConfig {
  /// Inactive definitions are retained for editing but do not create routes.
  pub enabled: bool,
  pub name: String,
  /// SSH config Host alias (the `<alias>` in a `Host <alias>` block).
  pub hostname: String,
  pub direction: Direction,
  pub local: Option<Endpoint>,
  /// SSH alias that opens the target connection for a reverse TCP relay.
  pub via_ssh: Option<String>,
  pub target: Option<Endpoint>,
  pub remote: Endpoint,
  #[serde(default)]
  pub mode: ChannelMode,
  pub gateway_timeouts: Option<GatewayTimeouts>,
}

/// SSH channel configuration (runtime — built by combining config.toml + ~/.ssh/config)
#[derive(Debug, Clone)]
pub struct ChannelConfig {
  /// Channel name/identifier
  pub name: String,
  /// SSH config Host alias used by this channel.
  pub hostname: String,
  /// Remote host address (resolved from SSH config HostName)
  pub host: String,
  /// SSH port (resolved from SSH config Port, default 22)
  pub port: u16,
  /// SSH username (resolved from SSH config User)
  pub username: String,
  pub auth: AuthConfig,
  pub params: ChannelTypeParams,
  pub gateway_timeouts: GatewayTimeouts,
  /// Ordered ProxyJump chain. Empty when the target is dialed directly.
  /// Each hop is reached by opening a `direct-tcpip` channel on the previous
  /// hop's SSH session (first hop is dialed via plain TCP).
  pub proxy_jumps: Vec<JumpHopConfig>,
}

/// One hop in a ProxyJump chain. Built only from data the tool can read
/// non-interactively: a `Host <alias>` block in `~/.ssh/config` providing
/// HostName/User/Port and an unencrypted IdentityFile for publickey auth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JumpHopConfig {
  /// SSH config alias the hop was resolved from (for error messages).
  pub alias: String,
  pub host: String,
  pub port: u16,
  pub username: String,
  pub key_path: PathBuf,
}

/// Parameters for each underlying SSH channel type. Names mirror RFC 4254.
#[derive(Debug, Clone)]
pub enum ChannelTypeParams {
  Relay {
    remote: Endpoint,
    target: Endpoint,
    via: Box<ChannelConfig>,
  },
  /// Session dependency with no listener or standalone status row.
  RelayExit,
  /// Fixed forward with a Unix socket on at least one side.
  Stream {
    direction: Direction,
    local: Endpoint,
    remote: Endpoint,
  },
  /// Local port forwarding (ssh -L): listen locally, forward to remote dest.
  DirectTcpIp {
    listen_host: String,
    local_port: u16,
    dest_host: String,
    dest_port: u16,
  },
  /// Remote dynamic forwarding with client-side proxy negotiation.
  ReverseProxy {
    mode: ChannelMode,
    remote_bind_host: String,
    remote_bind_port: u16,
  },
  /// Remote port forwarding (ssh -R): server binds port, we connect to local and bridge.
  ForwardedTcpIp {
    remote_bind_host: String,
    remote_bind_port: u16,
    local_connect_host: String,
    local_connect_port: u16,
    mode: ChannelMode,
  },
}

/// Authentication configuration (runtime — used by SSH layer)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AuthConfig {
  /// Password authentication
  #[serde(rename = "password")]
  Password { password: String },
  /// Private key authentication
  #[serde(rename = "key")]
  Key {
    /// Path to private key file
    key_path: PathBuf,
    /// Optional passphrase for the key
    passphrase: Option<String>,
  },
}

/// Per-host credential override.
///
/// SSH config (`~/.ssh/config`) cannot store secrets — Password / IdentityFile passphrase
/// live here. Both fields are optional; provide whichever applies for the host.
///
/// Resolution rules (see `AppConfig::build_channels`):
/// - If `password` is set, password auth is used regardless of any IdentityFile in SSH config.
/// - Otherwise the host's IdentityFile is required, and `passphrase` is attached to it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuthOverride {
  #[serde(default)]
  pub password: Option<String>,
  #[serde(default)]
  pub passphrase: Option<String>,
}

/// Application configuration
///
/// Host info (HostName / User / Port / IdentityFile) lives in `~/.ssh/config`.
/// This file defines:
/// - which channels to bring up (`[[channels]]`, referencing SSH config aliases)
/// - per-host credentials SSH config can't hold (`[auth.<alias>]`)
/// - reconnection policy
/// - local Web status page settings
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(try_from = "shorthand::RawApp")]
pub struct AppConfig {
  /// Optional override for the SSH config file path. None → `~/.ssh/config`.
  #[serde(default)]
  pub ssh_config: Option<PathBuf>,
  /// Channels referencing SSH config Host aliases
  #[serde(default)]
  pub channels: Vec<ConnectionConfig>,
  /// Per-host credential overrides keyed by SSH config Host alias.
  /// Only required when SSH config alone can't authenticate (password, key with passphrase).
  #[serde(default)]
  pub auth: HashMap<String, AuthOverride>,
  /// Reconnection settings
  #[serde(default)]
  pub reconnection: ReconnectionConfig,
  /// Local Web status page settings
  #[serde(default)]
  pub web: WebConfig,
}

/// Local Web status page configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebConfig {
  /// Serve the status page after startup.
  #[serde(default = "default_web_enabled")]
  pub enabled: bool,
  /// Preferred loopback port.
  #[serde(default = "default_web_port")]
  pub port: u16,
  /// Fail when `port` is occupied instead of trying subsequent ports.
  #[serde(default)]
  pub strict: bool,
}

/// Reconnection configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReconnectionConfig {
  /// Maximum retry attempts (0 = unlimited)
  #[serde(default = "default_max_retries")]
  pub max_retries: u32,
  /// Optional per-cycle sleep budget, including jitter. Zero skips inner retries.
  #[serde(default)]
  pub max_total_delay_secs: Option<u64>,
  /// Initial delay in seconds before retry
  #[serde(default = "default_initial_delay")]
  pub initial_delay_secs: u64,
  /// Maximum delay in seconds between retries
  #[serde(default = "default_max_delay")]
  pub max_delay_secs: u64,
  /// Use exponential backoff (true) or fixed interval (false)
  #[serde(default = "default_use_exponential")]
  pub use_exponential_backoff: bool,
}

fn default_max_retries() -> u32 {
  0 // Unlimited by default
}

fn default_initial_delay() -> u64 {
  1
}

fn default_max_delay() -> u64 {
  30
}

fn default_use_exponential() -> bool {
  true
}

fn default_web_enabled() -> bool {
  true
}

fn default_web_port() -> u16 {
  9090
}

impl Default for WebConfig {
  fn default() -> Self {
    Self {
      enabled: default_web_enabled(),
      port: default_web_port(),
      strict: false,
    }
  }
}

impl Default for ReconnectionConfig {
  fn default() -> Self {
    Self {
      max_retries: default_max_retries(),
      max_total_delay_secs: None,
      initial_delay_secs: default_initial_delay(),
      max_delay_secs: default_max_delay(),
      use_exponential_backoff: default_use_exponential(),
    }
  }
}

impl ChannelConfig {
  pub(crate) fn routes(&self) -> impl Iterator<Item = &Self> {
    std::iter::once(self).chain(match &self.params {
      ChannelTypeParams::Relay { via, .. } => Some(via.as_ref()),
      _ => None,
    })
  }
}

impl ConnectionConfig {
  pub(crate) fn relay_label(&self) -> Option<String> {
    Some(format!(
      "{} via {}",
      self.target.as_ref()?,
      self.via_ssh.as_ref()?
    ))
  }

  /// Check channel semantics without reading SSH configuration or probing ports.
  pub(crate) fn validate(&self) -> Result<()> {
    if self.via_ssh.is_some() || self.target.is_some() {
      if self.direction != Direction::RemoteToLocal
        || self.mode != ChannelMode::Tcp
        || self.local.is_some()
        || self.remote.scheme.is_some()
        || self.gateway_timeouts.is_some()
        || self
          .target
          .as_ref()
          .is_none_or(|t| t.scheme.is_some() || t.port == 0)
        || self
          .via_ssh
          .as_deref()
          .is_none_or(|v| v.is_empty() || v.chars().any(|c| c.is_control() || c.is_whitespace()))
      {
        return Err(AppError::Config(format!(
          "Channel '{}': via_ssh requires a reverse TCP target and SSH alias, without local",
          self.name
        )));
      }
      return Ok(());
    }
    if self.gateway_timeouts.is_some() && self.mode != ChannelMode::HttpGateway {
      return Err(AppError::Config(format!(
        "Channel '{}': gateway_timeouts requires http-gateway mode",
        self.name
      )));
    }
    let local_socket = self.local.as_ref().and_then(Endpoint::unix_path);
    if local_socket.is_some() && !cfg!(unix) {
      return Err(AppError::Config(format!(
        "Channel '{}': local Unix sockets require Unix",
        self.name
      )));
    }
    if (local_socket.is_some() || self.remote.unix_path().is_some())
      && self.mode != ChannelMode::Tcp
    {
      return Err(AppError::Config(format!(
        "Channel '{}': Unix sockets require fixed forwarding (tcp mode)",
        self.name
      )));
    }
    if self.mode != ChannelMode::Tcp && self.direction != Direction::RemoteToLocal {
      return Err(AppError::Config(format!(
        "Channel '{}': {} requires remote->local direction",
        self.name,
        self.mode.label()
      )));
    }
    if matches!(
      self.mode,
      ChannelMode::Socks5 | ChannelMode::Http | ChannelMode::Mixed
    ) {
      if self.local.is_some() {
        return Err(AppError::Config(format!(
          "Channel '{}': omit local for {} proxy",
          self.name,
          self.mode.label()
        )));
      }
      return Ok(());
    }
    let local = self.local.as_ref().ok_or_else(|| {
      AppError::Config(format!(
        "Channel '{}': {} requires local",
        self.name,
        self.mode.label()
      ))
    })?;
    if self.mode == ChannelMode::Tcp {
      return Ok(());
    }
    if local.scheme == Some(EndpointScheme::Http) {
      return Err(AppError::Config(format!(
        "Channel '{}': mode \"http-gateway\" requires local to be an HTTPS gateway URL or host:port (TLS)",
        self.name
      )));
    }
    let remote_is_loopback = self
      .remote
      .host
      .parse::<IpAddr>()
      .map(|address| address.is_loopback())
      .unwrap_or_else(|_| self.remote.host.eq_ignore_ascii_case("localhost"));
    if !remote_is_loopback {
      return Err(AppError::Config(format!(
        "Channel '{}': mode \"http-gateway\" requires a loopback remote listener because the SSH tunnel carries HTTP",
        self.name
      )));
    }
    Ok(())
  }

  /// `(host, port)` bound on this machine, or `None` for Unix or remote listeners.
  pub fn local_listen_bind(&self) -> Option<(String, u16)> {
    self
      .listener()
      .filter(|e| e.unix_path().is_none())
      .map(|e| (e.host.clone(), e.port))
  }

  pub fn listener(&self) -> Option<&Endpoint> {
    match (&self.local, self.direction) {
      (Some(endpoint), Direction::LocalToRemote) => Some(endpoint),
      _ => None,
    }
  }
}

impl AppConfig {
  /// Load configuration from a TOML file
  pub fn from_file(path: impl AsRef<std::path::Path>) -> Result<Self> {
    let config = Self::load(path.as_ref(), |_| {})?;
    for channel in &config.channels {
      channel.validate()?;
    }
    Ok(config)
  }

  fn load(path: &Path, mut ignored: impl FnMut(serde_ignored::Path<'_>)) -> Result<Self> {
    let content = std::fs::read_to_string(path)
      .map_err(|e| AppError::Config(format!("Failed to read config file: {e}")))?;
    let parse_error = |e| AppError::Config(format!("Failed to parse config: {e}"));
    let de = toml::Deserializer::parse(&content).map_err(parse_error)?;
    serde_ignored::deserialize(de, &mut ignored).map_err(parse_error)
  }

  /// Parse and collect warnings before checking individual channel semantics.
  /// Callers must validate the channels before using the configuration.
  pub fn load_for_validation(path: &Path) -> Result<(Self, Vec<String>)> {
    let mut warnings = Vec::new();
    let config = Self::load(path, |key| {
      warnings.push(format!("Unknown configuration field: {key}"))
    })?;
    let mut names = HashMap::new();
    for (index, channel) in config.channels.iter().enumerate() {
      let name = channel.name.trim();
      let number = index + 1;
      if name.is_empty() {
        warnings.push(format!("Channel #{number} has a blank name"));
      } else if let Some(first) = names.get(name) {
        warnings.push(format!(
          "Duplicate channel name {name:?} in channels #{first} and #{number}"
        ));
      } else {
        names.insert(name, number);
      }
    }
    let mut unused = config
      .auth
      .keys()
      .filter(|alias| {
        !config
          .channels
          .iter()
          .any(|channel| &channel.hostname == *alias || channel.via_ssh.as_ref() == Some(*alias))
      })
      .collect::<Vec<_>>();
    unused.sort();
    for alias in unused {
      warnings.push(format!("Unused authentication override for {alias:?}"));
    }
    Ok((config, warnings))
  }

  /// Default config file candidates (first existing wins; if none exist, first is used).
  /// Order: current directory, then `$XDG_CONFIG_HOME` (`~/.config` by default) on Unix
  /// or `%APPDATA%` on Windows.
  pub fn default_path_candidates() -> Vec<PathBuf> {
    let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut candidates = vec![current_dir.join("config.toml")];

    #[cfg(windows)]
    let config_dir = dirs::config_dir();
    #[cfg(not(windows))]
    let config_dir = resolve_unix_config_dir(
      std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
      dirs::home_dir(),
    );

    if let Some(mut path) = config_dir {
      path.push("ssh-channels-hub");
      path.push("config.toml");
      candidates.push(path);
    }
    candidates
  }

  /// Get default configuration file path: first candidate that exists, or first candidate.
  pub fn default_path() -> PathBuf {
    for path in Self::default_path_candidates() {
      if path.exists() {
        return path;
      }
    }
    Self::default_path_candidates()
      .into_iter()
      .next()
      .unwrap_or_else(|| PathBuf::from("config.toml"))
  }

  /// Resolved SSH config path (override from config.toml or platform default).
  pub fn ssh_config_path(&self) -> PathBuf {
    self
      .ssh_config
      .clone()
      .unwrap_or_else(ssh_config::default_ssh_config_path)
  }

  /// Enabled channels in declaration order, shared by runtime and probes.
  pub fn active_channels(&self) -> impl Iterator<Item = &ConnectionConfig> {
    self.channels.iter().filter(|c| c.enabled)
  }

  /// Reject local listeners that the operating system cannot bind together.
  pub fn validate_local_listeners(&self) -> Result<()> {
    // ponytail: O(n²) startup validation; use indexed bind keys if channel counts become large.
    for (index, left) in self.channels.iter().enumerate() {
      if !left.enabled {
        continue;
      }
      let Some(a) = left.listener() else { continue };

      for right in &self.channels[index + 1..] {
        if !right.enabled {
          continue;
        }
        if let Some(path) = a.unix_path()
          && right.listener().and_then(Endpoint::unix_path) == Some(path)
        {
          return Err(AppError::Config(format!(
            "local listener conflict on {a}: channels '{}' and '{}'",
            left.name, right.name
          )));
        }
        if let Some(b) = right.listener()
          && a.port != 0
          && a.port == b.port
          && listen_hosts_conflict(&a.host, &b.host)
        {
          return Err(AppError::Config(format!(
            "local listener conflict on port {}: channel '{}' ({}) conflicts with channel '{}' ({})",
            a.port, left.name, a.host, right.name, b.host
          )));
        }
      }
    }

    Ok(())
  }

  /// Validate channel listeners and select the Web port they leave available.
  pub(crate) fn checked_web_port(&self) -> Result<Option<u16>> {
    self.validate_local_listeners()?;
    if !self.web.enabled {
      return Ok(None);
    }

    let conflicts = |port| {
      self.active_channels().find_map(|channel| {
        let local = channel.listener()?;
        (port != 0 && local.port == port && listen_hosts_conflict(WEB_HOST, &local.host))
          .then_some((channel, local))
      })
    };

    if self.web.strict {
      if let Some((channel, local)) = conflicts(self.web.port) {
        return Err(AppError::Config(format!(
          "Web listener {}:{} conflicts with channel '{}' ({})",
          WEB_HOST, self.web.port, channel.name, local
        )));
      }
      return Ok(Some(self.web.port));
    }

    (self.web.port..=u16::MAX)
      .find(|port| conflicts(*port).is_none())
      .map(Some)
      .ok_or_else(|| {
        AppError::Config(format!(
          "no Web status port at or above {} is available after channel listeners",
          self.web.port
        ))
      })
  }

  /// Build runtime channel configs by resolving each `[[channels]]` entry against
  /// the SSH config and applying any `[auth.<alias>]` overrides.
  pub fn build_channels(&self) -> Result<Vec<ChannelConfig>> {
    // A legacy empty configuration still checks its SSH file before restart.
    if !self.channels.is_empty() && self.active_channels().next().is_none() {
      return Ok(Vec::new());
    }
    let ssh_config_path = self.ssh_config_path();
    let entries = ssh_config::parse_ssh_config(&ssh_config_path).map_err(|e| {
      AppError::Config(format!(
        "Failed to read SSH config at {}: {}",
        ssh_config_path.display(),
        e
      ))
    })?;

    let by_alias: HashMap<&str, &ssh_config::SshConfigEntry> =
      entries.iter().map(|e| (e.host.as_str(), e)).collect();

    let default_keys = ssh_config::default_identity_file_candidates();

    let mut channels = Vec::new();
    for conn in self.active_channels() {
      conn.validate()?;
      let resolve = |alias: &str, params| -> Result<ChannelConfig> {
        let entry = by_alias.get(alias).copied().ok_or_else(|| {
          AppError::Config(format!(
            "Channel '{}' references host alias '{}', but no `Host {}` block exists in {}",
            conn.name,
            alias,
            alias,
            ssh_config_path.display()
          ))
        })?;

        let host = entry.hostname.clone().ok_or_else(|| {
          AppError::Config(format!("SSH config Host '{}' is missing `HostName`", alias))
        })?;

        let username = entry.user.clone().ok_or_else(|| {
          AppError::Config(format!("SSH config Host '{}' is missing `User`", alias))
        })?;

        let port = entry.port.unwrap_or(22);

        let override_ = self.auth.get(alias);
        let auth = resolve_auth(alias, entry, override_)?;

        // Honor ProxyCommand `ssh <alias> -W %h:%p` as a stand-in for ProxyJump
        // on SSH configs that predate OpenSSH 7.3. Only when ProxyJump is empty
        // — explicit ProxyJump always wins. Any other ProxyCommand shape errors.
        let entry_for_jump_resolution: ssh_config::SshConfigEntry;
        let entry_to_resolve: &ssh_config::SshConfigEntry = if !entry.proxy_jump.is_empty() {
          entry
        } else if let Some(cmd) = entry.proxy_command.as_deref() {
          let alias = parse_proxy_command_to_alias(cmd).ok_or_else(|| {
            AppError::Config(format!(
              "Channel host '{}' has `ProxyCommand {}`, which this tool does not understand. \
             Only one ProxyCommand shape is supported: `ssh <alias> -W %h:%p` (treated as \
             ProxyJump <alias>). Upgrade OpenSSH and switch to `ProxyJump <alias>`, or \
             rewrite the directive into that exact form.",
              alias, cmd
            ))
          })?;
          entry_for_jump_resolution = ssh_config::SshConfigEntry {
            proxy_jump: vec![alias],
            ..entry.clone()
          };
          &entry_for_jump_resolution
        } else {
          entry
        };

        let proxy_jumps = resolve_jump_chain(alias, entry_to_resolve, &by_alias, &default_keys)?;

        Ok(ChannelConfig {
          gateway_timeouts: conn.gateway_timeouts.unwrap_or_default(),
          name: conn.name.clone(),
          hostname: alias.to_owned(),
          host,
          port,
          username,
          auth,
          params,
          proxy_jumps,
        })
      };

      let params = match (conn.direction, &conn.local) {
        (direction, Some(local))
          if local.unix_path().is_some() || conn.remote.unix_path().is_some() =>
        {
          ChannelTypeParams::Stream {
            direction,
            local: local.clone(),
            remote: conn.remote.clone(),
          }
        }
        (_, None) if let (Some(alias), Some(target)) = (&conn.via_ssh, &conn.target) => {
          ChannelTypeParams::Relay {
            remote: conn.remote.clone(),
            target: target.clone(),
            via: Box::new(resolve(alias, ChannelTypeParams::RelayExit)?),
          }
        }
        (_, None) => ChannelTypeParams::ReverseProxy {
          mode: conn.mode,
          remote_bind_host: conn.remote.host.clone(),
          remote_bind_port: conn.remote.port,
        },
        (Direction::LocalToRemote, Some(local)) => ChannelTypeParams::DirectTcpIp {
          listen_host: local.host.clone(),
          local_port: local.port,
          dest_host: conn.remote.host.clone(),
          dest_port: conn.remote.port,
        },
        (Direction::RemoteToLocal, Some(local)) => ChannelTypeParams::ForwardedTcpIp {
          remote_bind_host: conn.remote.host.clone(),
          remote_bind_port: conn.remote.port,
          local_connect_host: local.host.clone(),
          local_connect_port: local.port,
          mode: conn.mode,
        },
      };

      channels.push(resolve(&conn.hostname, params)?);
    }
    Ok(channels)
  }

  /// Render a commented-out config.toml scaffold from SSH config entries.
  /// Used by the `generate` subcommand.
  pub fn generate_scaffold(entries: &[ssh_config::SshConfigEntry]) -> String {
    let mut out = String::new();
    out.push_str("# SSH Channels Hub configuration\n");
    out.push_str("# Host info (HostName / User / Port / IdentityFile) is read from\n");
    out.push_str("# ~/.ssh/config. This file only defines channels and per-host\n");
    out.push_str("# credentials that SSH config can't hold (passwords / passphrases).\n\n");

    if entries.is_empty() {
      out.push_str("# No usable Host blocks were found in ~/.ssh/config.\n");
      out.push_str("# Add at least one with HostName and User, then re-run `generate`.\n\n");
    } else {
      out.push_str("# --- Channel templates ---\n");
      out.push_str("# direction: \"local->remote\" (ssh -L) or \"remote->local\" (ssh -R).\n");
      out.push_str(
        "# local / remote: \"host:port\" (host defaults to 127.0.0.1) or HTTP/HTTPS URL.\n# Fixed forwards accept unix:/absolute/path. Local sockets require Unix.\n# Remote sockets require server support for SSH streamlocal forwarding.\n\n",
      );
      out.push_str(
        "# For remote->local, omit local for unauthenticated proxy modes: socks5, http, mixed.\n",
      );
      out.push_str(
        "# Bind remote to loopback on a trusted server. See examples/reverse-socks5.toml.\n\n",
      );
      for entry in entries {
        let target = entry.hostname.as_deref().unwrap_or("?");
        out.push_str(&format!("# Host alias: {} ({})\n", entry.host, target));
        out.push_str("# [[channels]]\n");
        out.push_str(&format!("# name      = \"{}-tunnel\"\n", entry.host));
        out.push_str(&format!("# hostname  = \"{}\"\n", entry.host));
        out.push_str("# direction = \"local->remote\"\n");
        out.push_str("# local     = \"LOCAL_PORT\"        # e.g. \"8080\" or \"127.0.0.1:8080\"\n");
        out.push_str("# remote    = \"REMOTE_PORT\"       # e.g. \"80\" or \"127.0.0.1:80\"\n\n");
      }

      let needs_auth: Vec<&ssh_config::SshConfigEntry> = entries
        .iter()
        .filter(|e| e.identity_file.is_none())
        .collect();
      if !needs_auth.is_empty() {
        out.push_str("# --- Credentials for password-auth hosts ---\n");
        out.push_str(
          "# These hosts have no IdentityFile in ~/.ssh/config; provide a password here.\n\n",
        );
        for entry in &needs_auth {
          out.push_str(&format!("# [auth.{}]\n", entry.host));
          out.push_str("# password = \"...\"\n\n");
        }
      } else {
        out.push_str("# --- Credential overrides (optional) ---\n");
        out.push_str("# Add a [auth.<alias>] table only when the alias needs a password\n");
        out.push_str("# or its IdentityFile is protected by a passphrase.\n");
        out.push_str("# [auth.example-alias]\n");
        out.push_str("# password = \"...\"\n");
        out.push_str("# # or: passphrase = \"...\"\n\n");
      }
    }

    out.push_str("# --- Reconnection settings ---\n");
    out.push_str("[reconnection]\n");
    out.push_str("max_retries = 0\n");
    out.push_str(
      "# max_total_delay_secs = 120  # optional per-cycle sleep budget including jitter\n",
    );
    out.push_str("initial_delay_secs = 1\n");
    out.push_str("max_delay_secs = 30\n");
    out.push_str("use_exponential_backoff = true\n");
    out.push_str("\n# --- Local Web status page ---\n");
    out.push_str("[web]\n");
    out.push_str("enabled = true\n");
    out.push_str("port = 9090\n");
    out.push_str("strict = false\n");

    out
  }
}

pub(crate) fn listen_hosts_conflict(left: &str, right: &str) -> bool {
  match (left.parse::<IpAddr>(), right.parse::<IpAddr>()) {
    (Ok(IpAddr::V4(left)), Ok(IpAddr::V4(right))) => {
      left == Ipv4Addr::UNSPECIFIED || right == Ipv4Addr::UNSPECIFIED || left == right
    }
    (Ok(IpAddr::V6(left)), Ok(IpAddr::V6(right))) => {
      left.is_unspecified() || right.is_unspecified() || left == right
    }
    (Err(_), Err(_)) => left.eq_ignore_ascii_case(right),
    _ => false,
  }
}

/// Recognize a single hard-coded ProxyCommand shape as a ProxyJump stand-in.
///
/// Supported: `ssh <alias> -W %h:%p` and `ssh -W %h:%p <alias>` (both ASCII
/// whitespace-separated; no extra flags). Returns `Some(alias)` on match,
/// `None` for any other shape. Deliberately narrow — the caller turns `None`
/// into a clear, actionable error.
pub(crate) fn parse_proxy_command_to_alias(cmd: &str) -> Option<String> {
  let tokens: Vec<&str> = cmd.split_whitespace().collect();
  if tokens.len() != 4 || tokens[0] != "ssh" {
    return None;
  }
  // The two accepted orderings differ only in where `-W %h:%p` sits.
  // Anywhere `-W` appears, the next token must be `%h:%p` and the remaining
  // token must be the alias (a non-flag bareword).
  let w_pos = tokens.iter().position(|t| *t == "-W")?;
  let percent_pos = w_pos + 1;
  if percent_pos >= tokens.len() || tokens[percent_pos] != "%h:%p" {
    return None;
  }
  let alias_pos = (1..tokens.len()).find(|&i| i != w_pos && i != percent_pos)?;
  let alias = tokens[alias_pos];
  if alias.is_empty() || alias.starts_with('-') || alias.contains('@') || alias.contains(':') {
    return None;
  }
  Some(alias.to_string())
}

/// Resolve the ordered ProxyJump chain for a channel.
///
/// Scope: each token in the entry's `ProxyJump` directive must be a Host alias
/// that has its own `Host <alias>` block in `~/.ssh/config`. Raw `user@host:port`
/// forms are rejected with a clear message asking the user to define an alias.
/// Each hop must have HostName, User, and an IdentityFile (explicit on the
/// alias, inherited from `Host *`, or one of the default `~/.ssh/id_*` files).
/// Passphrase-protected keys and password auth are not supported on jumps —
/// the encryption check happens at connect time when the key is actually loaded.
fn resolve_jump_chain(
  channel_alias: &str,
  entry: &ssh_config::SshConfigEntry,
  by_alias: &HashMap<&str, &ssh_config::SshConfigEntry>,
  default_keys: &[PathBuf],
) -> Result<Vec<JumpHopConfig>> {
  let mut chain = Vec::with_capacity(entry.proxy_jump.len());

  for token in &entry.proxy_jump {
    if token.contains('@') || token.contains(':') {
      return Err(AppError::Config(format!(
        "Channel host '{}' has ProxyJump '{}' written as a raw target. \
         This tool only supports ProxyJump values that reference a `Host <alias>` \
         block in {}. Define one for '{}' and replace the ProxyJump value with \
         the alias.",
        channel_alias, token, "~/.ssh/config", token,
      )));
    }

    let jump_entry = by_alias.get(token.as_str()).copied().ok_or_else(|| {
      AppError::Config(format!(
        "Channel host '{}' has ProxyJump '{}', but no `Host {}` block exists in \
         ~/.ssh/config. Define it (HostName + User + IdentityFile) or remove \
         the ProxyJump reference.",
        channel_alias, token, token,
      ))
    })?;

    let host = jump_entry.hostname.clone().ok_or_else(|| {
      AppError::Config(format!(
        "ProxyJump alias '{}' (used by channel host '{}') is missing `HostName`",
        token, channel_alias
      ))
    })?;
    let username = jump_entry.user.clone().ok_or_else(|| {
      AppError::Config(format!(
        "ProxyJump alias '{}' (used by channel host '{}') is missing `User`",
        token, channel_alias
      ))
    })?;
    let port = jump_entry.port.unwrap_or(22);

    let key_path = if let Some(key_path) = jump_entry.identity_file.clone() {
      key_path
    } else {
      match default_keys {
        [only] => only.clone(),
        [] => {
          return Err(AppError::Config(format!(
            "ProxyJump alias '{}' (used by channel host '{}') has no `IdentityFile` \
             and no default key (`~/.ssh/id_ed25519`, `id_ecdsa`, `id_rsa`, `id_dsa`) \
             exists. This tool supports publickey-only auth on jump hosts.",
            token, channel_alias
          )));
        }
        _ => {
          return Err(AppError::Config(format!(
            "ProxyJump alias '{}' (used by channel host '{}') has no `IdentityFile`, \
             and multiple default keys exist. Add `IdentityFile` to `Host {}` so \
             the daemon uses the intended jump key.",
            token, channel_alias, token
          )));
        }
      }
    };

    chain.push(JumpHopConfig {
      alias: token.clone(),
      host,
      port,
      username,
      key_path,
    });
  }

  Ok(chain)
}

/// Outcome of `check_jump_preflight`: things validate should surface before the
/// daemon starts and discovers them the hard way at connect time.
#[derive(Debug, Default, Clone)]
pub struct JumpPreflightReport {
  /// Hard failures — the daemon will not be able to connect. Validate should
  /// fail the run.
  pub errors: Vec<String>,
  /// Soft issues — the user can fix them out-of-band (typically by running
  /// `ssh-keyscan` or `ssh <alias>` once). Validate should print them and
  /// still succeed.
  pub warnings: Vec<String>,
}

/// Environmental checks for ProxyJump chains that are cheap enough to run at
/// validate time:
///
/// - **Error** if a jump hop's `IdentityFile` doesn't exist on disk — the key
///   was resolved (explicit / `Host *` / default), but the file isn't there.
/// - **Warning** if a jump hop's `(host, port)` has no entry in `known_hosts` —
///   the daemon's strict known_hosts check will refuse the handshake. We warn
///   instead of erroring because it's an environment issue the user can fix
///   without touching config, and we don't want validate to fail in CI just
///   because the runner's known_hosts isn't seeded.
///
/// `known_hosts_override` lets tests point at a fixture file; pass `None` in
/// production to use the per-user default (`~/.ssh/known_hosts`).
pub fn check_jump_preflight(
  channels: &[ChannelConfig],
  known_hosts_override: Option<&std::path::Path>,
) -> JumpPreflightReport {
  use std::collections::HashSet;

  let mut report = JumpPreflightReport::default();

  // Dedupe by the natural key: same identity file (or same host:port) only
  // gets one diagnostic regardless of how many channels share the bastion.
  let mut seen_keys: HashSet<PathBuf> = HashSet::new();
  let mut seen_hosts: HashSet<(String, u16)> = HashSet::new();

  let known_hosts_path = known_hosts_override
    .map(PathBuf::from)
    .or_else(ssh_config::default_known_hosts_path);
  let existing_known_hosts = known_hosts_path.as_ref().filter(|path| path.exists());

  let any_jump = channels
    .iter()
    .flat_map(ChannelConfig::routes)
    .any(|c| !c.proxy_jumps.is_empty());
  if any_jump && existing_known_hosts.is_none() {
    let where_ = known_hosts_path
      .as_ref()
      .map(|path| path.display().to_string())
      .unwrap_or_else(|| "~/.ssh/known_hosts".to_string());
    report.warnings.push(format!(
      "ProxyJump is in use but {} does not exist. \
       Jumps will be refused at connect time (strict known_hosts). \
       Run `ssh-keyscan -p <port> <host> >> ~/.ssh/known_hosts` for each jump host first.",
      where_
    ));
  }

  for ch in channels.iter().flat_map(ChannelConfig::routes) {
    for hop in &ch.proxy_jumps {
      let key_path = hop.key_path.clone();
      if seen_keys.insert(key_path.clone()) && !key_path.exists() {
        report.errors.push(format!(
          "Channel '{}' → ProxyJump '{}': IdentityFile '{}' does not exist on disk",
          ch.name,
          hop.alias,
          key_path.display()
        ));
      }

      let host_key = (hop.host.clone(), hop.port);
      if let Some(path) = existing_known_hosts
        && seen_hosts.insert(host_key)
      {
        let lookup = russh::keys::known_hosts::known_host_keys_path(&hop.host, hop.port, path);
        match lookup {
          Ok(v) if v.is_empty() => {
            report.warnings.push(format!(
              "Channel '{}' → ProxyJump '{}': no entry for {}:{} in known_hosts. \
               Fix: `ssh-keyscan -p {} {} >> ~/.ssh/known_hosts` or `ssh {}` once.",
              ch.name, hop.alias, hop.host, hop.port, hop.port, hop.host, hop.alias
            ));
          }
          Ok(_) => {}
          Err(e) => {
            report.warnings.push(format!(
              "Channel '{}' → ProxyJump '{}': failed to read known_hosts for {}:{}: {}",
              ch.name, hop.alias, hop.host, hop.port, e
            ));
          }
        }
      }
    }
  }

  report
}

fn resolve_auth(
  alias: &str,
  entry: &ssh_config::SshConfigEntry,
  override_: Option<&AuthOverride>,
) -> Result<AuthConfig> {
  let password = override_.and_then(|o| o.password.clone());
  let passphrase = override_.and_then(|o| o.passphrase.clone());

  if let Some(password) = password {
    return Ok(AuthConfig::Password { password });
  }

  if let Some(key_path) = entry.identity_file.clone() {
    return Ok(AuthConfig::Key {
      key_path,
      passphrase,
    });
  }

  Err(AppError::Config(format!(
    "Host '{}' has no `IdentityFile` in SSH config and no `[auth.{}].password` \
     in config.toml — provide one or the other",
    alias, alias
  )))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn local_endpoint_display_and_config_round_trip() {
    #[derive(Serialize, Deserialize)]
    struct Config {
      local: Endpoint,
    }

    for (input, display, serialized) in [
      (
        "http://api.example",
        "api.example:80",
        "http://api.example:80",
      ),
      (
        "https://api.example:8443/v1",
        "api.example:8443",
        "https://api.example:8443",
      ),
      ("https://[::1]", "[::1]:443", "https://[::1]:443"),
      ("[::1]:8080", "[::1]:8080", "[::1]:8080"),
      (
        "unix:/run/db:1.sock",
        "unix:/run/db:1.sock",
        "unix:/run/db:1.sock",
      ),
    ] {
      let config: Config = toml::from_str(&format!("local = {input:?}")).unwrap();
      assert_eq!(config.local.to_string(), display);
      let encoded = toml::to_string(&config).unwrap();
      assert_eq!(encoded.trim(), format!("local = {serialized:?}"));
      assert_eq!(
        toml::from_str::<Config>(&encoded).unwrap().local,
        config.local
      );
    }
  }

  #[cfg(unix)]
  #[test]
  fn unix_config_dir_uses_absolute_xdg_path_or_home_fallback() {
    let home_dir = PathBuf::from("/home/test-user");

    assert_eq!(
      resolve_unix_config_dir(
        Some(PathBuf::from("/custom/config")),
        Some(home_dir.clone())
      ),
      Some(PathBuf::from("/custom/config"))
    );
    assert_eq!(
      resolve_unix_config_dir(None, Some(home_dir.clone())),
      Some(home_dir.join(".config"))
    );
    assert_eq!(
      resolve_unix_config_dir(Some(PathBuf::new()), Some(home_dir.clone())),
      Some(home_dir.join(".config"))
    );
    assert_eq!(
      resolve_unix_config_dir(
        Some(PathBuf::from("relative/config")),
        Some(home_dir.clone())
      ),
      Some(home_dir.join(".config"))
    );
    assert_eq!(resolve_unix_config_dir(Some(PathBuf::new()), None), None);
  }

  #[test]
  fn web_defaults_to_enabled_with_flexible_port() {
    let config: AppConfig = toml::from_str("").unwrap();
    assert!(config.web.enabled);
    assert_eq!(config.web.port, 9090);
    assert!(!config.web.strict);
  }

  #[test]
  fn web_can_be_disabled_or_made_strict() {
    let config: AppConfig = toml::from_str(
      r#"
[web]
enabled = false
port = 8000
strict = true
"#,
    )
    .unwrap();
    assert!(!config.web.enabled);
    assert_eq!(config.web.port, 8000);
    assert!(config.web.strict);
  }

  fn connection(name: &str, direction: Direction, host: &str, port: u16) -> ConnectionConfig {
    ConnectionConfig {
      via_ssh: None,
      target: None,
      enabled: true,
      gateway_timeouts: None,
      name: name.into(),
      hostname: "server".into(),
      direction,
      local: Some(Endpoint {
        host: host.into(),
        port,
        scheme: None,
      }),
      remote: Endpoint {
        host: "127.0.0.1".into(),
        port: 80,
        scheme: None,
      },
      mode: ChannelMode::Tcp,
    }
  }

  #[test]
  fn gateway_timeouts_are_positive_and_gateway_only() {
    let mut route = connection("gw", Direction::RemoteToLocal, "localhost", 443);
    route.gateway_timeouts =
      Some(toml::from_str("connect_secs=5\nresponse_header_secs=45").unwrap());
    assert!(route.validate().is_err());
    route.mode = ChannelMode::HttpGateway;
    route.validate().unwrap();
    for invalid in [
      "connect_secs=0",
      "response_header_secs=-1",
      "connect_secs=4294967296",
      "typo=1",
    ] {
      assert!(toml::from_str::<GatewayTimeouts>(invalid).is_err());
    }
  }

  #[test]
  fn unix_endpoints_require_absolute_paths_and_fixed_routes() {
    for path in [
      "unix:",
      "unix:foo",
      "unix:/",
      "unix://host/s",
      "unix:/run/../s",
      "unix:/a/",
      "unix:/a\0b",
    ] {
      assert!(Endpoint::parse(path).is_err(), "{path:?}");
    }
    let mut route = connection("socket", Direction::RemoteToLocal, "localhost", 80);
    route.remote = Endpoint::parse("unix:/run/db.sock").unwrap();
    assert!(route.validate().is_ok());
    route.mode = ChannelMode::HttpGateway;
    assert!(route.validate().is_err());
    route.mode = ChannelMode::Socks5;
    route.local = None;
    assert!(route.validate().is_err());
  }

  #[test]
  fn unix_listeners_are_distinct_from_ephemeral_tcp_ports() {
    let mut route = connection("socket", Direction::LocalToRemote, "localhost", 0);
    route.local = Some(Endpoint::parse("unix:/run/db.sock").unwrap());
    assert_eq!(route.validate().is_ok(), cfg!(unix));
    assert!(route.local_listen_bind().is_none());
    let config = AppConfig {
      channels: vec![route.clone(), route],
      ..Default::default()
    };
    assert!(config.validate_local_listeners().is_err());
  }

  #[test]
  fn duplicate_local_listeners_report_both_channels() {
    let config = AppConfig {
      channels: vec![
        connection("first", Direction::LocalToRemote, "127.0.0.1", 9090),
        connection("second", Direction::LocalToRemote, "127.0.0.1", 9090),
      ],
      ..AppConfig::default()
    };

    let error = config.validate_local_listeners().unwrap_err().to_string();
    assert!(error.contains("first"));
    assert!(error.contains("second"));
    assert!(error.contains("127.0.0.1"));
    assert!(error.contains("9090"));
  }

  #[test]
  fn wildcard_local_listener_conflicts_with_concrete_address() {
    let config = AppConfig {
      channels: vec![
        connection("wildcard", Direction::LocalToRemote, "0.0.0.0", 9090),
        connection("loopback", Direction::LocalToRemote, "127.0.0.1", 9090),
      ],
      ..AppConfig::default()
    };

    assert!(config.validate_local_listeners().is_err());
  }

  #[test]
  fn distinct_addresses_families_and_remote_binds_do_not_conflict() {
    let config = AppConfig {
      channels: vec![
        connection("first-v4", Direction::LocalToRemote, "127.0.0.1", 9090),
        connection("second-v4", Direction::LocalToRemote, "127.0.0.2", 9090),
        connection("v6", Direction::LocalToRemote, "::1", 9090),
        connection("remote-bind", Direction::RemoteToLocal, "127.0.0.1", 9090),
      ],
      ..AppConfig::default()
    };

    assert!(config.validate_local_listeners().is_ok());
    assert!(listen_hosts_conflict("LOCALHOST", "localhost"));
    assert!(!listen_hosts_conflict("first.local", "second.local"));
    assert!(listen_hosts_conflict("::", "::1"));
    assert!(!listen_hosts_conflict("0.0.0.0", "::1"));
  }

  #[test]
  fn web_port_respects_channel_priority_and_mode() {
    let config = AppConfig {
      channels: vec![
        connection("first", Direction::LocalToRemote, "0.0.0.0", 9090),
        connection("second", Direction::LocalToRemote, "127.0.0.1", 9091),
      ],
      ..AppConfig::default()
    };
    assert_eq!(config.checked_web_port().unwrap(), Some(9092));

    let mut strict = config.clone();
    strict.web.strict = true;
    assert!(strict.checked_web_port().is_err());

    let mut disabled = config;
    disabled.web.enabled = false;
    assert_eq!(disabled.checked_web_port().unwrap(), None);
  }

  #[test]
  fn dynamic_port_zero_is_not_static_conflict() {
    let config = AppConfig {
      channels: vec![
        connection("first", Direction::LocalToRemote, "127.0.0.1", 0),
        connection("second", Direction::LocalToRemote, "127.0.0.1", 0),
      ],
      ..AppConfig::default()
    };
    assert!(config.validate_local_listeners().is_ok());

    let mut web = config;
    web.web.port = 0;
    web.web.strict = true;
    assert_eq!(web.checked_web_port().unwrap(), Some(0));
  }

  #[test]
  fn endpoint_parses_bare_port() {
    let ep = Endpoint::parse("3306").unwrap();
    assert_eq!(ep.host, "127.0.0.1");
    assert_eq!(ep.port, 3306);
  }

  #[test]
  fn endpoint_parses_host_port() {
    let ep = Endpoint::parse("0.0.0.0:8022").unwrap();
    assert_eq!(ep.host, "0.0.0.0");
    assert_eq!(ep.port, 8022);
  }

  #[test]
  fn endpoint_parses_hostname() {
    let ep = Endpoint::parse("db.internal:5432").unwrap();
    assert_eq!(ep.host, "db.internal");
    assert_eq!(ep.port, 5432);
  }

  #[test]
  fn endpoint_parses_http_and_https_urls() {
    let cases = [
      ("http://api.internal/v1", "api.internal", 80),
      (
        "https://api.internal/v1?full=true#models",
        "api.internal",
        443,
      ),
      ("HTTPS://api.internal:8443/v1", "api.internal", 8443),
      ("https://[::1]/v1", "::1", 443),
      ("http://[::1]:8080/v1", "::1", 8080),
    ];

    for (input, host, port) in cases {
      let endpoint = Endpoint::parse(input).unwrap();
      assert_eq!(endpoint.host, host, "input: {input}");
      assert_eq!(endpoint.port, port, "input: {input}");
    }
  }

  #[test]
  fn endpoint_rejects_invalid_urls() {
    for input in [
      "ftp://api.internal/v1",
      "https:///v1",
      "https://user@api.internal/v1",
      "https://::1/v1",
      "https://api.internal:not-a-port/v1",
    ] {
      assert!(Endpoint::parse(input).is_err(), "input: {input}");
    }
  }

  #[test]
  fn endpoint_parses_bracketed_ipv6() {
    let ep = Endpoint::parse("[::1]:3306").unwrap();
    assert_eq!(ep.host, "::1");
    assert_eq!(ep.port, 3306);
  }

  #[test]
  fn endpoint_rejects_empty() {
    assert!(Endpoint::parse("").is_err());
    assert!(Endpoint::parse("   ").is_err());
  }

  #[test]
  fn endpoint_rejects_missing_port() {
    assert!(Endpoint::parse("127.0.0.1:").is_err());
  }

  #[test]
  fn endpoint_rejects_missing_host() {
    assert!(Endpoint::parse(":3306").is_err());
  }

  #[test]
  fn endpoint_rejects_out_of_range_port() {
    assert!(Endpoint::parse("70000").is_err());
    assert!(Endpoint::parse("127.0.0.1:70000").is_err());
  }

  #[test]
  fn endpoint_rejects_garbage() {
    assert!(Endpoint::parse("not-a-port").is_err());
  }

  #[derive(Debug, Deserialize)]
  struct DirWrap {
    v: Direction,
  }

  #[derive(Debug, Deserialize, Serialize)]
  struct EpWrap {
    v: Endpoint,
  }

  #[test]
  fn direction_deserializes_both_arrows() {
    let l2r: DirWrap = toml::from_str(r#"v = "local->remote""#).unwrap();
    assert_eq!(l2r.v, Direction::LocalToRemote);

    let r2l: DirWrap = toml::from_str(r#"v = "remote->local""#).unwrap();
    assert_eq!(r2l.v, Direction::RemoteToLocal);
  }

  #[test]
  fn direction_rejects_invalid_value() {
    let err = toml::from_str::<DirWrap>(r#"v = "bogus""#).unwrap_err();
    let msg = err.to_string();
    assert!(
      msg.contains("local->remote") && msg.contains("remote->local"),
      "error should list valid options, got: {msg}"
    );
  }

  // --- resolve_jump_chain ---

  fn make_entry(
    host: &str,
    hostname: Option<&str>,
    user: Option<&str>,
    port: Option<u16>,
    identity_file: Option<PathBuf>,
    proxy_jump: Vec<String>,
  ) -> ssh_config::SshConfigEntry {
    ssh_config::SshConfigEntry {
      host: host.to_string(),
      hostname: hostname.map(String::from),
      user: user.map(String::from),
      port,
      identity_file,
      proxy_jump,
      proxy_command: None,
    }
  }

  fn make_entry_with_proxy_command(
    host: &str,
    hostname: Option<&str>,
    user: Option<&str>,
    proxy_command: Option<&str>,
  ) -> ssh_config::SshConfigEntry {
    ssh_config::SshConfigEntry {
      host: host.to_string(),
      hostname: hostname.map(String::from),
      user: user.map(String::from),
      port: None,
      identity_file: None,
      proxy_jump: vec![],
      proxy_command: proxy_command.map(String::from),
    }
  }

  #[test]
  fn jump_chain_empty_when_no_proxy_jump() {
    let target = make_entry("t", Some("t.example.com"), Some("u"), None, None, vec![]);
    let by_alias: HashMap<&str, &ssh_config::SshConfigEntry> =
      std::iter::once(("t", &target)).collect();
    let chain = resolve_jump_chain("t", &target, &by_alias, &[]).unwrap();
    assert!(chain.is_empty());
  }

  #[test]
  fn jump_chain_single_alias_uses_alias_identity_file() {
    let bastion_key = PathBuf::from("/keys/bastion");
    let bastion = make_entry(
      "bastion",
      Some("bastion.example.com"),
      Some("bu"),
      Some(2200),
      Some(bastion_key.clone()),
      vec![],
    );
    let target = make_entry(
      "t",
      Some("t.example.com"),
      Some("u"),
      None,
      None,
      vec!["bastion".to_string()],
    );
    let by_alias: HashMap<&str, &ssh_config::SshConfigEntry> =
      [("t", &target), ("bastion", &bastion)]
        .into_iter()
        .collect();
    let chain = resolve_jump_chain("t", &target, &by_alias, &[]).unwrap();
    assert_eq!(chain.len(), 1);
    assert_eq!(chain[0].alias, "bastion");
    assert_eq!(chain[0].host, "bastion.example.com");
    assert_eq!(chain[0].port, 2200);
    assert_eq!(chain[0].username, "bu");
    assert_eq!(chain[0].key_path, bastion_key);
  }

  #[test]
  fn jump_chain_multi_hop_preserves_order() {
    let k = PathBuf::from("/keys/k");
    let alpha = make_entry(
      "alpha",
      Some("a.example.com"),
      Some("ua"),
      None,
      Some(k.clone()),
      vec![],
    );
    let beta = make_entry(
      "beta",
      Some("b.example.com"),
      Some("ub"),
      None,
      Some(k.clone()),
      vec![],
    );
    let target = make_entry(
      "t",
      Some("t.example.com"),
      Some("u"),
      None,
      None,
      vec!["alpha".to_string(), "beta".to_string()],
    );
    let by_alias: HashMap<&str, &ssh_config::SshConfigEntry> =
      [("t", &target), ("alpha", &alpha), ("beta", &beta)]
        .into_iter()
        .collect();
    let chain = resolve_jump_chain("t", &target, &by_alias, &[]).unwrap();
    let aliases: Vec<_> = chain.iter().map(|h| h.alias.as_str()).collect();
    assert_eq!(aliases, vec!["alpha", "beta"]);
  }

  #[test]
  fn jump_chain_rejects_raw_user_at_host_port_form() {
    let target = make_entry(
      "t",
      Some("t.example.com"),
      Some("u"),
      None,
      None,
      vec!["admin@jump.example.com:2222".to_string()],
    );
    let by_alias: HashMap<&str, &ssh_config::SshConfigEntry> =
      std::iter::once(("t", &target)).collect();
    let err = resolve_jump_chain("t", &target, &by_alias, &[]).unwrap_err();
    let msg = err.to_string();
    assert!(
      msg.contains("raw target") && msg.contains("Host <alias>"),
      "expected raw-form rejection message, got: {msg}"
    );
  }

  #[test]
  fn jump_chain_rejects_unknown_alias() {
    let target = make_entry(
      "t",
      Some("t.example.com"),
      Some("u"),
      None,
      None,
      vec!["missing".to_string()],
    );
    let by_alias: HashMap<&str, &ssh_config::SshConfigEntry> =
      std::iter::once(("t", &target)).collect();
    let err = resolve_jump_chain("t", &target, &by_alias, &[]).unwrap_err();
    let msg = err.to_string();
    assert!(
      msg.contains("missing") && msg.contains("no `Host"),
      "expected unknown-alias message, got: {msg}"
    );
  }

  #[test]
  fn jump_chain_falls_back_to_default_key_when_no_identity_file() {
    let default = PathBuf::from("/home/u/.ssh/id_ed25519");
    let bastion = make_entry(
      "bastion",
      Some("b.example.com"),
      Some("u"),
      None,
      None, // no IdentityFile
      vec![],
    );
    let target = make_entry(
      "t",
      Some("t.example.com"),
      Some("u"),
      None,
      None,
      vec!["bastion".to_string()],
    );
    let by_alias: HashMap<&str, &ssh_config::SshConfigEntry> =
      [("t", &target), ("bastion", &bastion)]
        .into_iter()
        .collect();
    let chain =
      resolve_jump_chain("t", &target, &by_alias, std::slice::from_ref(&default)).unwrap();
    assert_eq!(chain.len(), 1);
    assert_eq!(chain[0].key_path, default);
  }

  #[test]
  fn jump_chain_errors_when_multiple_default_keys_could_match() {
    let bastion = make_entry(
      "bastion",
      Some("b.example.com"),
      Some("u"),
      None,
      None,
      vec![],
    );
    let target = make_entry(
      "t",
      Some("t.example.com"),
      Some("u"),
      None,
      None,
      vec!["bastion".to_string()],
    );
    let by_alias: HashMap<&str, &ssh_config::SshConfigEntry> =
      [("t", &target), ("bastion", &bastion)]
        .into_iter()
        .collect();
    let default_keys = [
      PathBuf::from("/home/u/.ssh/id_ed25519"),
      PathBuf::from("/home/u/.ssh/id_rsa"),
    ];
    let err = resolve_jump_chain("t", &target, &by_alias, &default_keys).unwrap_err();
    let msg = err.to_string();
    assert!(
      msg.contains("multiple default keys") && msg.contains("Host bastion"),
      "expected ambiguous-default-key message, got: {msg}"
    );
  }

  #[test]
  fn jump_chain_errors_when_no_key_anywhere() {
    let bastion = make_entry(
      "bastion",
      Some("b.example.com"),
      Some("u"),
      None,
      None, // no IdentityFile
      vec![],
    );
    let target = make_entry(
      "t",
      Some("t.example.com"),
      Some("u"),
      None,
      None,
      vec!["bastion".to_string()],
    );
    let by_alias: HashMap<&str, &ssh_config::SshConfigEntry> =
      [("t", &target), ("bastion", &bastion)]
        .into_iter()
        .collect();
    let err = resolve_jump_chain("t", &target, &by_alias, &[]).unwrap_err();
    let msg = err.to_string();
    assert!(
      msg.contains("IdentityFile") && msg.contains("publickey-only"),
      "expected missing-key message, got: {msg}"
    );
  }

  #[test]
  fn jump_chain_errors_when_alias_missing_user() {
    let bastion = make_entry(
      "bastion",
      Some("b.example.com"),
      None, // missing User
      None,
      Some(PathBuf::from("/k")),
      vec![],
    );
    let target = make_entry(
      "t",
      Some("t.example.com"),
      Some("u"),
      None,
      None,
      vec!["bastion".to_string()],
    );
    let by_alias: HashMap<&str, &ssh_config::SshConfigEntry> =
      [("t", &target), ("bastion", &bastion)]
        .into_iter()
        .collect();
    let err = resolve_jump_chain("t", &target, &by_alias, &[]).unwrap_err();
    let msg = err.to_string();
    assert!(
      msg.contains("missing `User`"),
      "expected missing-user message, got: {msg}"
    );
  }

  // --- parse_proxy_command_to_alias ---

  #[test]
  fn proxy_command_accepts_alias_before_w_flag() {
    assert_eq!(
      parse_proxy_command_to_alias("ssh bastion -W %h:%p"),
      Some("bastion".to_string())
    );
  }

  #[test]
  fn proxy_command_accepts_alias_after_w_flag() {
    assert_eq!(
      parse_proxy_command_to_alias("ssh -W %h:%p bastion"),
      Some("bastion".to_string())
    );
  }

  #[test]
  fn proxy_command_tolerates_extra_whitespace() {
    assert_eq!(
      parse_proxy_command_to_alias("  ssh   bastion   -W   %h:%p  "),
      Some("bastion".to_string())
    );
  }

  #[test]
  fn proxy_command_rejects_extra_flags() {
    assert!(parse_proxy_command_to_alias("ssh -q bastion -W %h:%p").is_none());
    assert!(parse_proxy_command_to_alias("ssh bastion -W %h:%p -q").is_none());
  }

  #[test]
  fn proxy_command_rejects_non_ssh_executable() {
    assert!(parse_proxy_command_to_alias("nc bastion %p").is_none());
    assert!(parse_proxy_command_to_alias("/usr/bin/ssh bastion -W %h:%p").is_none());
  }

  #[test]
  fn proxy_command_rejects_raw_user_host_form() {
    // The alias must be a bareword: `admin@host` or `host:22` shouldn't match
    // because downstream resolver only accepts Host aliases.
    assert!(parse_proxy_command_to_alias("ssh admin@bastion -W %h:%p").is_none());
    assert!(parse_proxy_command_to_alias("ssh bastion:2222 -W %h:%p").is_none());
  }

  #[test]
  fn proxy_command_rejects_wrong_w_target() {
    assert!(parse_proxy_command_to_alias("ssh bastion -W %h").is_none());
    assert!(parse_proxy_command_to_alias("ssh bastion -W some:port").is_none());
  }

  #[test]
  fn proxy_command_rejects_alternate_tools() {
    assert!(parse_proxy_command_to_alias("nc -X connect bastion 22").is_none());
    assert!(parse_proxy_command_to_alias("ssh-keygen bastion").is_none());
  }

  // build_channels-side smoke: a ProxyCommand alias is treated as ProxyJump
  // and resolves through resolve_jump_chain like any normal alias would.
  #[test]
  fn proxy_command_threads_through_to_resolve_jump_chain_via_clone() {
    use crate::ssh_config;
    let bastion_key = PathBuf::from("/keys/bastion");
    let bastion = make_entry(
      "bastion",
      Some("bastion.example.com"),
      Some("bu"),
      None,
      Some(bastion_key.clone()),
      vec![],
    );
    let target = make_entry_with_proxy_command(
      "t",
      Some("t.example.com"),
      Some("u"),
      Some("ssh bastion -W %h:%p"),
    );
    let by_alias: HashMap<&str, &ssh_config::SshConfigEntry> =
      [("t", &target), ("bastion", &bastion)]
        .into_iter()
        .collect();

    // Simulate the build_channels rewrite: turn proxy_command into proxy_jump
    // and feed the clone to resolve_jump_chain.
    let alias = parse_proxy_command_to_alias(target.proxy_command.as_ref().unwrap()).unwrap();
    let target_eff = ssh_config::SshConfigEntry {
      proxy_jump: vec![alias],
      ..target.clone()
    };
    let chain = resolve_jump_chain("t", &target_eff, &by_alias, &[]).unwrap();
    assert_eq!(chain.len(), 1);
    assert_eq!(chain[0].alias, "bastion");
    assert_eq!(chain[0].host, "bastion.example.com");
  }

  // --- check_jump_preflight ---

  fn make_channel(name: &str, proxy_jumps: Vec<JumpHopConfig>) -> ChannelConfig {
    ChannelConfig {
      gateway_timeouts: Default::default(),
      name: name.to_string(),
      hostname: "target".to_string(),
      host: "target.example.com".to_string(),
      port: 22,
      username: "u".to_string(),
      auth: AuthConfig::Password {
        password: "x".to_string(),
      },
      params: ChannelTypeParams::DirectTcpIp {
        listen_host: "127.0.0.1".to_string(),
        local_port: 3306,
        dest_host: "127.0.0.1".to_string(),
        dest_port: 3306,
      },
      proxy_jumps,
    }
  }

  #[test]
  fn preflight_empty_when_no_jumps() {
    let ch = make_channel("c", vec![]);
    let report = check_jump_preflight(&[ch], None);
    assert!(report.errors.is_empty());
    assert!(report.warnings.is_empty());
  }

  #[test]
  fn preflight_errors_on_missing_identity_file() {
    let missing = std::env::temp_dir().join(format!(
      "ssh-channels-hub-test-missing-{}",
      std::process::id()
    ));
    // make doubly sure the path doesn't exist (don't litter, don't pre-create)
    let _ = std::fs::remove_file(&missing);
    let hop = JumpHopConfig {
      alias: "bastion".to_string(),
      host: "b.example.com".to_string(),
      port: 22,
      username: "u".to_string(),
      key_path: missing.clone(),
    };
    let ch = make_channel("c", vec![hop]);

    // Use a fake known_hosts that exists to isolate the IdentityFile path.
    let dir = std::env::temp_dir().join(format!("ssh-channels-hub-test-kh-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let kh = dir.join("known_hosts");
    std::fs::write(&kh, "").unwrap();

    let report = check_jump_preflight(&[ch], Some(&kh));
    assert_eq!(report.errors.len(), 1);
    assert!(
      report.errors[0].contains("IdentityFile") && report.errors[0].contains("does not exist"),
      "got: {}",
      report.errors[0]
    );

    let _ = std::fs::remove_file(&kh);
    let _ = std::fs::remove_dir(&dir);
  }

  #[test]
  fn preflight_warns_when_known_hosts_missing_overall() {
    // Even existing IdentityFile — if known_hosts itself doesn't exist, we
    // emit one top-level warning instead of N per-host ones.
    let existing_key =
      std::env::temp_dir().join(format!("ssh-channels-hub-test-key-{}", std::process::id()));
    std::fs::write(&existing_key, "fake").unwrap();
    let hop = JumpHopConfig {
      alias: "bastion".to_string(),
      host: "b.example.com".to_string(),
      port: 22,
      username: "u".to_string(),
      key_path: existing_key.clone(),
    };
    let ch = make_channel("c", vec![hop]);

    let nonexistent_kh = std::env::temp_dir().join(format!(
      "ssh-channels-hub-test-kh-nope-{}",
      std::process::id()
    ));
    let _ = std::fs::remove_file(&nonexistent_kh);

    let report = check_jump_preflight(&[ch], Some(&nonexistent_kh));
    assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
    assert!(
      report
        .warnings
        .iter()
        .any(|w| w.contains("does not exist") && w.contains("strict known_hosts")),
      "warnings: {:?}",
      report.warnings
    );

    let _ = std::fs::remove_file(&existing_key);
  }

  #[test]
  fn preflight_warns_when_jump_host_missing_from_known_hosts() {
    let existing_key =
      std::env::temp_dir().join(format!("ssh-channels-hub-test-key2-{}", std::process::id()));
    std::fs::write(&existing_key, "fake").unwrap();
    let hop = JumpHopConfig {
      alias: "bastion".to_string(),
      host: "b.example.com".to_string(),
      port: 22,
      username: "u".to_string(),
      key_path: existing_key.clone(),
    };
    let ch = make_channel("c", vec![hop]);

    let kh_path = std::env::temp_dir().join(format!(
      "ssh-channels-hub-test-kh-empty-{}",
      std::process::id()
    ));
    // Empty but existing known_hosts — file present, host absent.
    std::fs::write(&kh_path, "").unwrap();

    let report = check_jump_preflight(&[ch], Some(&kh_path));
    assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
    assert!(
      report
        .warnings
        .iter()
        .any(|w| w.contains("no entry for b.example.com:22")),
      "warnings: {:?}",
      report.warnings
    );

    let _ = std::fs::remove_file(&existing_key);
    let _ = std::fs::remove_file(&kh_path);
  }

  #[test]
  fn preflight_dedupes_shared_bastion_across_channels() {
    let missing = std::env::temp_dir().join(format!(
      "ssh-channels-hub-test-shared-{}",
      std::process::id()
    ));
    let _ = std::fs::remove_file(&missing);
    let hop = JumpHopConfig {
      alias: "bastion".to_string(),
      host: "b.example.com".to_string(),
      port: 22,
      username: "u".to_string(),
      key_path: missing.clone(),
    };
    let a = make_channel("a", vec![hop.clone()]);
    let b = make_channel("b", vec![hop.clone()]);
    let c = make_channel("c", vec![hop]);

    let kh = std::env::temp_dir().join(format!(
      "ssh-channels-hub-test-dedupe-kh-{}",
      std::process::id()
    ));
    std::fs::write(&kh, "").unwrap();

    let report = check_jump_preflight(&[a, b, c], Some(&kh));
    // Shared key path → one error, not three.
    assert_eq!(
      report.errors.len(),
      1,
      "expected single dedup'd error, got: {:?}",
      report.errors
    );
    // Shared (host, port) → one known_hosts warning, not three.
    let kh_warnings: Vec<_> = report
      .warnings
      .iter()
      .filter(|w| w.contains("no entry for"))
      .collect();
    assert_eq!(
      kh_warnings.len(),
      1,
      "expected single dedup'd kh warning, got: {:?}",
      kh_warnings
    );

    let _ = std::fs::remove_file(&kh);
  }

  #[test]
  fn endpoint_round_trips_through_toml() {
    let parsed: EpWrap = toml::from_str(r#"v = "0.0.0.0:8022""#).unwrap();
    assert_eq!(parsed.v.host, "0.0.0.0");
    assert_eq!(parsed.v.port, 8022);

    let rendered = toml::to_string(&parsed).unwrap();
    assert!(rendered.contains("\"0.0.0.0:8022\""), "got: {rendered}");
  }
}
