//! Normalize convenience syntax at the input boundary. Serialization stays explicit.
use super::{AppError, ChannelMode, ConnectionConfig, Direction, Endpoint, GatewayTimeouts};
use crate::error::Result;
use serde::Deserialize;

fn invalid(message: &str) -> AppError {
  AppError::Config(message.into())
}
fn require(valid: bool, message: &str) -> Result<()> {
  if valid { Ok(()) } else { Err(invalid(message)) }
}

fn listener_port(text: &str) -> Result<u16> {
  if text == "auto" {
    Ok(0)
  } else {
    text.parse().map_err(|_| invalid("Invalid listener port"))
  }
}

fn host(value: &str) -> Result<&str> {
  if let Some(inner) = value.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
    require(
      inner.parse::<std::net::Ipv6Addr>().is_ok(),
      "Invalid bracketed IPv6 address",
    )?;
    return Ok(inner);
  }
  require(
    !value.is_empty()
      && value
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_')),
    "Invalid host. Enclose IPv6 addresses in brackets.",
  )?;
  Ok(value)
}

pub(crate) fn forward_endpoints(direction: Direction, spec: &str) -> Result<(Endpoint, Endpoint)> {
  let mut bracket = false;
  let fields = spec
    .split(|c| match c {
      '[' => {
        bracket = true;
        false
      }
      ']' => {
        bracket = false;
        false
      }
      ':' => !bracket,
      _ => false,
    })
    .collect::<Vec<_>>();
  let (bind, port, target, dest) = match fields.as_slice() {
    [p, h, d] => ("127.0.0.1", *p, *h, *d),
    [b, p, h, d] => (*b, *p, *h, *d),
    [p] => ("127.0.0.1", *p, "127.0.0.1", *p),
    [p, d] => ("127.0.0.1", *p, "127.0.0.1", *d),
    _ => return Err(invalid("Expected PORT, PORT:PORT or [BIND:]PORT:HOST:PORT")),
  };
  let listener = Endpoint::tcp(host(bind)?, listener_port(port)?);
  let target = Endpoint::tcp(
    host(target)?,
    dest
      .parse::<std::num::NonZeroU16>()
      .map_err(|_| invalid("Invalid destination port"))?
      .get(),
  );
  let (local, remote) = if direction == Direction::LocalToRemote {
    (listener, target)
  } else {
    (target, listener)
  };
  Ok((local, remote))
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Input {
  Port(u16),
  Text(String),
}

impl Input {
  fn text(self) -> String {
    match self {
      Self::Port(p) => p.to_string(),
      Self::Text(s) => s,
    }
  }
  fn endpoint(self, listener: bool) -> Result<Endpoint> {
    let endpoint = match self {
      Self::Port(p) => Endpoint::tcp("127.0.0.1", p),
      Self::Text(s) if s == "auto" => {
        require(listener, "auto requires a listener")?;
        Endpoint::tcp("127.0.0.1", 0)
      }
      Self::Text(s) => Endpoint::parse(&s)?,
    };
    require(
      listener || endpoint.unix_path().is_some() || endpoint.port != 0,
      "Destination port must be nonzero",
    )?;
    Ok(endpoint)
  }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawChannel {
  enabled: Option<bool>,
  name: Option<String>,
  #[serde(alias = "host")]
  hostname: Option<String>,
  direction: Option<Direction>,
  mode: Option<ChannelMode>,
  local: Option<Input>,
  target: Option<Input>,
  via_ssh: Option<String>,
  remote: Option<Input>,
  gateway_timeouts: Option<GatewayTimeouts>,
  #[serde(rename = "L")]
  forward: Option<Input>,
  #[serde(rename = "R")]
  reverse: Option<Input>,
  socks5: Option<Input>,
  http: Option<Input>,
  mixed: Option<Input>,
}

impl RawChannel {
  fn normalize(self) -> Result<ConnectionConfig> {
    let Self {
      enabled,
      name,
      hostname,
      direction,
      mode,
      local,
      target,
      via_ssh,
      remote,
      gateway_timeouts,
      forward,
      reverse,
      socks5,
      http,
      mixed,
    } = self;
    let name = name.ok_or_else(|| invalid("missing field `name`"))?;
    let hostname = hostname.ok_or_else(|| invalid("missing field `hostname`"))?;
    let count = [&forward, &reverse, &socks5, &http, &mixed]
      .iter()
      .filter(|v| v.is_some())
      .count();
    require(count <= 1, "Choose only one of L, R, socks5, http or mixed")?;
    require(
      count == 0 || (direction.is_none() && local.is_none() && remote.is_none()),
      "Shorthand conflicts with direction, local or remote",
    )?;
    let relay_short = reverse.is_some() && via_ssh.is_some();
    require(
      count == 0 || target.is_none(),
      "target conflicts with shorthand",
    )?;
    let (direction, mode, mut local, remote) = if forward.is_some() || reverse.is_some() {
      let (dir, spec) = match forward {
        Some(v) => (Direction::LocalToRemote, v),
        None => (
          Direction::RemoteToLocal,
          reverse.ok_or_else(|| invalid("Missing R"))?,
        ),
      };
      let mode = mode.unwrap_or_default();
      require(
        mode == ChannelMode::Tcp
          || (mode == ChannelMode::HttpGateway && dir == Direction::RemoteToLocal),
        "Fixed forwarding requires TCP or R with http-gateway",
      )?;
      let (local, remote) = forward_endpoints(dir, &spec.text())?;
      (dir, mode, Some(local), remote)
    } else if let Some((kind, port)) = [
      (ChannelMode::Socks5, socks5),
      (ChannelMode::Http, http),
      (ChannelMode::Mixed, mixed),
    ]
    .into_iter()
    .find_map(|(kind, p)| p.map(|p| (kind, p)))
    {
      require(mode.is_none(), "Proxy shorthand conflicts with mode")?;
      let port = listener_port(&port.text())?;
      (
        Direction::RemoteToLocal,
        kind,
        None,
        Endpoint::tcp("127.0.0.1", port),
      )
    } else {
      let mode = mode.unwrap_or_default();
      let dir = match direction {
        Some(d) => d,
        None if mode != ChannelMode::Tcp => Direction::RemoteToLocal,
        None => return Err(invalid("missing field `direction`")),
      };
      let local_listens = dir == Direction::LocalToRemote;
      (
        dir,
        mode,
        local.map(|v| v.endpoint(local_listens)).transpose()?,
        remote
          .ok_or_else(|| invalid("missing field `remote`"))?
          .endpoint(!local_listens)?,
      )
    };
    let target = if relay_short {
      local.take()
    } else {
      target.map(|v| v.endpoint(false)).transpose()?
    };
    let channel = ConnectionConfig {
      target,
      via_ssh,
      enabled: enabled.unwrap_or(true),
      name,
      hostname,
      direction,
      mode,
      local,
      remote,
      gateway_timeouts,
    };
    if channel.via_ssh.is_some() || channel.target.is_some() {
      channel.validate()?;
    }
    Ok(channel)
  }
}

impl TryFrom<RawChannel> for ConnectionConfig {
  type Error = AppError;
  fn try_from(raw: RawChannel) -> Result<Self> {
    raw.normalize()
  }
}

// Keep the legacy channel array first, then each host and its channels in source order.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct RawApp {
  ssh_config: Option<std::path::PathBuf>,
  channels: Vec<ConnectionConfig>,
  hosts: Option<indexmap::IndexMap<String, indexmap::IndexMap<String, RawChannel>>>,
  auth: std::collections::HashMap<String, super::AuthOverride>,
  reconnection: super::ReconnectionConfig,
  web: super::WebConfig,
}

impl TryFrom<RawApp> for super::AppConfig {
  type Error = AppError;
  fn try_from(raw: RawApp) -> Result<Self> {
    let mut channels = raw.channels;
    if let Some(hosts) = raw.hosts {
      let mut names = std::collections::HashSet::new();
      for c in &channels {
        require(
          names.insert(c.name.trim().to_owned()),
          "Duplicate channel name in grouped configuration",
        )?;
      }
      for (host, group) in hosts {
        require(!host.trim().is_empty(), "Missing SSH host alias")?;
        for (name, mut entry) in group {
          require(
            !name.trim().is_empty() && name.trim() == name && !name.chars().any(char::is_control),
            "Invalid grouped channel name",
          )?;
          if !names.insert(name.clone()) {
            return Err(invalid(&format!("Duplicate channel name {name:?}")));
          }
          require(
            entry.name.is_none() && entry.hostname.is_none(),
            "Grouped channels inherit both name and SSH host from the table keys",
          )?;
          entry.name = Some(name);
          entry.hostname = Some(host.clone());
          channels.push(entry.normalize()?);
        }
      }
    }
    Ok(Self {
      ssh_config: raw.ssh_config,
      channels,
      auth: raw.auth,
      reconnection: raw.reconnection,
      web: raw.web,
    })
  }
}
