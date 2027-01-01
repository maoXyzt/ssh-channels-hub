use std::{fs, path::PathBuf, process::Output, time::Duration};
use tokio::{
  io::{AsyncReadExt, AsyncWriteExt},
  net::TcpListener,
  process::Command,
};

struct Fixture(PathBuf);

impl Fixture {
  fn new(name: &str) -> Self {
    let dir = std::env::temp_dir().join(format!("sch-probe-{name}-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    Self(dir)
  }

  async fn run(&self, config: &str, status: Option<&str>) -> Output {
    let path = self.0.join("fixture.toml");
    fs::write(&path, config).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ssh-channels-hub"));
    cmd.args(["test", "-c"]).arg(&path).kill_on_drop(true);
    let Some(body) = status else {
      return cmd.output().await.unwrap();
    };
    let ipc = TcpListener::bind("127.0.0.1:0").await.unwrap();
    fs::write(
      self.0.join("ssh-channels-hub.port"),
      ipc.local_addr().unwrap().port().to_string(),
    )
    .unwrap();
    let reply = async {
      let (mut client, _) = ipc.accept().await.unwrap();
      let mut request = String::new();
      client.read_to_string(&mut request).await.unwrap();
      assert_eq!(request, "status\n");
      client.write_all(body.as_bytes()).await.unwrap();
    };
    tokio::time::timeout(Duration::from_secs(10), async {
      tokio::join!(cmd.output(), reply).0.unwrap()
    })
    .await
    .unwrap()
  }
}

impl Drop for Fixture {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.0);
  }
}

#[tokio::test]
async fn validate_before_status_and_check_reverse_registration() {
  let f = Fixture::new("reverse");
  for (direction, mode, expected) in [
    ("local->remote", "socks5", "requires remote->local"),
    ("remote->local", "http-gateway", "requires local"),
    ("remote->local", "mixed", "live service status"),
  ] {
    let config = format!(
      r#"
ssh_config = "does-not-exist"
[[channels]]
name = "proxy"
hostname = "fixture"
direction = "{direction}"
mode = "{mode}"
remote = "1080"
"#
    );
    let output = f.run(&config, None).await;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
      !output.status.success() && stderr.contains(expected),
      "{output:?}"
    );
    if mode == "mixed" {
      let status =
        format!("state='Running'\n{config}\nlocal='Mixed (SOCKS5/HTTP)'\nhealth='Connected'")
          .replace("\"1080\"", "\"127.0.0.1:1080\"");
      let output = f.run(&config, Some(&status)).await;
      assert!(output.status.success(), "{output:?}");
      assert!(String::from_utf8_lossy(&output.stdout).contains("remote listener registered"));
    }
  }
}

#[tokio::test]
async fn require_live_matching_channel_and_connect_once_without_payload() {
  let f = Fixture::new("tcp");
  let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let config = format!(
    r#"[[channels]]
name="db"
hostname="fixture"
direction="local->remote"
local="{}"
remote="127.0.0.1:5432""#,
    listener.local_addr().unwrap()
  );
  let status = format!("state='Running'\n{config}\nhealth='Connected'");
  let failed = status.replace("Connected", "Reconnecting");
  let stale = status.replace("5432", "5433");
  for response in [None, Some(failed.as_str()), Some(stale.as_str())] {
    let output = f.run(&config, response).await;
    assert!(!output.status.success(), "{output:?}");
  }
  let output = f.run(&config, Some(&status)).await;
  assert!(output.status.success(), "{output:?}");
  let text = String::from_utf8_lossy(&output.stdout);
  assert!(text.contains("listener accepted") && !text.contains("tunnel working"));
  let listener = listener.into_std().unwrap();
  let (mut client, _) = listener.accept().unwrap();
  client.set_nonblocking(false).unwrap();
  client
    .set_read_timeout(Some(Duration::from_secs(2)))
    .unwrap();
  assert_eq!(std::io::Read::read(&mut client, &mut [0; 1]).unwrap(), 0);
  assert_eq!(
    listener.accept().unwrap_err().kind(),
    std::io::ErrorKind::WouldBlock
  );
  drop(listener);
  assert!(!f.run(&config, Some(&status)).await.status.success());
}
