//! Terminal output helpers: colored badges, headers, tables.
//!
//! Colors auto-disable when stdout is not a TTY or `NO_COLOR` is set
//! (via `owo_colors::Stream::Stdout`).

use crate::config::{ChannelTypeParams, Direction};
use crate::service::{ChannelHealth, ChannelStatus, ServiceState, ServiceStatus};
use owo_colors::{OwoColorize, Stream::Stdout, Style};
use std::path::Path;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

// ---------- Styles ----------

fn bold() -> Style {
  Style::new().bold()
}

fn dim() -> Style {
  Style::new().dimmed()
}

fn green_bold() -> Style {
  Style::new().green().bold()
}

fn red_bold() -> Style {
  Style::new().red().bold()
}

fn yellow_bold() -> Style {
  Style::new().yellow().bold()
}

fn cyan_bold() -> Style {
  Style::new().cyan().bold()
}

fn blue_bold() -> Style {
  Style::new().blue().bold()
}

fn magenta_bold() -> Style {
  Style::new().magenta().bold()
}

// ---------- Force toggle ----------

/// Force-disable colors (e.g. when `--no-color` is passed).
pub fn disable_colors() {
  owo_colors::set_override(false);
}

// ---------- Status lines ----------

/// Print a success line: `✓ <msg>` (green check).
pub fn success(msg: impl AsRef<str>) {
  println!(
    "{} {}",
    "✓".if_supports_color(Stdout, |t| t.style(green_bold())),
    msg.as_ref()
  );
}

/// Print a failure line: `✗ <msg>` (red cross).
pub fn fail(msg: impl AsRef<str>) {
  println!(
    "{} {}",
    "✗".if_supports_color(Stdout, |t| t.style(red_bold())),
    msg.as_ref()
  );
}

/// Print a warning line: `⚠ <msg>` (yellow).
pub fn warn(msg: impl AsRef<str>) {
  println!(
    "{} {}",
    "⚠".if_supports_color(Stdout, |t| t.style(yellow_bold())),
    msg.as_ref()
  );
}

/// Print an informational line: `ℹ <msg>` (cyan).
pub fn info(msg: impl AsRef<str>) {
  println!(
    "{} {}",
    "ℹ".if_supports_color(Stdout, |t| t.style(cyan_bold())),
    msg.as_ref()
  );
}

/// Print a hint line: `💡 <msg>` (dimmed body).
pub fn hint(msg: impl AsRef<str>) {
  println!(
    "💡 {}",
    msg.as_ref().if_supports_color(Stdout, |t| t.style(dim()))
  );
}

/// Print a progress step prefixed with `→`.
pub fn step(msg: impl AsRef<str>) {
  println!(
    "{} {}",
    "→".if_supports_color(Stdout, |t| t.style(blue_bold())),
    msg.as_ref()
  );
}

// ---------- Headers ----------

/// Bold underlined section header preceded by an emoji.
pub fn header(emoji: &str, title: &str) {
  let styled = title.if_supports_color(Stdout, |t| t.style(Style::new().bold().underline()));
  println!("\n{}  {}", emoji, styled);
}

/// Sub-header (bold, no underline, no leading blank line).
pub fn subheader(title: &str) {
  println!("{}", title.if_supports_color(Stdout, |t| t.style(bold())));
}

// ---------- Key / value ----------

/// `key: value` row with bold key, left-padded to 14 columns.
pub fn kv(key: &str, value: impl std::fmt::Display) {
  let label = format!("{:<14}", format!("{}:", key));
  println!(
    "  {} {}",
    label.if_supports_color(Stdout, |t| t.style(bold())),
    value
  );
}

/// Same as `kv` but `value` is rendered dim.
pub fn kv_dim(key: &str, value: impl std::fmt::Display) {
  let label = format!("{:<14}", format!("{}:", key));
  let val = value.to_string();
  println!(
    "  {} {}",
    label.if_supports_color(Stdout, |t| t.style(bold())),
    val.if_supports_color(Stdout, |t| t.style(dim()))
  );
}

/// Highlight the local Web dashboard URL as a distinct startup section.
pub fn web_address(url: impl AsRef<str>) {
  header("🌐", "Web dashboard");
  let label = format!("{:<14}", "URL:");
  let url_style = cyan_bold().underline();
  println!(
    "  {} {}",
    label.if_supports_color(Stdout, |text| text.style(bold())),
    url
      .as_ref()
      .if_supports_color(Stdout, |text| text.style(url_style))
  );
}

/// Show the commands used to manage a detached service.
pub fn daemon_commands() {
  header("🛠", "Daemon commands");
  for (label, command) in [
    ("Status", "ssh-channels-hub status"),
    ("Restart", "ssh-channels-hub restart"),
    ("Stop", "ssh-channels-hub stop"),
  ] {
    let label = format!("{:<14}", format!("{}:", label));
    println!(
      "  {} {}",
      label.if_supports_color(Stdout, |text| text.style(bold())),
      command.if_supports_color(Stdout, |text| text.style(cyan_bold()))
    );
  }
}

// ---------- Service state ----------

/// Colored badge for a `ServiceState`.
pub fn state_badge(state: &ServiceState) -> String {
  let (icon, label, style) = match state {
    ServiceState::Running => ("●", "Running", green_bold()),
    ServiceState::Stopped => ("●", "Stopped", red_bold()),
    ServiceState::Starting => ("●", "Starting", yellow_bold()),
    ServiceState::Stopping => ("●", "Stopping", yellow_bold()),
    ServiceState::Error(_) => ("✗", "Error", red_bold()),
  };
  format!(
    "{} {}",
    icon.if_supports_color(Stdout, |t| t.style(style)),
    label.if_supports_color(Stdout, |t| t.style(style))
  )
}

/// `m / n` channel ratio rendered with a color cue based on coverage.
pub fn channels_ratio(active: usize, total: usize) -> String {
  let raw = format!("{}/{}", active, total);
  let style = if total == 0 {
    dim()
  } else if active == total {
    green_bold()
  } else if active == 0 {
    red_bold()
  } else {
    yellow_bold()
  };
  raw
    .if_supports_color(Stdout, |t| t.style(style))
    .to_string()
}

// ---------- Direction / endpoints ----------

/// Compact colored direction arrow: `→` for L→R, `←` for R→L.
pub fn direction_arrow(direction: Direction) -> String {
  let (sym, style) = match direction {
    Direction::LocalToRemote => ("→", green_bold()),
    Direction::RemoteToLocal => ("←", magenta_bold()),
  };
  sym
    .if_supports_color(Stdout, |t| t.style(style))
    .to_string()
}

/// Short readable direction label (`L→R` / `R→L`).
pub fn direction_short(direction: Direction) -> String {
  let (sym, style) = match direction {
    Direction::LocalToRemote => ("L→R", green_bold()),
    Direction::RemoteToLocal => ("R→L", magenta_bold()),
  };
  sym
    .if_supports_color(Stdout, |t| t.style(style))
    .to_string()
}

// ---------- Channel tables ----------

/// One row in the "Hosts found in SSH config" list rendered by `generate`.
pub fn host_entry_line(alias: &str, target: &str, key_info: &str, has_key: bool) {
  let alias_styled = alias.if_supports_color(Stdout, |t| t.style(cyan_bold()));
  let target_styled = target.if_supports_color(Stdout, |t| t.style(bold()));
  let arrow = "→".if_supports_color(Stdout, |t| t.style(blue_bold()));
  let key_style = if has_key { dim() } else { yellow_bold() };
  println!(
    "  {} [{}] {} {}  {}",
    "•".if_supports_color(Stdout, |t| t.style(blue_bold())),
    alias_styled,
    arrow,
    target_styled,
    key_info.if_supports_color(Stdout, |t| t.style(key_style)),
  );
}

/// Resolved channel entry (after merging config.toml + ~/.ssh/config).
pub fn resolved_channel_line(
  name: &str,
  username: &str,
  host: &str,
  port: u16,
  params: &ChannelTypeParams,
) {
  let name = single_line(name);
  let endpoint = single_line(&format!("{}@{}:{}", username, host, port));
  let detail = match params {
    ChannelTypeParams::Relay {
      remote,
      target,
      via,
    } => single_line(&format!("{remote} → {target} via {}", via.hostname)),
    ChannelTypeParams::RelayExit => return,
    ChannelTypeParams::Stream {
      direction,
      local,
      remote,
    } => format!(
      "{} {} {} {}",
      direction_short(*direction),
      single_line(&local.to_string()),
      direction_arrow(*direction),
      single_line(&remote.to_string())
    ),
    ChannelTypeParams::DirectTcpIp {
      listen_host,
      local_port,
      dest_host,
      dest_port,
    } => format!(
      "{} {}:{} {} {}:{}",
      direction_short(Direction::LocalToRemote),
      single_line(listen_host),
      local_port,
      direction_arrow(Direction::LocalToRemote),
      single_line(dest_host),
      dest_port,
    ),
    ChannelTypeParams::ReverseProxy {
      mode,
      remote_bind_host,
      remote_bind_port,
    } => format!(
      "{} {}:{} {} {}",
      direction_short(Direction::RemoteToLocal),
      single_line(remote_bind_host),
      remote_bind_port,
      direction_arrow(Direction::RemoteToLocal),
      mode.label()
    ),
    ChannelTypeParams::ForwardedTcpIp {
      remote_bind_host,
      remote_bind_port,
      local_connect_host,
      local_connect_port,
      ..
    } => format!(
      "{} {}:{} {} {}:{}",
      direction_short(Direction::RemoteToLocal),
      single_line(remote_bind_host),
      remote_bind_port,
      direction_arrow(Direction::RemoteToLocal),
      single_line(local_connect_host),
      local_connect_port,
    ),
  };
  println!(
    "  {} {} {} {}",
    "•".if_supports_color(Stdout, |t| t.style(blue_bold())),
    name.if_supports_color(Stdout, |t| t.style(cyan_bold())),
    endpoint.if_supports_color(Stdout, |t| t.style(dim())),
    detail,
  );
}

// ---------- High-level blocks ----------

/// Colored badge for a `ChannelHealth`. Compact form for inline rendering;
/// the caller is responsible for any extra context (e.g. last_error tail).
pub fn health_badge(health: &ChannelHealth) -> String {
  formatted_badge(health).0
}
fn formatted_badge(health: &ChannelHealth) -> (String, usize) {
  let (icon, label, style) = match health {
    ChannelHealth::Stopped => ("●", "Stopped".to_string(), dim()),
    ChannelHealth::Connecting { attempt } => (
      "●",
      if *attempt > 1 {
        format!("Connecting #{}", attempt)
      } else {
        "Connecting".to_string()
      },
      yellow_bold(),
    ),
    ChannelHealth::Connected => ("●", "Connected".to_string(), green_bold()),
    ChannelHealth::Reconnecting { attempt, .. } => {
      ("●", format!("Reconnecting #{}", attempt), yellow_bold())
    }
    ChannelHealth::Failed { .. } => ("✗", "Failed".to_string(), red_bold()),
  };
  let width = label.chars().count() + 2;
  let badge = format!(
    "{} {}",
    icon.if_supports_color(Stdout, |t| t.style(style)),
    label.if_supports_color(Stdout, |t| t.style(style))
  );
  (badge, width)
}

/// Render the per-channel health table inside Service Status. Each row shows
/// name, direction-tagged endpoints, and a colored health badge; rows in
/// Reconnecting/Failed get a second dimmed line with the last error.
pub fn print_channel_health_list(channels: &[ChannelStatus]) {
  print_details(&channels.iter().collect::<Vec<_>>());
}

fn print_details(channels: &[&ChannelStatus]) {
  if channels.is_empty() {
    return;
  }
  let count = format!("{}", channels.len());
  println!(
    "  {} {}{}{}",
    "Channels".if_supports_color(Stdout, |t| t.style(bold())),
    "(".if_supports_color(Stdout, |t| t.style(dim())),
    count.if_supports_color(Stdout, |t| t.style(cyan_bold())),
    "):".if_supports_color(Stdout, |t| t.style(dim())),
  );

  // Pad the channel name column so badges line up.
  let name_width = channels
    .iter()
    .map(|c| single_line(&c.name).width())
    .max()
    .unwrap_or(0);

  for ch in channels {
    let badge = health_badge(&ch.health);
    let arrow = direction_arrow(ch.direction);
    // For local->remote: local listens, remote is dialed; for remote->local
    // the snapshot already swapped local/remote so this rendering is uniform.
    let endpoints = format!(
      "{} {} {} {}",
      direction_short(ch.direction),
      single_line(&ch.local).if_supports_color(Stdout, |t| t.style(bold())),
      arrow,
      single_line(&ch.remote).if_supports_color(Stdout, |t| t.style(bold())),
    );
    let name_padded = column(&ch.name, name_width);
    println!(
      "  {} {}  {}  {}",
      "•".if_supports_color(Stdout, |t| t.style(blue_bold())),
      name_padded.if_supports_color(Stdout, |t| t.style(cyan_bold())),
      endpoints,
      badge,
    );
    println!(
      "      ↳ SSH host {} · {}",
      single_line(&ch.hostname),
      ch.mode.label()
    );
    if let Some(listener) = &ch.listener {
      let configured = match ch.direction {
        Direction::LocalToRemote => &ch.local,
        Direction::RemoteToLocal => &ch.remote,
      };
      if listener.to_string() != *configured {
        let listener = single_line(&listener.to_string());
        if ch.direction == Direction::RemoteToLocal {
          println!("      ↳ Listener (requested host): {listener}");
        } else {
          println!("      ↳ Listener: {listener}");
        }
      }
    }
    if !ch.activity.is_empty() {
      println!("      ↳ {}", single_line(&ch.activity.to_string()));
    }
    if let Some(session) = &ch.session {
      println!("      ↳ {}", single_line(&session.to_string()));
    }
    // Surface the failure cause on a second dim line — searching scrollback
    // for the matching `error` log lines is friction users shouldn't pay.
    let detail = match &ch.health {
      ChannelHealth::Reconnecting { last_error, .. } if !last_error.is_empty() => {
        Some(last_error.as_str())
      }
      ChannelHealth::Failed { error } if !error.is_empty() => Some(error.as_str()),
      _ => None,
    };
    if let Some(msg) = detail {
      // Keep the authentication methods visible even for long jump aliases.
      let display = single_line(msg);
      println!(
        "      ↳ {}",
        display.if_supports_color(Stdout, |t| t.style(dim()))
      );
    }
  }
}

/// Print the full Service Status block (header + state line + per-channel
/// health table). Note rendering trails the table so it's the last thing
/// the user sees in watch mode.
pub fn print_service_status(
  status: &ServiceStatus,
  config_path: &Path,
  pid: Option<&str>,
  note: Option<&str>,
) {
  print_status_view(
    status,
    &status.channels.iter().collect::<Vec<_>>(),
    config_path,
    pid,
    note,
    true,
  );
}

/// Keep untrusted field data on one terminal line. Apply before styling, never to JSON.
pub(crate) fn single_line(value: &str) -> String {
  value
    .chars()
    .map(|c| {
      if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
        '�'
      } else {
        c
      }
    })
    .collect()
}

fn column(value: &str, width: usize) -> String {
  let mut text = single_line(value);
  if text.width() > width {
    let mut used = 0;
    text = text
      .chars()
      .take_while(|c| {
        used += c.width().unwrap_or(0);
        used < width
      })
      .collect();
    text.push('…');
  }
  text.push_str(&" ".repeat(width.saturating_sub(text.width())));
  text
}

#[test]
fn compact_columns_align_wide_and_long_names() {
  assert_eq!(column("数据库", 8), "数据库  ");
  assert_eq!(column("database", 6), "datab…");
  assert_eq!(column("中\n文通道", 6).width(), 6);
}

fn compact_rows(rows: &[&ChannelStatus]) {
  let name = rows
    .iter()
    .map(|ch| single_line(&ch.name).width())
    .max()
    .unwrap_or(0)
    .clamp(4, 32);
  let host = rows
    .iter()
    .map(|ch| single_line(&ch.hostname).width())
    .max()
    .unwrap_or(0)
    .clamp(8, 32);
  println!(
    "  {:name$}  {:host$}  {:18}  LOCAL ⇄ REMOTE",
    "NAME", "SSH HOST", "SSH STATE"
  );
  for ch in rows {
    let bound = ch.listener.as_ref().map(ToString::to_string);
    let (local, remote) = match ch.direction {
      Direction::LocalToRemote => (bound.as_deref().unwrap_or(&ch.local), ch.remote.as_str()),
      Direction::RemoteToLocal => (ch.local.as_str(), bound.as_deref().unwrap_or(&ch.remote)),
    };
    let local = single_line(local);
    let remote = single_line(remote);
    let suffix = if ch.degraded() {
      " · upstream degraded"
    } else {
      ""
    };
    let (state, width) = formatted_badge(&ch.health);
    let padding = 20usize.saturating_sub(width).max(2);
    println!(
      "  {}  {}  {state}{:padding$}{local} {} {remote}{suffix}",
      column(&ch.name, name),
      column(&ch.hostname, host),
      "",
      direction_arrow(ch.direction)
    );
  }
}

pub(crate) fn print_status_view(
  status: &ServiceStatus,
  rows: &[&ChannelStatus],
  config_path: &Path,
  pid: Option<&str>,
  note: Option<&str>,
  verbose: bool,
) {
  header("📋", "Service Status");
  kv("State", state_badge(&status.state));
  kv(
    "Channels",
    format!(
      "{} connected",
      channels_ratio(status.connected_count(), status.total_count())
    ),
  );
  kv_dim("Config", single_line(&config_path.display().to_string()));
  if let Some(pid) = pid {
    kv_dim("PID", single_line(pid));
  }
  if rows.is_empty() {
    info("No matching channels.");
  } else {
    println!();
    if verbose {
      print_details(rows);
    } else {
      compact_rows(rows);
    }
  }
  if let Some(note) = note {
    println!();
    hint(single_line(note));
  }
}
