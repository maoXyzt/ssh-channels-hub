//! Run the real client against a local SSH server with an isolated known_hosts.
#![cfg(unix)]
use russh::keys::{Algorithm, PrivateKey};
use russh::server::{self, Auth, Handle, Session};
use std::{fs, sync::Arc, time::Duration};
use tokio::{
  io::{AsyncReadExt, AsyncWriteExt},
  net::{TcpListener, TcpStream, UnixListener, UnixStream},
  process::Command,
  sync::oneshot,
  time::timeout,
};

struct Server {
  reconnect: bool,
  ready: Option<oneshot::Sender<Handle>>,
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
    host: &str,
    port: u32,
    _: &str,
    _: u32,
    reply: server::ChannelOpenHandle,
    _: &mut Session,
  ) -> Result<(), Self::Error> {
    assert_eq!((host, port), ("127.0.0.1", 80));
    reply.accept().await;
    channel.data(&b"tcp!"[..]).await?;
    Ok(())
  }

  async fn channel_open_direct_streamlocal(
    &mut self,
    channel: russh::Channel<server::Msg>,
    path: &str,
    reply: server::ChannelOpenHandle,
    _: &mut Session,
  ) -> Result<(), Self::Error> {
    assert_eq!(path, "/run/service.sock");
    reply.accept().await;
    tokio::spawn(async move {
      let mut stream = channel.into_stream();
      let mut buf = [0; 4];
      stream.read_exact(&mut buf).await.unwrap();
      assert_eq!(&buf, b"ping");
      stream.write_all(b"pong").await.unwrap();
    });
    Ok(())
  }

  async fn tcpip_forward(
    &mut self,
    _: &str,
    port: &mut u32,
    _: &mut Session,
  ) -> Result<bool, Self::Error> {
    if matches!(*port, 9003 | 9004) {
      return Ok(true);
    }
    assert_eq!(*port, 0);
    *port = if self.reconnect { 9002 } else { 9001 };
    Ok(true)
  }

  async fn streamlocal_forward(
    &mut self,
    path: &str,
    session: &mut Session,
  ) -> Result<bool, Self::Error> {
    if path == "/run/denied.sock" {
      return Ok(!self.reconnect);
    }
    if path == "/run/web.sock" {
      return Ok(true);
    }
    assert_eq!(path, "/run/reverse.sock");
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

#[tokio::test]
async fn unix_forwards_share_session_and_recover() {
  use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
  let ssh = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let port = ssh.local_addr().unwrap().port();
  let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
  let name = format!("sch-{}-{port}", std::process::id());
  let mut home = std::env::temp_dir().join(&name);
  // Long TMPDIR values can exceed sockaddr_un.sun_path on macOS.
  if home.join("target.sock").as_os_str().len() >= 104 {
    home = std::path::Path::new("/tmp").join(name);
  }
  fs::DirBuilder::new().mode(0o700).create(&home).unwrap();
  let listener = home.join("local.sock");
  let web = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let upstream_port = upstream.local_addr().unwrap().port();
  let web_port = web.local_addr().unwrap().port();
  let target = UnixListener::bind(home.join("target.sock")).unwrap();
  fs::write(home.join("occupied"), "keep").unwrap();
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
name = "denied"
hostname = "fixture"
direction = "remote->local"
local = "80"
remote = "unix:/run/denied.sock"
[[channels]]
name = "tcp-to-unix"
hostname = "fixture"
direction = "remote->local"
local = "unix:{0}/target.sock"
remote = "0"
[[channels]]
name = "unix-to-tcp"
hostname = "fixture"
direction = "remote->local"
local = "{web_port}"
remote = "unix:/run/web.sock"
[[channels]]
name = "reverse"
hostname = "fixture"
direction = "remote->local"
local = "unix:{0}/target.sock"
remote = "unix:/run/reverse.sock"
[[channels]]
name = "proxy"
hostname = "fixture"
direction = "remote->local"
remote = "9003"
mode = "socks5"
[[channels]]
name = "gateway"
hostname = "fixture"
direction = "remote->local"
remote = "9004"
local = "https://127.0.0.1:{upstream_port}"
mode = "http-gateway"
[[channels]]
name = "occupied"
hostname = "fixture"
direction = "local->remote"
local = "unix:{0}/occupied"
remote = "80"
[[channels]]
name = "direct-from-tcp"
hostname = "fixture"
direction = "local->remote"
local = "0"
remote = "unix:/run/service.sock"
[[channels]]
name = "direct-to-tcp"
hostname = "fixture"
direction = "local->remote"
local = "unix:{0}/mixed.sock"
remote = "80"
[[channels]]
name = "direct"
hostname = "fixture"
direction = "local->remote"
local = "unix:{0}/local.sock"
remote = "unix:/run/service.sock"
"#,
      home.display()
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

  let result = timeout(Duration::from_secs(25), async {
    let mut gateway_sent = 0;
    for round in 0..2 {
      let (socket, _) = ssh.accept().await.unwrap();
      let (tx, rx) = oneshot::channel();
      let _session = server::run_stream(
        config.clone(),
        socket,
        Server {
          ready: Some(tx),
          reconnect: round != 0,
        },
      )
      .await
      .unwrap();
      let handle = rx.await.unwrap();
      let mut remote = handle
        .channel_open_forwarded_streamlocal("/run/reverse.sock")
        .await
        .unwrap()
        .into_stream();
      let (mut local, _) = target.accept().await.unwrap();
      remote.write_all(b"test").await.unwrap();
      let mut buf = [0; 4];
      local.read_exact(&mut buf).await.unwrap();
      assert_eq!(&buf, b"test");
      local.write_all(b"back").await.unwrap();
      remote.read_exact(&mut buf).await.unwrap();
      assert_eq!(&buf, b"back");
      assert!(
        handle
          .channel_open_forwarded_streamlocal("/run/unknown.sock")
          .await
          .is_err()
      );

      let mut mixed = handle
        .channel_open_forwarded_tcpip("127.0.0.1", 9001 + round, "127.0.0.1", 12345)
        .await
        .unwrap()
        .into_stream();
      let (mut unix, _) = target.accept().await.unwrap();
      mixed.write_all(b"unix").await.unwrap();
      unix.read_exact(&mut buf).await.unwrap();
      assert_eq!(&buf, b"unix");
      let mut http = handle
        .channel_open_forwarded_streamlocal("/run/web.sock")
        .await
        .unwrap()
        .into_stream();
      let (mut tcp, _) = web.accept().await.unwrap();
      tcp.write_all(b"http").await.unwrap();
      http.read_exact(&mut buf).await.unwrap();
      assert_eq!(&buf, b"http");

      let mut direct = loop {
        if let Ok(conn) = UnixStream::connect(&listener).await {
          break conn;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
      };
      assert_eq!(
        fs::metadata(&listener).unwrap().permissions().mode() & 0o777,
        0o600
      );
      direct.write_all(b"ping").await.unwrap();
      direct.read_exact(&mut buf).await.unwrap();
      assert_eq!(&buf, b"pong");
      let query = |name: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ssh-channels-hub"));
        cmd
          .env("HOME", &home)
          .current_dir(&home)
          .args(["port", name]);
        cmd
      };
      let cli = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ssh-channels-hub"));
        cmd.env("HOME", &home).current_dir(&home).args(args);
        cmd
      };
      assert!(
        cli(&["wait", "--channel", "direct", "--timeout", "2"])
          .output()
          .await
          .unwrap()
          .status
          .success()
      );
      // Both failures happen before a dial. The channel still carried
      // negotiation bytes and an HTTP response.
      let mut proxy = handle
        .channel_open_forwarded_tcpip("127.0.0.1", 9003, "127.0.0.1", 12345)
        .await
        .unwrap()
        .into_stream();
      proxy.write_all(&[5, 1, 2]).await.unwrap();
      assert_eq!(proxy.read_u16().await.unwrap(), 0x05ff);
      let mut gateway = handle
        .channel_open_forwarded_tcpip("127.0.0.1", 9004, "127.0.0.1", 12345)
        .await
        .unwrap()
        .into_stream();
      let request = b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
      gateway.write_all(request).await.unwrap();
      // Close the upstream socket during TLS on each SSH session.
      drop(upstream.accept().await.unwrap());
      let mut response = Vec::new();
      gateway.read_to_end(&mut response).await.unwrap();
      assert!(response.starts_with(b"HTTP/1.1 502"));
      gateway_sent += response.len() as u32;
      let status = cli(&["status", "--json", "--require-all"])
        .output()
        .await
        .unwrap();
      assert!(!status.status.success()); // occupied socket
      let snapshot: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
      assert_eq!(snapshot["ready"], false);
      assert_eq!(snapshot["state"], "Running");
      let activity = |name: &str| {
        &snapshot["channels"]
          .as_array()
          .unwrap()
          .iter()
          .find(|c| c["name"] == name)
          .unwrap()["activity"]
      };
      let bytes = 4 * (round + 1);
      for (name, sent, received) in [
        ("direct", bytes, bytes),
        ("reverse", bytes, bytes),
        ("tcp-to-unix", 0, bytes),
        ("unix-to-tcp", bytes, 0),
        ("occupied", 0, 0),
        ("proxy", 2 * (round + 1), 3 * (round + 1)),
        ("gateway", gateway_sent, request.len() as u32 * (round + 1)),
      ] {
        assert_eq!(activity(name)["sent_bytes"], sent, "{name}");
        assert_eq!(activity(name)["received_bytes"], received, "{name}");
      }
      let stats = &activity("gateway")["gateway"];
      assert_eq!(stats["requests"], round + 1);
      assert_eq!(stats["failures"], round + 1);
      assert_eq!(stats["health"], "degraded");
      assert_eq!(stats["last_error"], "tls");
      assert!(stats["last_latency_ms"].is_u64());
      assert!(stats["last_observed_unix_secs"].is_u64());
      assert!(activity("direct").get("gateway").is_none());
      let events = activity("direct")["events"].as_array().unwrap();
      assert_eq!(events.last().unwrap()["health"], "Connected");
      assert!(events.last().unwrap()["unix_secs"].as_u64().unwrap() > 0);
      if round == 1 {
        assert!(events.iter().any(|e| e["health"] == "Reconnecting"));
      }
      let assigned = query("tcp-to-unix").output().await.unwrap();
      assert!(assigned.status.success(), "{assigned:?}");
      assert_eq!(
        String::from_utf8(assigned.stdout).unwrap().trim(),
        (9001 + round).to_string()
      );
      assert!(!query("direct").output().await.unwrap().status.success());
      let direct_output = query("direct-from-tcp").output().await.unwrap();
      assert!(direct_output.status.success(), "{direct_output:?}");
      let direct_port = String::from_utf8(direct_output.stdout)
        .unwrap()
        .trim()
        .parse::<u16>()
        .unwrap();
      assert_ne!(direct_port, 0);
      let mut from_tcp = TcpStream::connect(("127.0.0.1", direct_port))
        .await
        .unwrap();
      from_tcp.write_all(b"ping").await.unwrap();
      from_tcp.read_exact(&mut buf).await.unwrap();
      assert_eq!(&buf, b"pong");
      let mixed_path = home.join("mixed.sock");
      let mut to_tcp = UnixStream::connect(&mixed_path).await.unwrap();
      to_tcp.read_exact(&mut buf).await.unwrap();
      assert_eq!(&buf, b"tcp!");
      if round == 0 {
        handle
          .disconnect(
            russh::Disconnect::ByApplication,
            "reconnect".into(),
            "en".into(),
          )
          .await
          .unwrap();
        assert_eq!(local.read(&mut buf).await.unwrap(), 0);
      } else {
        fs::remove_file(&mixed_path).unwrap();
        fs::write(&mixed_path, "replacement").unwrap();
        assert!(
          Command::new(env!("CARGO_BIN_EXE_ssh-channels-hub"))
            .env("HOME", &home)
            .current_dir(&home)
            .arg("stop")
            .status()
            .await
            .unwrap()
            .success()
        );
        assert!(child.wait().await.unwrap().success());
        assert!(!listener.exists());
        assert_eq!(fs::read_to_string(mixed_path).unwrap(), "replacement");
      }
    }
  })
  .await;
  assert_eq!(fs::read_to_string(home.join("occupied")).unwrap(), "keep");
  fs::remove_dir_all(home).unwrap();
  result.unwrap();
}
