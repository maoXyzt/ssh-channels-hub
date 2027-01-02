//! Offline channel inspection and single-file edits.
use crate::config::{AppConfig, ChannelMode, ConnectionConfig, Direction, Endpoint};
use crate::ui::single_line;
use anyhow::{Context, Result, bail, ensure};
use std::{
  fs::{self, File},
  io::{Read, Seek, Write},
  path::Path,
};
use toml_edit::{Document, Item};

fn parse(contents: &str) -> Result<AppConfig> {
  toml::from_str(contents).map_err(|_| {
    anyhow::anyhow!("Invalid configuration. Run schub validate with the same -c option.")
  })
}

pub(super) fn list(path: &Path, json: bool) -> Result<()> {
  let config = parse(&fs::read_to_string(path).context("Read configuration")?)?;
  if json {
    println!("{}", serde_json::to_string(&config.channels)?);
  } else if config.channels.is_empty() {
    println!("No channels configured.");
  } else {
    println!("NAME\tSSH HOST\tDIRECTION\tLOCAL\tREMOTE\tMODE");
    for c in config.channels {
      println!(
        "{}\t{}\t{}\t{}\t{}\t{}",
        single_line(&c.name),
        single_line(&c.hostname),
        c.direction.as_arrow(),
        c.local
          .map(|e| single_line(&e.to_string()))
          .unwrap_or_else(|| "-".into()),
        single_line(&c.remote.to_string()),
        c.mode.label()
      );
    }
  }
  Ok(())
}

fn host(value: &str) -> Result<&str> {
  if let Some(inner) = value.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
    ensure!(
      inner.parse::<std::net::Ipv6Addr>().is_ok(),
      "Invalid bracketed IPv6 address"
    );
    return Ok(inner);
  }
  ensure!(
    !value.is_empty()
      && value
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_')),
    "Invalid host. Enclose IPv6 addresses in brackets."
  );
  Ok(value)
}

pub(super) fn forward(
  name: String,
  hostname: String,
  local: Option<String>,
  reverse: Option<String>,
) -> Result<ConnectionConfig> {
  ensure!(
    !name.trim().is_empty() && name == name.trim() && !name.chars().any(char::is_control),
    "Invalid channel name"
  );
  let (direction, spec) = match (local, reverse) {
    (Some(s), None) => (Direction::LocalToRemote, s),
    (None, Some(s)) => (Direction::RemoteToLocal, s),
    _ => bail!("Specify either -L or -R"),
  };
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
    _ => bail!("Expected [BIND:]PORT:HOST:PORT"),
  };
  let listener = Endpoint::tcp(host(bind)?, port.parse().context("Invalid listener port")?);
  let target = Endpoint::tcp(
    host(target)?,
    dest
      .parse::<std::num::NonZeroU16>()
      .context("Invalid destination port")?
      .get(),
  );
  let (local, remote) = if direction == Direction::LocalToRemote {
    (listener, target)
  } else {
    (target, listener)
  };
  Ok(ConnectionConfig {
    name,
    hostname,
    direction,
    mode: ChannelMode::Tcp,
    local: Some(local),
    remote,
    gateway_timeouts: None,
  })
}

// Remove only headers and assignments. Standalone comments may document the
// whole file, even when the parser attaches them to a channel header.
fn channel_lines(
  table: &toml_edit::Table,
  source: &str,
  lines: &mut Vec<std::ops::Range<usize>>,
) -> Result<()> {
  let mut record = |start: usize, end: usize| {
    let left = source[..start].rfind('\n').map_or(0, |i| i + 1);
    let right = source[end..]
      .find('\n')
      .map_or(source.len(), |i| end + i + 1);
    lines.push(left..right);
  };
  if !table.is_implicit() {
    let start = table.span().context("Missing table location")?.start;
    record(start, start);
  }
  for (key, item) in table.iter() {
    if item.is_value() {
      let start = table
        .key(key)
        .and_then(|k| k.span())
        .context("Missing key location")?
        .start;
      record(start, item.span().context("Missing value location")?.end);
    }
  }
  for (_, item) in table.iter() {
    if let Some(child) = item.as_table() {
      channel_lines(child, source, lines)?;
    }
  }
  Ok(())
}

fn update(original: &str, name: &str, add: Option<&ConnectionConfig>) -> Result<String> {
  let config = parse(original)?;
  let mut matches = config.channels.iter().enumerate().filter(|(_, c)| {
    if add.is_some() {
      c.name.trim() == name.trim()
    } else {
      c.name == name
    }
  });
  let doc = Document::parse(original).map_err(|_| anyhow::anyhow!("Invalid TOML configuration"))?;
  if let Some(channel) = add {
    ensure!(matches.next().is_none(), "Duplicate channel name");
    ensure!(
      doc.get("channels").is_none_or(Item::is_array_of_tables),
      "Editing requires [[channels]] tables"
    );
    let text = format!("{original}\n[[channels]]\n{}", toml::to_string(channel)?);
    super::init::validate(&parse(&text)?)?;
    Ok(text)
  } else {
    let (index, _) = matches.next().context("Channel not found")?;
    ensure!(
      matches.next().is_none(),
      "Expected one exact, unique channel name"
    );
    let tables = doc
      .get("channels")
      .and_then(Item::as_array_of_tables)
      .context("Editing requires [[channels]] tables")?;
    let mut lines = Vec::new();
    channel_lines(
      tables.get(index).context("Missing channel table")?,
      original,
      &mut lines,
    )?;
    lines.sort_by_key(|r| r.start);
    let mut text = original.to_owned();
    for range in lines.into_iter().rev() {
      text.replace_range(range, "");
    }
    let edited = parse(&text)?;
    ensure!(
      edited.channels.len() + 1 == config.channels.len(),
      "Unexpected channel count"
    );
    edited.checked_web_port()?;
    Ok(text)
  }
}

pub(super) fn edit(path: &Path, name: &str, add: Option<&ConnectionConfig>) -> Result<()> {
  let meta = fs::symlink_metadata(path).context("Open existing configuration")?;
  ensure!(
    meta.is_file() && !meta.permissions().readonly(),
    "Expected a writable regular file, not a symlink"
  );
  #[cfg(unix)]
  {
    use std::os::unix::fs::MetadataExt;
    ensure!(
      meta.nlink() == 1 && meta.uid() == nix::unistd::Uid::effective().as_raw(),
      "Expected a single-link configuration owned by this user"
    );
  }
  let mut file = File::options().read(true).write(true).open(path)?;
  file.try_lock().context("Configuration is busy")?;
  let mut original = String::new();
  file.read_to_string(&mut original)?;
  let text = update(&original, name, add)?;
  let mut temp = tempfile::NamedTempFile::new_in(path.parent().context("Invalid path")?)?;
  temp.write_all(text.as_bytes())?;
  temp.as_file().sync_all()?;
  file.rewind()?;
  let mut latest = String::new();
  file.read_to_string(&mut latest)?;
  ensure!(
    original == latest
      && fs::symlink_metadata(path)?.is_file()
      && same_file::Handle::from_file(file.try_clone()?)? == same_file::Handle::from_path(path)?,
    "Configuration changed during edit. Retry."
  );
  temp.persist(path)?;
  println!(
    "Updated {}. Restart a running instance with the same -c option to apply changes.",
    path.display()
  );
  Ok(())
}
