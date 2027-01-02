//! Offline channel inspection and single-file edits.
use crate::config::{AppConfig, ChannelMode, ConnectionConfig, Direction};
use crate::ui::single_line;
use anyhow::{Context, Result, bail, ensure};
use std::{
  fs::{self, File},
  io::{Read, Seek, Write},
  path::Path,
};
use toml_edit::{Document, InlineTable, Item, Table};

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

pub(super) fn forward(
  name: String,
  hostname: String,
  local: Option<String>,
  reverse: Option<String>,
) -> Result<(ConnectionConfig, String)> {
  ensure!(
    !name.trim().is_empty() && name == name.trim() && !name.chars().any(char::is_control),
    "Invalid channel name"
  );
  let (direction, spec) = match (local, reverse) {
    (Some(s), None) => (Direction::LocalToRemote, s),
    (None, Some(s)) => (Direction::RemoteToLocal, s),
    _ => bail!("Specify either -L or -R"),
  };
  let (local, remote) = crate::config::forward_endpoints(direction, &spec)?;
  Ok((
    ConnectionConfig {
      name,
      hostname,
      direction,
      mode: ChannelMode::Tcp,
      local: Some(local),
      remote,
      gateway_timeouts: None,
    },
    spec,
  ))
}

fn add_grouped(doc: Document<&str>, channel: &ConnectionConfig, spec: &str) -> Result<String> {
  let mut edited = doc.into_mut();
  let hosts = edited
    .get_mut("hosts")
    .and_then(Item::as_table_mut)
    .context("Edit inline host containers manually")?;
  let group = hosts
    .entry(&channel.hostname)
    .or_insert(Item::Table(Table::new()))
    .as_table_mut()
    .context("Edit inline host containers manually")?;
  let key = match channel.direction {
    Direction::LocalToRemote => "L",
    Direction::RemoteToLocal => "R",
  };
  let item = if group.is_implicit() && !group.is_empty() {
    let mut nested = Table::new();
    nested.insert(key, toml_edit::value(spec));
    Item::Table(nested)
  } else {
    let mut inline = InlineTable::new();
    inline.insert(key, spec.into());
    toml_edit::value(inline)
  };
  ensure!(
    group.insert(&channel.name, item).is_none(),
    "Duplicate channel name"
  );
  Ok(edited.to_string())
}

fn line_range(source: &str, start: usize, end: usize) -> std::ops::Range<usize> {
  let left = source[..start].rfind('\n').map_or(0, |i| i + 1);
  let right = source[end..]
    .find('\n')
    .map_or(source.len(), |i| end + i + 1);
  left..right
}

// Remove only headers and assignments. Standalone comments may document the
// whole file, even when the parser attaches them to a channel header.
fn channel_lines(
  table: &toml_edit::Table,
  source: &str,
  lines: &mut Vec<std::ops::Range<usize>>,
) -> Result<()> {
  let mut record = |start: usize, end: usize| {
    lines.push(line_range(source, start, end));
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

fn update(original: &str, name: &str, add: Option<(&ConnectionConfig, &str)>) -> Result<String> {
  let config = parse(original)?;
  let mut matches = config.channels.iter().enumerate().filter(|(_, c)| {
    if add.is_some() {
      c.name.trim() == name.trim()
    } else {
      c.name == name
    }
  });
  let doc = Document::parse(original).map_err(|_| anyhow::anyhow!("Invalid TOML configuration"))?;
  if let Some((channel, spec)) = add {
    ensure!(matches.next().is_none(), "Duplicate channel name");
    ensure!(
      doc.get("channels").is_none_or(Item::is_array_of_tables),
      "Editing requires [[channels]] tables"
    );
    let text = if doc.contains_key("hosts") {
      add_grouped(doc, channel, spec)?
    } else {
      format!("{original}\n[[channels]]\n{}", toml::to_string(channel)?)
    };
    super::init::validate(&parse(&text)?)?;
    Ok(text)
  } else {
    let (index, selected) = matches.next().context("Channel not found")?;
    ensure!(
      matches.next().is_none(),
      "Expected one exact, unique channel name"
    );
    let mut lines = Vec::new();
    if let Some(group) = doc
      .get("hosts")
      .and_then(|h| h.get(&selected.hostname))
      .filter(|g| g.get(name).is_some())
    {
      let group = group
        .as_table()
        .context("Edit inline host containers manually")?;
      let item = group.get(name).context("Missing channel")?;
      if let Some(table) = item.as_table() {
        channel_lines(table, original, &mut lines)?;
      } else {
        let start = group
          .key(name)
          .and_then(|k| k.span())
          .context("Missing channel key")?
          .start;
        let end = item.span().context("Missing channel value")?.end;
        lines.push(line_range(original, start, end));
      }
    } else {
      let table = doc
        .get("channels")
        .and_then(Item::as_array_of_tables)
        .and_then(|tables| tables.get(index))
        .context("Editing requires [[channels]] tables")?;
      channel_lines(table, original, &mut lines)?;
    }
    lines.sort_by_key(|r| r.start);
    let mut text = original.to_owned();
    for range in lines.into_iter().rev() {
      text.replace_range(range, "");
    }
    // Removing the last nested table also removes its implicit parents.
    if doc.contains_key("hosts")
      && !Document::parse(text.as_str())
        .map_err(|_| anyhow::anyhow!("Invalid edited configuration"))?
        .contains_key("hosts")
    {
      text.push_str("\n[hosts]\n");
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

pub(super) fn edit(path: &Path, name: &str, add: Option<(&ConnectionConfig, &str)>) -> Result<()> {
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

// Explicit allowlist so credentials cannot appear in either output format.
#[derive(serde::Serialize)]
struct Expanded {
  ssh_config: Option<std::path::PathBuf>,
  channels: Vec<ConnectionConfig>,
  reconnection: crate::config::ReconnectionConfig,
  web: crate::config::WebConfig,
}

pub(super) fn expand(path: &Path, json: bool) -> Result<()> {
  let config = parse(&fs::read_to_string(path).context("Read configuration")?)?;
  for channel in &config.channels {
    channel.validate()?;
  }
  config.checked_web_port()?;
  let output = Expanded {
    ssh_config: config.ssh_config,
    channels: config.channels,
    reconnection: config.reconnection,
    web: config.web,
  };
  if json {
    println!("{}", serde_json::to_string_pretty(&output)?)
  } else {
    print!("{}", toml::to_string_pretty(&output)?)
  }
  Ok(())
}
