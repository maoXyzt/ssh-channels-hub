use crate::config::{ChannelMode, Direction, WebConfig};
use crate::error::{AppError, Result};
use crate::service::{ChannelHealth, ServiceManager, ServiceState, ServiceStatus};
use std::fmt::Write as _;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::{Duration, timeout};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

const WEB_HOST: &str = "127.0.0.1";
const MAX_WEB_CONNECTIONS: usize = 64;
const WEB_CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);
const WEB_REFRESH_SECONDS: u64 = 30;
const REFRESH_SCRIPT: &str = r#"const refreshedAt=document.querySelector('[data-refreshed-at]');if(refreshedAt){const now=new Date();refreshedAt.dateTime=now.toISOString();refreshedAt.textContent=new Intl.DateTimeFormat([],{hour:'2-digit',minute:'2-digit',second:'2-digit'}).format(now);}"#;

struct PageContext {
  config_path: String,
  ssh_config_path: String,
}

/// Start the loopback Web status server and return its actual bound port.
pub async fn start(
  config: &WebConfig,
  service_manager: Arc<ServiceManager>,
  cancel: CancellationToken,
  config_path: &Path,
  ssh_config_path: &Path,
) -> Result<u16> {
  let (listener, port) = bind(config).await?;
  let connections = Arc::new(Semaphore::new(MAX_WEB_CONNECTIONS));
  let page_context = Arc::new(PageContext {
    config_path: config_path.display().to_string(),
    ssh_config_path: ssh_config_path.display().to_string(),
  });

  tokio::spawn(async move {
    loop {
      tokio::select! {
        _ = cancel.cancelled() => break,
        accepted = listener.accept() => match accepted {
          Ok((stream, _)) => {
            match Arc::clone(&connections).try_acquire_owned() {
              Ok(permit) => {
                let manager = Arc::clone(&service_manager);
                let page_context = Arc::clone(&page_context);
                tokio::spawn(async move {
                  let _permit = permit;
                  match timeout(
                    WEB_CONNECTION_TIMEOUT,
                    handle_connection(stream, manager, page_context),
                  )
                  .await
                  {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => debug!(error = ?error, "Web status connection failed"),
                    Err(_) => debug!("Web status connection timed out"),
                  }
                });
              }
              Err(_) => debug!("Web status connection limit reached"),
            }
          }
          Err(error) => {
            warn!(error = ?error, "Web status listener stopped");
            break;
          }
        }
      }
    }
  });

  info!(port, "Web status page started");
  Ok(port)
}

async fn bind(config: &WebConfig) -> Result<(TcpListener, u16)> {
  for port in config.port..=u16::MAX {
    match TcpListener::bind((WEB_HOST, port)).await {
      Ok(listener) => {
        let actual_port = listener.local_addr().map_err(|error| {
          AppError::Service(format!("Failed to inspect Web status listener: {}", error))
        })?;
        return Ok((listener, actual_port.port()));
      }
      Err(error) if should_try_next_port(&error, config.strict) => {
        debug!(port, "Web status port unavailable, trying the next port");
      }
      Err(error) => {
        return Err(AppError::Service(format!(
          "Failed to bind Web status page on http://{}:{}: {}",
          WEB_HOST, port, error
        )));
      }
    }
  }

  Err(AppError::Service(format!(
    "No available Web status port at or above {}",
    config.port
  )))
}

fn should_try_next_port(error: &std::io::Error, strict: bool) -> bool {
  !strict
    && matches!(
      error.kind(),
      ErrorKind::AddrInUse | ErrorKind::PermissionDenied
    )
}

async fn handle_connection(
  mut stream: TcpStream,
  service_manager: Arc<ServiceManager>,
  page_context: Arc<PageContext>,
) -> std::io::Result<()> {
  let request_line = {
    let mut request_line = String::new();
    BufReader::new(&mut stream)
      .take(8192)
      .read_line(&mut request_line)
      .await?;
    request_line
  };

  let mut request_parts = request_line.split_whitespace();
  let method = request_parts.next().unwrap_or_default();
  let path = request_parts.next().unwrap_or_default();
  let is_head = method == "HEAD";
  if method != "GET" && !is_head {
    stream
      .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
      .await?;
    return stream.shutdown().await;
  }

  let (body, content_type) = match path {
    "/" => (
      render(&service_manager.status().await, &page_context),
      "text/html; charset=utf-8",
    ),
    "/refresh.js" => (REFRESH_SCRIPT.to_string(), "text/javascript; charset=utf-8"),
    _ => {
      stream
        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await?;
      return stream.shutdown().await;
    }
  };
  let headers = format!(
    "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; script-src 'self'; base-uri 'none'; frame-ancestors 'none'\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
    content_type,
    body.len(),
  );
  stream.write_all(headers.as_bytes()).await?;
  if !is_head {
    stream.write_all(body.as_bytes()).await?;
  }
  stream.shutdown().await
}

fn escape_html(value: &str) -> String {
  value
    .replace('&', "&amp;")
    .replace('<', "&lt;")
    .replace('>', "&gt;")
    .replace('"', "&quot;")
    .replace('\'', "&#39;")
}

fn local_url(endpoint: &str) -> Option<String> {
  if endpoint.starts_with("unix:/") {
    return None;
  }
  let (host, port) = endpoint.rsplit_once(':')?;
  if port == "0" {
    return None;
  }
  let host = host
    .strip_prefix('[')
    .and_then(|value| value.strip_suffix(']'))
    .unwrap_or(host);
  let host = match host {
    "0.0.0.0" => WEB_HOST,
    "::" => "::1",
    other => other,
  };
  let host = if host.contains(':') {
    format!("[{}]", host)
  } else {
    host.to_string()
  };
  Some(format!("http://{}:{}", host, port))
}

fn health_view(health: &ChannelHealth) -> (&'static str, &'static str, Option<String>) {
  match health {
    ChannelHealth::Stopped => ("Stopped", "stopped", None),
    ChannelHealth::Connecting { attempt } => (
      "Connecting",
      "pending",
      (*attempt > 1).then(|| format!("Attempt {}", attempt)),
    ),
    ChannelHealth::Connected => ("Connected", "connected", None),
    ChannelHealth::Reconnecting {
      attempt,
      last_error,
    } => (
      "Reconnecting",
      "pending",
      Some(format!("Attempt {}: {}", attempt, last_error)),
    ),
    ChannelHealth::Failed { error } => ("Failed", "failed", Some(error.clone())),
  }
}

fn render(status: &ServiceStatus, page_context: &PageContext) -> String {
  let state = match status.state {
    ServiceState::Stopped => "Stopped",
    ServiceState::Starting => "Starting",
    ServiceState::Running => "Running",
    ServiceState::Stopping => "Stopping",
    ServiceState::Error(_) => "Error",
  };
  let state_class = if matches!(status.state, ServiceState::Running) {
    "connected"
  } else if matches!(status.state, ServiceState::Error(_)) {
    "failed"
  } else {
    "pending"
  };

  let mut rows = String::new();
  for channel in &status.channels {
    let (health, health_class, detail) = health_view(&channel.health);
    let (direction_class, direction_label, direction_transport, direction_arrow) =
      match channel.direction {
        Direction::LocalToRemote => ("outbound", "Outbound", "SSH -L", "→"),
        Direction::RemoteToLocal => ("inbound", "Inbound", "SSH -R", "←"),
      };
    let is_gateway = channel.mode == ChannelMode::HttpGateway;
    let local_label = if channel.relay.is_some() {
      "SSH target"
    } else if is_gateway {
      "HTTPS upstream"
    } else {
      "Local"
    };
    let remote_label = if is_gateway {
      "Remote HTTP listener"
    } else {
      "Remote"
    };
    let host_note = if channel.direction == Direction::RemoteToLocal
      && channel
        .listener
        .as_ref()
        .is_some_and(|l| l.unix_path().is_none())
    {
      " (requested host)"
    } else {
      ""
    };
    let mode_badge = if is_gateway {
      "<span class=\"mode-badge\">HTTP Gateway · TLS</span>"
    } else {
      ""
    };
    let action_label = if is_gateway {
      "Open upstream"
    } else {
      "Open local"
    };
    let (local, remote) = match (&channel.listener, channel.direction) {
      (Some(listener), Direction::LocalToRemote) => (listener.to_string(), channel.remote.clone()),
      (Some(listener), Direction::RemoteToLocal) => (channel.local.clone(), listener.to_string()),
      _ => (channel.local.clone(), channel.remote.clone()),
    };
    let action = channel
      .relay
      .is_none()
      .then(|| local_url(&local))
      .flatten()
      .map(|url| {
        if is_gateway {
          url.replacen("http://", "https://", 1)
        } else {
          url
        }
      })
      .map(|url| {
        format!(
          "<a class=\"open\" href=\"{}\" target=\"_blank\" rel=\"noreferrer\">{action_label}</a>",
          escape_html(&url)
        )
      })
      .unwrap_or_default();
    let activity = if channel.activity.is_empty() {
      String::new()
    } else {
      format!(
        r#"<small class="health-detail">{}</small>"#,
        escape_html(&channel.activity.to_string())
      )
    };
    let detail = detail
      .or_else(|| channel.session.as_ref().map(ToString::to_string))
      .map(|value| {
        format!(
          "<small class=\"health-detail\">{}</small>",
          escape_html(&value)
        )
      })
      .unwrap_or_default();

    let _ = write!(
      rows,
      "<tr><td class=\"channel\" data-label=\"Channel\"><strong>{}</strong>{mode_badge}<span class=\"direction {}\"><i aria-hidden=\"true\">{}</i><b>{}</b><code>{}</code></span></td><td class=\"route-cell\" data-label=\"Route\"><div class=\"route {}\"><div class=\"endpoint local\"><span>{local_label}</span><code>{}</code></div><div class=\"rail {}\" aria-label=\"{}\"><i></i><b aria-hidden=\"true\">{}</b></div><div class=\"endpoint remote\"><span>{remote_label}{host_note}</span><code>{}</code><small class=\"ssh-host\">SSH host <b>{}</b></small></div></div></td><td class=\"health-cell\" data-label=\"SSH health\"><span class=\"health {}\"><i></i>{}</span>{}{activity}</td><td class=\"action\">{}</td></tr>",
      escape_html(&channel.name),
      direction_class,
      direction_arrow,
      direction_label,
      direction_transport,
      direction_class,
      escape_html(&local),
      direction_class,
      channel.direction.as_arrow(),
      direction_arrow,
      escape_html(&remote),
      escape_html(&channel.hostname),
      health_class,
      health,
      detail,
      action,
    );
  }

  if rows.is_empty() {
    rows.push_str("<tr><td class=\"empty\" colspan=\"4\"><div class=\"empty-route\"><i></i><span></span><i></i></div><strong>No channels configured</strong></td></tr>");
  }

  let gateways = status
    .channels
    .iter()
    .filter(|channel| channel.mode == ChannelMode::HttpGateway)
    .count();
  let connected = status.connected_count();
  let total = status.total_count();
  let coverage = (connected * 100).checked_div(total).unwrap_or(0);

  format!(
    r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="refresh" content="{WEB_REFRESH_SECONDS}">
<title>SSH Channels Hub</title>
<style>
:root{{--canvas:#f2f4f3;--surface:#fbfcfb;--surface-hover:#f7f9f8;--ink:#17201d;--secondary:#53605b;--tertiary:#75807c;--muted:#919a96;--line:rgba(23,32,29,.12);--line-soft:rgba(23,32,29,.07);--line-strong:rgba(23,32,29,.2);--green:#14734a;--green-soft:#e4f3eb;--amber:#8a5b08;--amber-soft:#fff2d5;--red:#a33b32;--red-soft:#fbe9e7;--blue:#215f8d;--blue-soft:#e8f1f7;--inbound:#8b3f74;--inbound-soft:#f6e9f1}}
*{{box-sizing:border-box}}
body{{min-width:320px;min-height:100vh;margin:0;background:var(--canvas);color:var(--ink);font:14px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif;letter-spacing:0}}
.frame{{width:min(1180px,calc(100% - 40px));margin:0 auto;padding:36px 0 64px}}
.topbar{{display:flex;align-items:center;justify-content:space-between;gap:32px;padding-bottom:28px;border-bottom:1px solid var(--line)}}
.brand{{display:flex;align-items:center;gap:14px}}
.mark{{position:relative;width:38px;height:38px;flex:0 0 38px;border:1px solid var(--line-strong);border-radius:6px;background:var(--surface)}}
.mark::before,.mark::after{{content:"";position:absolute;left:8px;width:5px;height:5px;border:2px solid var(--green);border-radius:50%;background:var(--surface)}}
.mark::before{{top:8px}}.mark::after{{bottom:8px}}
.mark i{{position:absolute;left:11px;top:14px;width:14px;height:8px;border-right:2px solid var(--blue);border-bottom:2px solid var(--blue)}}
.kicker,.section-heading p{{margin:0;color:var(--tertiary);font-size:10px;font-weight:750;text-transform:uppercase}}
h1{{margin:1px 0 0;font-size:21px;line-height:1.25;font-weight:720;letter-spacing:0}}
.overview{{display:flex;align-items:center;gap:22px}}
.service,.coverage{{display:grid;gap:2px}}.coverage{{position:relative;padding-bottom:7px}}
.service-label,.coverage small{{color:var(--tertiary);font-size:11px}}
.divider{{width:1px;height:34px;background:var(--line)}}
.coverage span{{font-variant-numeric:tabular-nums;line-height:1}}
.coverage strong{{font-size:18px}}.coverage em{{color:var(--tertiary);font-style:normal;font-weight:650}}
.health{{display:inline-flex;align-items:center;gap:7px;width:max-content;font-weight:720}}
.health i{{width:7px;height:7px;border-radius:50%;background:currentColor;box-shadow:0 0 0 3px color-mix(in srgb,currentColor 12%,transparent)}}
.connected{{color:var(--green)}}.pending{{color:var(--amber)}}.failed{{color:var(--red)}}.stopped{{color:var(--muted)}}
.coverage-bar{{position:absolute;left:0;bottom:0;height:2px;max-width:100%;border-radius:1px;background:var(--green)}}
.config-context{{display:grid;grid-template-columns:minmax(0,1fr) minmax(0,1fr);gap:24px;padding:16px 0;border-bottom:1px solid var(--line)}}.config-context div{{min-width:0}}.config-context span{{display:block;margin-bottom:3px;color:var(--muted);font-size:9px;font-weight:750;text-transform:uppercase}}.config-context code{{display:block;color:var(--tertiary);font:11px/1.45 ui-monospace,SFMono-Regular,Consolas,monospace;overflow-wrap:anywhere}}
.section-heading{{display:flex;align-items:flex-end;justify-content:space-between;gap:20px;margin:30px 0 12px}}
.section-heading h2{{margin:2px 0 0;font-size:16px;line-height:1.3;letter-spacing:0}}
.section-meta{{display:flex;align-items:center;gap:14px}}
.refresh{{display:inline-flex;align-items:center;gap:4px;color:var(--tertiary);font:11px/1 ui-monospace,SFMono-Regular,Consolas,monospace;text-decoration:none}}.refresh i{{color:var(--blue);font:700 15px/1 system-ui,-apple-system,"Segoe UI",sans-serif}}.refresh time::before{{content:"· Updated ";color:var(--muted)}}.refresh:hover{{color:var(--blue)}}.refresh:focus-visible{{outline:2px solid var(--blue);outline-offset:3px}}
.count{{color:var(--tertiary);font-size:12px;font-variant-numeric:tabular-nums}}
.panel{{overflow:hidden;background:var(--surface);border:1px solid var(--line);border-radius:6px}}
table{{width:100%;border-collapse:collapse}}
th,td{{padding:18px;text-align:left;border-bottom:1px solid var(--line-soft);vertical-align:middle}}
th{{padding-top:11px;padding-bottom:11px;color:var(--muted);font-size:10px;font-weight:750;text-transform:uppercase}}
tbody tr{{transition:background-color 140ms ease}}tbody tr:hover{{background:var(--surface-hover)}}tr:last-child td{{border-bottom:0}}
.channel{{width:180px}}.channel strong{{display:block;font-size:14px;font-weight:720;overflow-wrap:anywhere}}
.direction{{display:flex;align-items:center;gap:5px;width:max-content;margin-top:5px;color:var(--direction)}}.direction i{{display:grid;place-items:center;width:20px;height:20px;border-radius:4px;background:var(--direction-soft);font:800 14px/1 system-ui,-apple-system,"Segoe UI",sans-serif}}.direction b{{font-size:10px;text-transform:uppercase}}.direction code{{margin-left:1px;color:var(--tertiary);font:10px/1.4 ui-monospace,SFMono-Regular,Consolas,monospace}}
.outbound{{--direction:var(--blue);--direction-soft:var(--blue-soft)}}.inbound{{--direction:var(--inbound);--direction-soft:var(--inbound-soft)}}
.route-cell{{width:52%}}
.route{{display:grid;grid-template-columns:minmax(110px,1fr) 92px minmax(110px,1fr);align-items:center;gap:10px}}
.endpoint{{min-width:0}}.endpoint span{{display:block;margin-bottom:3px;color:var(--muted);font-size:9px;font-weight:750;text-transform:uppercase}}.endpoint code{{display:block;color:var(--secondary);font:12px/1.4 ui-monospace,SFMono-Regular,Consolas,monospace;overflow-wrap:anywhere}}
.ssh-host{{display:block;margin-top:5px;color:var(--muted);font-size:10px;overflow-wrap:anywhere}}.ssh-host b{{color:var(--tertiary);font:650 10px/1.4 ui-monospace,SFMono-Regular,Consolas,monospace}}
.route.outbound .remote code,.route.inbound .local code{{color:var(--direction);font-weight:720}}
.rail{{position:relative;display:flex;align-items:center;justify-content:center;height:28px;color:var(--direction)}}
.rail i{{position:absolute;left:0;right:0;top:13px;height:2px;background:var(--direction)}}
.rail i::before,.rail i::after{{content:"";position:absolute;top:-3px;width:8px;height:8px;border:2px solid var(--direction);border-radius:50%;background:var(--surface)}}
.rail i::before{{left:0}}.rail i::after{{right:0}}
.rail b{{position:relative;z-index:1;display:grid;place-items:center;width:24px;height:24px;border:1px solid var(--direction);border-radius:4px;background:var(--direction-soft);font:800 16px/1 system-ui,-apple-system,"Segoe UI",sans-serif}}
tr:hover .rail i::before,tr:hover .rail i::after{{background:var(--surface-hover)}}
.health-cell{{width:170px}}.health-detail{{display:block;max-width:260px;margin-top:4px;color:var(--tertiary);font-size:11px;overflow-wrap:anywhere}}
.action{{width:112px;text-align:right}}
.open{{display:inline-flex;align-items:center;min-height:32px;padding:6px 10px;border:1px solid var(--line-strong);border-radius:4px;color:var(--blue);background:var(--surface);font-size:12px;font-weight:720;text-decoration:none;white-space:nowrap;transition:color 140ms ease,background-color 140ms ease,border-color 140ms ease}}
.open:hover{{border-color:var(--blue);color:var(--surface);background:var(--blue)}}.open:focus-visible{{outline:2px solid var(--blue);outline-offset:2px}}
.empty{{padding:72px 24px;text-align:center;color:var(--tertiary)}}.empty strong{{display:block;margin-top:14px;color:var(--secondary);font-size:13px}}
.empty-route{{display:flex;align-items:center;justify-content:center;width:132px;margin:0 auto}}.empty-route i{{width:9px;height:9px;border:2px solid var(--muted);border-radius:50%}}.empty-route span{{width:96px;height:1px;background:var(--line-strong)}}
@media(prefers-color-scheme:dark){{:root{{--canvas:#111614;--surface:#171d1a;--surface-hover:#1b221f;--ink:#e7ece9;--secondary:#b4bfba;--tertiary:#84918b;--muted:#66736d;--line:rgba(231,236,233,.13);--line-soft:rgba(231,236,233,.08);--line-strong:rgba(231,236,233,.22);--green:#58b98a;--green-soft:#173b2a;--amber:#d8a847;--amber-soft:#3d3016;--red:#df7b71;--red-soft:#40201e;--blue:#70acd4;--blue-soft:#193247;--inbound:#d68ab8;--inbound-soft:#3d2032}}}}
@media(max-width:760px){{.frame{{width:calc(100% - 24px);padding:24px 0 40px}}.topbar{{align-items:flex-start;flex-direction:column;gap:20px;padding-bottom:20px}}.overview{{width:100%;max-width:100%;justify-content:space-between}}.divider{{margin-left:auto}}.config-context{{grid-template-columns:1fr;gap:10px}}.section-heading{{align-items:flex-start;flex-direction:column;gap:8px;margin-top:24px}}.section-meta{{width:100%;justify-content:space-between}}table,tbody{{display:block;width:100%}}thead{{display:none}}tbody tr{{display:grid;width:100%;min-width:0;grid-template-columns:minmax(0,1fr) auto;padding:16px 14px;border-bottom:1px solid var(--line-soft)}}td{{display:block;min-width:0;padding:4px 0;border:0}}td::before{{content:attr(data-label);display:block;margin-bottom:3px;color:var(--muted);font-size:9px;font-weight:750;text-transform:uppercase}}.channel{{width:auto}}.route-cell,.health-cell{{grid-column:1/-1;width:auto;margin-top:12px}}.route{{grid-template-columns:minmax(0,1fr) 54px minmax(0,1fr);gap:6px}}.rail b{{padding:1px 4px}}.action{{grid-column:2;grid-row:1;width:auto;padding-left:10px;align-self:start}}.health-detail{{max-width:none}}}}
.mode-badge{{display:inline-flex;margin-top:6px;padding:3px 8px;border:1px solid var(--line-strong);border-radius:4px;background:var(--blue-soft);color:var(--blue);font-size:12px;font-weight:650}}
:root{{--muted:#596760;--tertiary:#53605b}}
.open,.refresh{{min-height:44px}}.refresh{{flex-wrap:wrap;line-height:1.5}}.count{{overflow-wrap:anywhere}}
.endpoint span,.config-context span,th{{font-size:12px}}.ssh-host,.ssh-host b,.health-detail{{font-size:12px}}
@media(prefers-color-scheme:dark){{:root{{--muted:#a2b0a8;--tertiary:#a2b0a8}}}}
@media(prefers-reduced-motion:reduce){{*,*::before,*::after{{transition:none!important}}}}
@media(max-width:760px){{body{{font-size:16px}}.channel strong{{font-size:16px}}.section-meta{{flex-wrap:wrap;gap:8px}}}}
</style>
</head>
<body><main class="frame"><header class="topbar"><div class="brand"><span class="mark" aria-hidden="true"><i></i></span><div><p class="kicker">SSH Channels Hub</p><h1>Channel overview</h1></div></div><div class="overview"><div class="service"><span class="health {state_class}"><i></i>{state}</span><span class="service-label">Service</span></div><span class="divider" aria-hidden="true"></span><div class="coverage"><span><strong>{connected}</strong><em> / {total}</em></span><small>Connected</small><span class="coverage-bar" style="width:{coverage}%"></span></div></div></header><div class="config-context" aria-label="Configuration files"><div><span>Config</span><code>{config_path}</code></div><div><span>SSH config</span><code>{ssh_config_path}</code></div></div><div class="section-heading"><div><p>Route ledger</p><h2>Forwarded channels</h2></div><div class="section-meta"><a class="refresh" href="/" title="Refresh now; auto refresh every {WEB_REFRESH_SECONDS} seconds"><i aria-hidden="true">↻</i><span>{WEB_REFRESH_SECONDS}s</span><time data-refreshed-at>Just now</time></a><span class="count">{total} channels · {gateways} HTTP gateways</span></div></div><section class="panel" aria-label="Channel status"><table><thead><tr><th>Channel</th><th>Local / remote route</th><th>SSH health</th><th></th></tr></thead><tbody>{rows}</tbody></table></section></main><script src="/refresh.js" defer></script></body>
</html>"#,
    config_path = escape_html(&page_context.config_path),
    ssh_config_path = escape_html(&page_context.ssh_config_path),
  )
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::service::{ChannelStatus, ServiceStatus};

  #[test]
  fn assigned_ports_replace_only_the_listener_side() {
    for direction in [Direction::LocalToRemote, Direction::RemoteToLocal] {
      let direct = direction == Direction::LocalToRemote;
      let status = ServiceStatus {
        state: ServiceState::Running,
        channels: vec![ChannelStatus {
          relay: None,
          activity: Default::default(),
          listener: Some(crate::config::Endpoint::tcp("127.0.0.1", 4321)),
          session: None,
          name: "dynamic".into(),
          hostname: "server".into(),
          mode: ChannelMode::Tcp,
          direction,
          local: if direct {
            "127.0.0.1:0"
          } else {
            "127.0.0.1:3000"
          }
          .into(),
          remote: if direct { "server:80" } else { "127.0.0.1:0" }.into(),
          health: ChannelHealth::Connected,
        }],
      };
      let page = render(
        &status,
        &PageContext {
          config_path: "config.toml".into(),
          ssh_config_path: "hosts".into(),
        },
      );
      assert!(page.contains("<code>127.0.0.1:4321</code>"));
      assert!(!page.contains("127.0.0.1:0"));
      assert_eq!(page.contains("requested host"), !direct);
      assert_eq!(page.contains(r#"href="http://127.0.0.1:4321""#), direct);
      assert_eq!(page.contains(r#"href="http://127.0.0.1:3000""#), !direct);
    }
  }

  #[test]
  fn renders_escaped_channels_and_links_both_directions_to_local() {
    let status = ServiceStatus {
      state: ServiceState::Running,
      channels: vec![
        ChannelStatus {
          relay: None,
          activity: crate::service::ChannelActivity {
            gateway: None,
            sent_bytes: 10,
            received_bytes: 20,
            events: vec![crate::service::ChannelEvent {
              unix_secs: 123,
              health: "<test>".into(),
            }],
          },
          listener: None,
          session: Some(crate::service::SessionDiagnostics {
            active_relays: 2,
            rtt_ms: Some(42),
            kex: "<fixture>".into(),
            ..Default::default()
          }),
          name: "web <prod>".into(),
          hostname: "prod <ssh>".into(),
          mode: ChannelMode::Tcp,
          direction: Direction::LocalToRemote,
          local: "0.0.0.0:8080".into(),
          remote: "web.internal:80".into(),
          health: ChannelHealth::Connected,
        },
        ChannelStatus {
          relay: None,
          activity: Default::default(),
          listener: None,
          session: None,
          name: "reverse".into(),
          hostname: "edge-gateway".into(),
          mode: ChannelMode::Tcp,
          direction: Direction::RemoteToLocal,
          local: "127.0.0.1:3000".into(),
          remote: "127.0.0.1:9000".into(),
          health: ChannelHealth::Failed {
            error: "bad <key>".into(),
          },
        },
      ],
    };

    let page = render(
      &status,
      &PageContext {
        config_path: "/tmp/config<&>.toml".into(),
        ssh_config_path: "/tmp/ssh<&>/config".into(),
      },
    );
    assert!(page.contains("Sent 10 B · Received 20 B · &lt;test&gt;"));
    assert!(page.contains("web &lt;prod&gt;"));
    assert!(page.contains("2 active · RTT 42 ms · KEX &lt;fixture&gt;"));
    assert!(page.contains("href=\"http://127.0.0.1:8080\""));
    assert!(page.contains("href=\"http://127.0.0.1:3000\""));
    assert!(!page.contains("href=\"http://127.0.0.1:9000\""));
    assert_eq!(page.matches("class=\"open\"").count(), 2);
    assert!(page.contains("class=\"direction outbound\""));
    assert!(page.contains("<b>Outbound</b><code>SSH -L</code>"));
    assert!(page.contains("class=\"direction inbound\""));
    assert!(page.contains("<b>Inbound</b><code>SSH -R</code>"));
    assert!(page.contains("class=\"rail inbound\""));
    assert!(page.contains("http-equiv=\"refresh\" content=\"30\""));
    assert!(page.contains("title=\"Refresh now; auto refresh every 30 seconds\""));
    assert!(page.contains("<a class=\"refresh\" href=\"/\""));
    assert!(page.contains("data-refreshed-at"));
    assert!(page.contains("src=\"/refresh.js\""));
    assert!(REFRESH_SCRIPT.contains("Intl.DateTimeFormat"));
    assert!(page.contains("SSH host <b>prod &lt;ssh&gt;</b>"));
    assert!(page.contains("/tmp/config&lt;&amp;&gt;.toml"));
    assert!(page.contains("/tmp/ssh&lt;&amp;&gt;/config"));
    assert!(page.contains("bad &lt;key&gt;"));
  }

  #[test]
  fn socks5_has_no_http_link() {
    assert_eq!(local_url("SOCKS5"), None);
  }

  #[test]
  fn renders_gateway_protocol_topology_and_tls_link() {
    let page = render(
      &ServiceStatus {
        state: ServiceState::Running,
        channels: vec![ChannelStatus {
          relay: None,
          activity: crate::service::ChannelActivity {
            gateway: Some(crate::http_gateway::GatewayStats {
              last_error: Some("<tls>".into()),
              requests: 3,
              failures: 1,
              ..Default::default()
            }),
            ..Default::default()
          },
          listener: None,
          session: None,
          name: "gateway <prod>".into(),
          hostname: "edge".into(),
          direction: Direction::RemoteToLocal,
          mode: ChannelMode::HttpGateway,
          local: "[::1]:8443".into(),
          remote: "127.0.0.1:8080".into(),
          health: ChannelHealth::Connected,
        }],
      },
      &PageContext {
        config_path: "config.toml".into(),
        ssh_config_path: "ssh/config".into(),
      },
    );
    assert!(page.contains("gateway &lt;prod&gt;"));
    assert!(page.contains("requests 3 · failures 1 · last error &lt;tls&gt;"));
    assert!(page.contains("HTTP Gateway · TLS"));
    assert!(page.contains("HTTPS upstream"));
    assert!(page.contains("Remote HTTP listener"));
    assert!(page.contains("href=\"https://[::1]:8443\""));
    assert!(page.contains("Open upstream"));
    assert!(!page.contains("href=\"http://127.0.0.1:8080\""));
    assert!(page.contains("1 channels · 1 HTTP gateways"));
    assert!(page.contains("SSH health"));
  }

  #[test]
  fn local_url_formats_ipv6() {
    assert_eq!(local_url("::1:3306").as_deref(), Some("http://[::1]:3306"));
    assert_eq!(
      local_url("[::1]:3306").as_deref(),
      Some("http://[::1]:3306")
    );
  }

  #[test]
  fn renders_host_key_remediation_command() {
    let page = render(
      &ServiceStatus {
        state: ServiceState::Running,
        channels: vec![ChannelStatus {
          relay:None,          activity: Default::default(),
          listener: None,
          session: None,
          name: "db".into(),
          hostname: "db".into(),
          mode: ChannelMode::Tcp,
          direction: Direction::LocalToRemote,
          local: "127.0.0.1:3306".into(),
          remote: "127.0.0.1:3306".into(),
          health: ChannelHealth::Failed {
            error: "Verify the fingerprint, then run `ssh-keyscan -p 2222 'db.example.com' >> ~/.ssh/known_hosts`.".into(),
          },
        }],
      },
      &PageContext {
        config_path: "config.toml".into(),
        ssh_config_path: "~/.ssh/config".into(),
      },
    );

    assert!(
      page.contains("ssh-keyscan -p 2222 &#39;db.example.com&#39; &gt;&gt; ~/.ssh/known_hosts")
    );
  }

  #[test]
  fn non_strict_web_port_binding_retries_permission_denied() {
    assert!(should_try_next_port(
      &std::io::Error::from(ErrorKind::PermissionDenied),
      false
    ));
    assert!(!should_try_next_port(
      &std::io::Error::from(ErrorKind::PermissionDenied),
      true
    ));
  }

  #[tokio::test]
  async fn occupied_port_falls_forward_unless_strict() {
    let (_, ephemeral_port) = bind(&WebConfig {
      port: 0,
      strict: true,
      ..WebConfig::default()
    })
    .await
    .unwrap();
    assert_ne!(ephemeral_port, 0);

    let occupied = TcpListener::bind((WEB_HOST, 0)).await.unwrap();
    let port = occupied.local_addr().unwrap().port();
    if port == u16::MAX {
      return;
    }

    let flexible = WebConfig {
      port,
      ..WebConfig::default()
    };
    let (_, actual_port) = bind(&flexible).await.unwrap();
    assert!(actual_port > port);

    let strict = WebConfig {
      strict: true,
      ..flexible
    };
    assert!(bind(&strict).await.is_err());
  }
}
