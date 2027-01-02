//! Exercise both sides of a relay using real SSH transports and isolated host keys.
#![cfg(unix)]
use russh::{
  keys::{Algorithm, PrivateKey},
  server::{self, Auth, Session},
};
use std::{fs, path::Path, sync::Arc, time::Duration};
use tokio::{
  io::{AsyncReadExt, AsyncWriteExt},
  net::TcpListener,
  process::Command,
  sync::mpsc,
  time::timeout,
};

type Open = (russh::Channel<server::Msg>, server::ChannelOpenHandle);
struct Peer {
  user: &'static str,
  closed: mpsc::Sender<russh::ChannelId>,
  listeners: mpsc::Sender<server::Handle>,
  opens: mpsc::Sender<Open>,
}
impl server::Handler for Peer {
  type Error = russh::Error;
  async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
    assert_eq!((user, password), (self.user, self.user));
    Ok(Auth::Accept)
  }
  async fn tcpip_forward(
    &mut self,
    address: &str,
    port: &mut u32,
    session: &mut Session,
  ) -> Result<bool, Self::Error> {
    assert_eq!(self.user, "entry");
    assert_eq!(address, "127.0.0.1");
    assert_eq!(*port, 0);
    *port = 15432;
    self.listeners.try_send(session.handle()).unwrap();
    Ok(true)
  }
  async fn channel_close(
    &mut self,
    id: russh::ChannelId,
    _: &mut Session,
  ) -> Result<(), Self::Error> {
    if self.user == "exit" {
      let _ = self.closed.try_send(id);
    }
    Ok(())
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
    // The CLI test command also probes both ordinary local listeners.
    if matches!(
      (self.user, host, port),
      ("entry", "127.0.0.1", 80) | ("exit", "127.0.0.1", 81)
    ) {
      reply.accept().await;
      return Ok(());
    }
    assert_eq!((self.user, host, port), ("exit", "db.internal", 5432));
    self.opens.try_send((channel, reply)).unwrap();
    Ok(())
  }
}

async fn cli(home: &Path, args: &[&str]) -> std::process::Output {
  Command::new(env!("CARGO_BIN_EXE_schub"))
    .env("HOME", home)
    .current_dir(home)
    .args(args)
    .kill_on_drop(true)
    .output()
    .await
    .unwrap()
}

#[tokio::test]
async fn relay_reuses_sessions_and_recovers_exit_without_rebinding_entry() {
  timeout(Duration::from_secs(40), async {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    fs::create_dir(home.join(".ssh")).unwrap();
    let entry = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let exit = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut hosts = String::new();
    let mut known = String::new();
    let mut cfg = server::Config::default();
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    for (alias, listener) in [("entry", &entry), ("exit", &exit)] {
      let port = listener.local_addr().unwrap().port();
      hosts += &format!("Host {alias}\n HostName 127.0.0.1\n Port {port}\n User {alias}\n");
      known += &format!(
        "[127.0.0.1]:{port} {}\n",
        key.public_key().to_openssh().unwrap()
      );
    }
    cfg.keys.push(key);
    let cfg = Arc::new(cfg);
    fs::write(home.join(".ssh/config"), hosts).unwrap();
    fs::write(home.join(".ssh/known_hosts"), known).unwrap();
    fs::write(
      home.join("config.toml"),
      r#"
[web]
enabled=false
[auth.entry]
password="entry"
[auth.exit]
password="exit"
[hosts.entry]
db={R="auto:db.internal:5432", via_ssh="exit"}
sibling={L="auto:80"}
[hosts.exit]
shared={L="auto:81"}
"#,
    )
    .unwrap();
    let (listeners, mut ready) = mpsc::channel(2);
    let (opens, mut incoming) = mpsc::channel(4);
    let (closed, mut events) = mpsc::channel(16);
    let serve = |user| Peer {
      closed: closed.clone(),
      user,
      listeners: listeners.clone(),
      opens: opens.clone(),
    };
    let mut child = Command::new(env!("CARGO_BIN_EXE_schub"))
      .env("HOME", home)
      .current_dir(home)
      .arg("start")
      .kill_on_drop(true)
      .spawn()
      .unwrap();
    let (first_entry, first_exit) = tokio::join!(
      async {
        server::run_stream(cfg.clone(), entry.accept().await.unwrap().0, serve("entry")).await
      },
      async {
        server::run_stream(cfg.clone(), exit.accept().await.unwrap().0, serve("exit")).await
      }
    );
    let _entry = first_entry.unwrap();
    let mut first_exit = Some(first_exit.unwrap());
    let handle = ready.recv().await.unwrap();
    let open = || handle.channel_open_forwarded_tcpip("127.0.0.1", 15432, "127.0.0.1", 3456);
    for round in 0..2 {
      let session = if let Some(first) = first_exit.take() {
        first
      } else {
        let socket = exit.accept().await.unwrap().0;
        while incoming.try_recv().is_ok() {}
        let status = cli(home, &["status", "--json", "--require-all"]).await;
        assert!(!status.status.success());
        assert!(!cli(home, &["port", "db"]).await.status.success());
        assert!(open().await.is_err());
        let sibling = cli(home, &["port", "sibling"]).await;
        assert!(sibling.status.success(), "{sibling:?}");
        server::run_stream(cfg.clone(), socket, serve("exit"))
          .await
          .unwrap()
      };
      let wait = cli(home, &["wait", "--timeout", "8"]).await;
      assert!(wait.status.success(), "{wait:?}");
      let status = cli(home, &["status", "--json", "--require-all"]).await;
      assert!(status.status.success(), "{status:?}");
      let json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
      let rows = json["channels"].as_array().unwrap();
      assert_eq!(rows.len(), 3);
      let db = rows.iter().find(|r| r["name"] == "db").unwrap();
      assert_eq!(db["relay"]["via_ssh"], "exit");
      let port = cli(home, &["port", "db"]).await;
      assert_eq!(String::from_utf8(port.stdout).unwrap().trim(), "15432");
      let mut refused = open().await.unwrap().into_stream();
      let (_channel, reply) = incoming.recv().await.unwrap();
      reply.reject(russh::ChannelOpenFailure::ConnectFailed).await;
      assert_eq!(refused.read(&mut [0; 1]).await.unwrap(), 0);
      let mut b = open().await.unwrap().into_stream();
      let (c, reply) = incoming.recv().await.unwrap();
      reply.accept().await;
      let active = c.id();
      let mut c = c.into_stream();
      b.write_all(b"request").await.unwrap();
      b.shutdown().await.unwrap();
      let mut buf = Vec::new();
      c.read_to_end(&mut buf).await.unwrap();
      assert_eq!(buf, b"request");
      c.write_all(b"reply").await.unwrap();
      let mut reply = [0; 5];
      b.read_exact(&mut reply).await.unwrap();
      assert_eq!(&reply, b"reply");
      if round == 0 {
        // C can disappear after B accepts but before the next open completes.
        let mut pending = open().await.unwrap().into_stream();
        session
          .handle()
          .disconnect(russh::Disconnect::ByApplication, "test".into(), "en".into())
          .await
          .unwrap();
        assert_eq!(b.read(&mut [0; 1]).await.unwrap(), 0);
        assert_eq!(pending.read(&mut [0; 1]).await.unwrap(), 0);
      } else {
        assert!(
          db["activity"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["health"] == "Reconnecting"),
          "{db}"
        );
        while events.try_recv().is_ok() {}
        let _pending = open().await.unwrap();
        let (delayed, late) = incoming.recv().await.unwrap();
        handle
          .disconnect(russh::Disconnect::ByApplication, "test".into(), "en".into())
          .await
          .unwrap();
        let socket = entry.accept().await.unwrap().0;
        assert!(cli(home, &["port", "shared"]).await.status.success());
        late.accept().await;
        let mut expected = vec![active, delayed.id()];
        while !expected.is_empty() {
          let closed = events.recv().await.unwrap();
          expected.retain(|id| *id != closed);
        }
        let _again = server::run_stream(cfg.clone(), socket, serve("entry"))
          .await
          .unwrap();
        let new_handle = ready.recv().await.unwrap();
        assert!(
          cli(home, &["wait", "--timeout", "8"])
            .await
            .status
            .success()
        );
        let mut again = new_handle
          .channel_open_forwarded_tcpip("127.0.0.1", 15432, "127.0.0.1", 4567)
          .await
          .unwrap()
          .into_stream();
        let (target, ok) = incoming.recv().await.unwrap();
        ok.accept().await;
        target.into_stream().write_all(b"x").await.unwrap();
        assert_eq!(again.read_u8().await.unwrap(), b'x');
        assert!(cli(home, &["test"]).await.status.success());
        assert!(cli(home, &["stop"]).await.status.success());
        assert!(child.wait().await.unwrap().success());
      }
    }
  })
  .await
  .unwrap();
}
