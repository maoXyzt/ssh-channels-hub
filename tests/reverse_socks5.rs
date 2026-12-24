//! Run the real client against a local SSH server with an isolated known_hosts.
#![cfg(unix)]
use russh::server::{self, Auth, Handle, Session};
use russh_keys::{PublicKeyBase64, key::KeyPair};
use std::{fs, sync::Arc, time::Duration};
use tokio::{
  io::{AsyncReadExt, AsyncWriteExt},
  net::TcpListener,
  process::Command,
  sync::oneshot,
  time::timeout,
};

struct Server(Option<oneshot::Sender<Handle>>);

#[async_trait::async_trait]
impl server::Handler for Server {
  type Error = russh::Error;

  async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
    assert_eq!((user, password), ("test", "fixture"));
    Ok(Auth::Accept)
  }

  async fn tcpip_forward(
    &mut self,
    address: &str,
    port: &mut u32,
    session: &mut Session,
  ) -> Result<bool, Self::Error> {
    assert_eq!((address, *port), ("127.0.0.1", 1080));
    self.0.take().unwrap().send(session.handle()).ok().unwrap();
    Ok(true)
  }
}

async fn exercise(ssh: &TcpListener, config: Arc<server::Config>) {
  let (socket, _) = ssh.accept().await.unwrap();
  let (tx, rx) = oneshot::channel();
  let _session = server::run_stream(config, socket, Server(Some(tx)))
    .await
    .unwrap();
  let handle = rx.await.unwrap();
  let open = || handle.channel_open_forwarded_tcpip("127.0.0.1", 1080, "127.0.0.1", 12345);
  // An incomplete handshake must not block the next channel.
  let mut stalled = open().await.unwrap().into_stream();
  stalled.write_all(&[5, 1, 0]).await.unwrap();
  assert_eq!(stalled.read_u16().await.unwrap(), 0x0500);
  let mut proxy = open().await.unwrap().into_stream();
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
  proxy.write_all(b"ok").await.unwrap();
  target.read_exact(&mut bytes).await.unwrap();
  assert_eq!(&bytes, b"ok");
  stalled.write_all(&[5, 2, 0, 1]).await.unwrap();
  stalled.read_exact(&mut response).await.unwrap();
  assert_eq!(&response[..2], &[5, 7]);
  assert_eq!(stalled.read(&mut bytes).await.unwrap(), 0);
  handle
    .disconnect(russh::Disconnect::ByApplication, "test".into(), "en".into())
    .await
    .unwrap();
  assert_eq!(target.read(&mut bytes).await.unwrap(), 0);
}

#[tokio::test]
async fn reverse_socks5_survives_ssh_reconnect() {
  let ssh = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let port = ssh.local_addr().unwrap().port();
  let key = KeyPair::generate_ed25519().unwrap();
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
      "[127.0.0.1]:{port} ssh-ed25519 {}\n",
      key.public_key_base64()
    ),
  )
  .unwrap();
  fs::write(
    home.join("config.toml"),
    r#"
[web]
enabled = false
[auth.fixture]
password = "fixture"
[[channels]]
name = "proxy"
hostname = "fixture"
direction = "remote->local"
local = "socks5"
remote = "1080"
"#,
  )
  .unwrap();
  let config = Arc::new(server::Config {
    keys: vec![key],
    ..Default::default()
  });
  let mut child = Command::new(env!("CARGO_BIN_EXE_ssh-channels-hub"))
    .env("HOME", &home)
    .current_dir(&home)
    .arg("start")
    .kill_on_drop(true)
    .spawn()
    .unwrap();
  let result = timeout(Duration::from_secs(20), async {
    exercise(&ssh, config.clone()).await;
    exercise(&ssh, config).await;
  })
  .await;
  child.kill().await.unwrap();
  fs::remove_dir_all(home).unwrap();
  result.unwrap();
}
