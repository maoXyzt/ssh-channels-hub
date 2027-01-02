//! Run the real client against a local SSH server with an isolated known_hosts.
#![cfg(unix)]
use russh::keys::{Algorithm, PrivateKey};
use russh::server::{self, Auth, Handle, Session};
use std::{fs, sync::Arc, time::Duration};
use tokio::{
  io::{AsyncReadExt, AsyncWriteExt},
  net::{TcpListener, TcpStream},
  process::Command,
  sync::{mpsc, oneshot},
  time::timeout,
};

type DirectOpen = (russh::Channel<server::Msg>, server::ChannelOpenHandle);

struct Server {
  direct: mpsc::Sender<DirectOpen>,
  ready: Option<oneshot::Sender<Handle>>,
  closed: mpsc::Sender<russh::ChannelId>,
}

impl server::Handler for Server {
  type Error = russh::Error;

  async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
    assert_eq!((user, password), ("test", "fixture"));
    Ok(Auth::Accept)
  }

  async fn channel_open_direct_tcpip(
    &mut self,
    channel: russh::Channel<server::Msg>,
    _: &str,
    _: u32,
    _: &str,
    _: u32,
    reply: server::ChannelOpenHandle,
    _: &mut Session,
  ) -> Result<(), Self::Error> {
    self
      .direct
      .try_send((channel, reply))
      .map_err(|_| russh::Error::SendError)
  }

  async fn channel_close(
    &mut self,
    id: russh::ChannelId,
    _: &mut Session,
  ) -> Result<(), Self::Error> {
    let _ = self.closed.send(id).await;
    Ok(())
  }

  async fn tcpip_forward(
    &mut self,
    address: &str,
    port: &mut u32,
    session: &mut Session,
  ) -> Result<bool, Self::Error> {
    assert_eq!((address, *port), ("127.0.0.1", 1080));
    self
      .ready
      .take()
      .unwrap()
      .send(session.handle())
      .ok()
      .unwrap();
    Ok(true)
  }
}

async fn exercise(
  ssh: &TcpListener,
  config: Arc<server::Config>,
  check_timeout: bool,
  local_port: u16,
  home: &std::path::Path,
) {
  let (socket, _) = ssh.accept().await.unwrap();
  let (tx, rx) = oneshot::channel();
  let (closed, mut events) = mpsc::channel(4);
  let (direct, mut opens) = mpsc::channel(3);
  let _session = server::run_stream(
    config,
    socket,
    Server {
      direct,
      ready: Some(tx),
      closed,
    },
  )
  .await
  .unwrap();
  let handle = rx.await.unwrap();
  let open = || handle.channel_open_forwarded_tcpip("127.0.0.1", 1080, "127.0.0.1", 12345);
  // An incomplete handshake must not block the next channel.
  let stalled = open().await.unwrap();
  let stalled_id = stalled.id();
  let mut stalled = stalled.into_stream();
  stalled.write_all(&[5, 1, 0]).await.unwrap();
  assert_eq!(stalled.read_u16().await.unwrap(), 0x0500);
  let proxy = open().await.unwrap();
  let proxy_id = proxy.id();
  let mut proxy = proxy.into_stream();
  proxy.write_all(&[5, 1, 0]).await.unwrap();
  assert_eq!(proxy.read_u16().await.unwrap(), 0x0500);
  let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
  proxy
    .write_all(b"\x05\x01\x00\x03\x09localhost")
    .await
    .unwrap();
  proxy
    .write_u16(listener.local_addr().unwrap().port())
    .await
    .unwrap();
  let mut response = [0; 10];
  proxy.read_exact(&mut response).await.unwrap();
  assert_eq!(&response[..4], &[5, 0, 0, 1]);
  let (mut target, _) = listener.accept().await.unwrap();
  target.write_all(b"hi").await.unwrap();
  let mut bytes = [0; 2];
  proxy.read_exact(&mut bytes).await.unwrap();
  assert_eq!(&bytes, b"hi");
  // Keep the sending side open. A zero-length read alone would also pass on EOF.
  if !check_timeout {
    stalled.write_all(&[5, 2, 0, 1]).await.unwrap();
    stalled.read_exact(&mut response).await.unwrap();
    assert_eq!(&response[..2], &[5, 7]);
  }
  let limit = Duration::from_secs(if check_timeout { 15 } else { 3 });
  assert_eq!(
    timeout(limit, events.recv())
      .await
      .expect("expected SSH channel close"),
    Some(stalled_id)
  );

  // Dial a closed loopback listener. OSes can report refusal or unreachable.
  let unused = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let port = unused.local_addr().unwrap().port();
  drop(unused);
  let refused = open().await.unwrap();
  let refused_id = refused.id();
  let mut refused = refused.into_stream();
  refused
    .write_all(&[5, 1, 0, 5, 1, 0, 1, 127, 0, 0, 1])
    .await
    .unwrap();
  refused.write_u16(port).await.unwrap();
  assert_eq!(refused.read_u16().await.unwrap(), 0x0500);
  refused.read_exact(&mut response).await.unwrap();
  assert!(matches!(&response[..2], [5, 4 | 5]), "{response:?}");
  assert_eq!(events.recv().await, Some(refused_id));

  // CONNECT shares the same listener and must preserve pipelined bytes.
  let tunnel = open().await.unwrap();
  let tunnel_id = tunnel.id();
  let mut tunnel = tunnel.into_stream();
  let addr = listener.local_addr().unwrap();
  tunnel
    .write_all(format!("CONNECT {addr} HTTP/1.1\r\nHost: {addr}\r\n\r\nhello").as_bytes())
    .await
    .unwrap();
  let (mut upstream, _) = listener.accept().await.unwrap();
  let mut headers = Vec::new();
  while !headers.ends_with(b"\r\n\r\n") {
    headers.push(tunnel.read_u8().await.unwrap());
  }
  assert!(headers.starts_with(b"HTTP/1.1 200"));
  let mut hello = [0; 5];
  upstream.read_exact(&mut hello).await.unwrap();
  assert_eq!(&hello, b"hello");
  tunnel.shutdown().await.unwrap();
  assert_eq!(upstream.read(&mut bytes).await.unwrap(), 0);
  upstream.write_all(b"ok").await.unwrap();
  upstream.shutdown().await.unwrap();
  tunnel.read_exact(&mut bytes).await.unwrap();
  assert_eq!(&bytes, b"ok");
  assert_eq!(events.recv().await, Some(tunnel_id));

  // A sibling channel on this same session must still work.
  proxy.write_all(b"ok").await.unwrap();
  target.read_exact(&mut bytes).await.unwrap();
  assert_eq!(&bytes, b"ok");
  if !check_timeout {
    // After a half-close the target can still send its final response.
    proxy.shutdown().await.unwrap();
    assert_eq!(target.read(&mut bytes).await.unwrap(), 0);
    target.write_all(b"tx").await.unwrap();
    target.shutdown().await.unwrap();
    proxy.read_exact(&mut bytes).await.unwrap();
    assert_eq!(&bytes, b"tx");
    assert_eq!(proxy.read(&mut bytes).await.unwrap(), 0);
    assert_eq!(
      timeout(Duration::from_secs(3), events.recv())
        .await
        .expect("expected SSH channel close after clean relay"),
      Some(proxy_id)
    );
  }
  // Delay the first confirmation. A second open must still reach the server.
  let addr = ("127.0.0.1", local_port);
  let mut first = TcpStream::connect(addr).await.unwrap();
  let (delayed, reply) = opens.recv().await.unwrap();
  let mut second = TcpStream::connect(addr).await.unwrap();
  let (channel, accept) = timeout(Duration::from_secs(3), opens.recv())
    .await
    .unwrap()
    .unwrap();
  accept.accept().await;
  let mut remote = channel.into_stream();
  if check_timeout {
    assert_eq!(
      timeout(Duration::from_secs(19), first.read(&mut bytes))
        .await
        .unwrap()
        .unwrap(),
      0
    );
    reply.accept().await;
    assert_eq!(events.recv().await, Some(delayed.id()));
  } else {
    reply.reject(russh::ChannelOpenFailure::ConnectFailed).await;
    assert_eq!(first.read(&mut bytes).await.unwrap(), 0);
  }
  second.write_all(b"ok").await.unwrap();
  remote.read_exact(&mut bytes).await.unwrap();
  assert_eq!(bytes, *b"ok");
  if check_timeout {
    let output = Command::new(env!("CARGO_BIN_EXE_ssh-channels-hub"))
      .env("HOME", home)
      .current_dir(home)
      .args(["status", "--verbose", "--require-all"])
      .output()
      .await
      .unwrap();
    let status = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success(), "{status}");
    assert!(!status.contains("paused-route"), "{status}");
    let rows: Vec<_> = status
      .lines()
      .filter(|line| line.contains("Session ·"))
      .collect();
    assert_eq!(rows.len(), 2, "{status}");
    assert_eq!(rows[0], rows[1]);
    assert!(
      rows[0].contains("2 active · RTT ") && rows[0].contains(" ms · KEX "),
      "{status}"
    );
    assert!(rows[0].contains("Last disconnect"), "{status}");
  }
  let mut pending = TcpStream::connect(addr).await.unwrap();
  let _unanswered = opens.recv().await.unwrap();

  handle
    .disconnect(russh::Disconnect::ByApplication, "test".into(), "en".into())
    .await
    .unwrap();
  assert_eq!(target.read(&mut bytes).await.unwrap(), 0);
  assert_eq!(pending.read(&mut bytes).await.unwrap(), 0);
  assert_eq!(second.read(&mut bytes).await.unwrap(), 0);
}

#[tokio::test]
async fn mixed_proxy_survives_ssh_reconnect() {
  let ssh = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let port = ssh.local_addr().unwrap().port();
  let local_port = TcpListener::bind("127.0.0.1:0")
    .await
    .unwrap()
    .local_addr()
    .unwrap()
    .port();
  let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
  let home = std::env::temp_dir().join(format!("sch-test-{}-{port}", std::process::id()));
  fs::create_dir(&home).unwrap();
  fs::create_dir(home.join(".ssh")).unwrap();
  fs::write(
    home.join(".ssh/config"),
    format!("Host fixture\n HostName 127.0.0.1\n Port {port}\n User test\n"),
  )
  .unwrap();
  fs::write(
    home.join(".ssh/known_hosts"),
    format!(
      "[127.0.0.1]:{port} {}\n",
      key.public_key().to_openssh().unwrap()
    ),
  )
  .unwrap();
  fs::write(
    home.join("config.toml"),
    format!(
      r#"
[web]
enabled = false
[auth.fixture]
password = "fixture"
[[channels]]
name = "paused-route"
host = "missing"
L = "{local_port}:80"
enabled = false
[[channels]]
name = "proxy"
hostname = "fixture"
direction = "remote->local"
mode = "mixed"
remote = "1080"
[[channels]]
name = "direct"
hostname = "fixture"
direction = "local->remote"
local = "127.0.0.1:{local_port}"
remote = "80"
"#
    ),
  )
  .unwrap();
  let mut config = server::Config::default();
  config.keys.push(key);
  let config = Arc::new(config);
  let mut child = Command::new(env!("CARGO_BIN_EXE_ssh-channels-hub"))
    .env("HOME", &home)
    .current_dir(&home)
    .arg("start")
    .kill_on_drop(true)
    .spawn()
    .unwrap();
  let result = timeout(Duration::from_secs(55), async {
    exercise(&ssh, config.clone(), false, local_port, &home).await;
    exercise(&ssh, config, true, local_port, &home).await;
  })
  .await;
  child.kill().await.unwrap();
  fs::remove_dir_all(home).unwrap();
  result.unwrap();
}
