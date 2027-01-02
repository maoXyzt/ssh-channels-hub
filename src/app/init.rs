//! Interactive config creation. All terminal and filesystem I/O runs off Tokio workers.
use crate::{
  config::{self, AppConfig, ChannelMode, ConnectionConfig, Direction, Endpoint},
  service, ssh_config,
};
use anyhow::{Context, Result, ensure};
use std::{
  io::{self, Write},
  net::TcpListener,
  path::{Path, PathBuf},
};

fn ask(prompt: &str, default: &str) -> Result<String> {
  loop {
    print!("{prompt} [{default}] ");
    io::stdout().flush()?;
    let mut line = String::new();
    if io::stdin().read_line(&mut line)? == 0 {
      return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Input closed, cancelling").into());
    }
    let value = line.trim();
    if value.is_empty() {
      return Ok(default.into());
    }
    if !value.chars().any(char::is_control) {
      return Ok(value.into());
    }
    println!("Control characters are not allowed.");
  }
}

fn yes(prompt: &str) -> Result<bool> {
  loop {
    match ask(prompt, "n")?.to_ascii_lowercase().as_str() {
      "y" | "yes" => return Ok(true),
      "n" | "no" => return Ok(false),
      _ => println!("Enter yes or no."),
    }
  }
}

fn choose(prompt: &str, count: usize) -> Result<usize> {
  loop {
    if let Ok(index) = ask(prompt, "1")?.parse::<usize>()
      && (1..=count).contains(&index)
    {
      return Ok(index - 1);
    }
    println!("Enter a number between 1 and {count}.");
  }
}

fn endpoint(prompt: &str, default: &str, listener: bool) -> Result<Endpoint> {
  loop {
    match Endpoint::parse(&ask(prompt, default)?) {
      Ok(e)
        if e.unix_path().is_some()
          || (!e.host.contains('@')
            && ((listener && e.scheme.is_none()) || (!listener && e.port != 0))) =>
      {
        return Ok(e);
      }
      _ => println!(
        "Enter a listener port or a destination with a nonzero port. Fixed forwarding also accepts unix:/absolute/path."
      ),
    }
  }
}

fn local_listener(existing: &[ConnectionConfig]) -> Result<Endpoint> {
  loop {
    let e = endpoint("Local listener", "0", true)?;
    #[cfg(unix)]
    if let Some(path) = e.unix_path() {
      if !existing
        .iter()
        .filter_map(ConnectionConfig::listener)
        .any(|other| other.unix_path() == Some(path))
        && crate::ssh::check_unix_listener(path).is_ok()
      {
        return Ok(e);
      }
      println!("Choose an unused socket path in a private directory (0700).");
      continue;
    }
    #[cfg(not(unix))]
    if e.unix_path().is_some() {
      println!("Local Unix sockets require Unix.");
      continue;
    }

    let duplicate = e.port != 0
      && existing
        .iter()
        .filter_map(ConnectionConfig::listener)
        .any(|other| other.port == e.port && config::listen_hosts_conflict(&other.host, &e.host));
    if !duplicate && TcpListener::bind((e.host.as_str(), e.port)).is_ok() {
      return Ok(e);
    }
    println!("Cannot bind {e}. Enter another address or use 0 for a free loopback port.");
  }
}

fn channel(existing: &[ConnectionConfig], alias: &str) -> Result<ConnectionConfig> {
  let name = loop {
    let value = ask("Channel name", &format!("{alias}-{}", existing.len() + 1))?;
    if !value.starts_with('-') && !existing.iter().any(|c| c.name == value) {
      break value;
    }
    println!("Choose a unique name that does not start with a dash.");
  };
  loop {
    let kind = choose(
      "1 Local forward, 2 Reverse forward, 3 HTTP gateway, 4 Remote SOCKS5 proxy",
      4,
    )?;
    let (direction, mode, local, remote) = if kind == 0 {
      (
        Direction::LocalToRemote,
        ChannelMode::Tcp,
        Some(local_listener(existing)?),
        endpoint("Remote destination", "80", false)?,
      )
    } else {
      let remote = loop {
        let address = endpoint("Remote listener", "0", true)?;
        if kind != 3 {
          break address;
        }
        println!(
          "SOCKS5 has no client authentication. Check GatewayPorts on the SSH server and keep the listener on loopback."
        );
        if address.host.eq_ignore_ascii_case("localhost")
          || address
            .host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
        {
          break address;
        }
      };
      let (mode, local) = match kind {
        1 => (
          ChannelMode::Tcp,
          Some(endpoint("Local destination", "3000", false)?),
        ),
        2 => (
          ChannelMode::HttpGateway,
          Some(endpoint(
            "Local HTTPS upstream",
            "https://localhost:443",
            false,
          )?),
        ),
        _ => (ChannelMode::Socks5, None),
      };
      (Direction::RemoteToLocal, mode, local, remote)
    };
    let conn = ConnectionConfig {
      via_ssh: None,
      target: None,
      enabled: true,
      name: name.clone(),
      hostname: alias.into(),
      direction,
      mode,
      local,
      remote,
      gateway_timeouts: None,
    };
    match conn.validate() {
      Ok(()) => return Ok(conn),
      Err(e) => println!("{e}"),
    }
  }
}

pub(super) fn validate(config: &AppConfig) -> Result<()> {
  for channel in &config.channels {
    channel.validate()?;
  }
  config.checked_web_port()?;
  let channels = config.build_channels()?;
  let report = config::check_jump_preflight(&channels, None);
  for warning in report.warnings {
    println!("Warning — {warning}");
  }
  ensure!(report.errors.is_empty(), "{}", report.errors.join("\n"));
  service::group_channels(channels)?;
  Ok(())
}

#[derive(serde::Serialize)]
struct Draft {
  ssh_config: Option<PathBuf>,
  channels: Vec<ConnectionConfig>,
}

pub(super) fn run(output: PathBuf, source: Option<PathBuf>) -> Result<bool> {
  ensure!(
    !output.try_exists()?,
    "Refusing to overwrite {}",
    output.display()
  );
  let source = source
    .map(|p| {
      ssh_config::expand_tilde(&p)?
        .canonicalize()
        .context("Resolve SSH config")
    })
    .transpose()?;
  let mut entries = ssh_config::parse_ssh_config(
    source
      .clone()
      .unwrap_or_else(ssh_config::default_ssh_config_path),
  )?;
  entries.retain(|entry| {
    !entry.host.contains(['*', '?', '!'])
      && !entry.host.chars().any(char::is_control)
      && !entry.host.starts_with('-')
  });
  ensure!(
    !entries.is_empty(),
    "No SSH aliases found. Define a Host with HostName and User first."
  );
  let mut draft = Draft {
    ssh_config: source,
    channels: vec![],
  };
  loop {
    for (i, entry) in entries.iter().enumerate() {
      println!("{}. {}", i + 1, entry.host);
    }
    let entry = &entries[choose("SSH host", entries.len())?];
    draft.channels.push(channel(&draft.channels, &entry.host)?);
    if !yes("Add another channel?")? {
      break;
    }
  }
  let text = toml::to_string_pretty(&draft)?;
  let mut config: AppConfig = toml::from_str(&text)?;
  // Validate routing without asking for or persisting passwords.
  for entry in &entries {
    if entry.identity_file.is_none() && draft.channels.iter().any(|c| c.hostname == entry.host) {
      config.auth.insert(
        entry.host.clone(),
        config::AuthOverride {
          password: Some(String::new()),
          passphrase: None,
        },
      );
    }
  }
  validate(&config)?;
  let mut tmp = tempfile::NamedTempFile::new_in(output.parent().unwrap_or(Path::new(".")))?;
  tmp.write_all(text.as_bytes())?;
  tmp.as_file().sync_all()?;
  tmp
    .persist_noclobber(&output)
    .context("Save new configuration without overwriting")?;
  println!(
    "Saved {}. Run schub doctor with the same -c option to check credentials.",
    output.display()
  );
  if !config.auth.is_empty() {
    for alias in config.auth.keys() {
      println!("Set IdentityFile or configure a password for {alias} before starting.");
    }
    return Ok(false);
  }
  yes("Start the daemon now?").or_else(|e| {
    if e
      .downcast_ref::<io::Error>()
      .is_some_and(|e| e.kind() == io::ErrorKind::UnexpectedEof)
    {
      Ok(false)
    } else {
      Err(e)
    }
  })
}
