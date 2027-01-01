use std::{
  fs,
  net::TcpListener,
  path::PathBuf,
  process::{Command, Output},
};

const CUSTOM: [&str; 2] = ["blue.toml", "green.toml"];
struct Fixture {
  root: PathBuf,
  custom: Vec<&'static str>,
}

impl Fixture {
  fn new(name: &str) -> Self {
    let root = std::env::temp_dir().join(format!("sch-{name}-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let fixture = Self {
      root,
      custom: Vec::new(),
    };
    fs::write(fixture.root.join("hosts"), "").unwrap();
    fixture.configure("enabled = false");
    fixture
  }

  fn configure(&self, web: &str) {
    fs::write(
      self.root.join("config.toml"),
      format!("ssh_config = 'hosts'\n[web]\n{web}\n"),
    )
    .unwrap();
  }

  fn run(&self, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ssh-channels-hub"))
      .current_dir(&self.root)
      .args(args)
      .output()
      .unwrap()
  }

  fn ok(&self, args: &[&str]) {
    let result = self.run(args);
    assert!(result.status.success(), "{result:?}");
  }
}

impl Drop for Fixture {
  fn drop(&mut self) {
    if self.root.join("ssh-channels-hub.pid").exists() {
      self.run(&["stop"]);
    }
    for name in &self.custom {
      self.run(&["-c", name, "stop"]);
    }
    let _ = fs::remove_dir_all(&self.root);
  }
}

#[test]
fn daemon_reports_child_failure_and_preserves_running_service_on_invalid_restart() {
  let f = Fixture::new("lifecycle");
  let pid = f.root.join("ssh-channels-hub.pid");
  let port = f.root.join("ssh-channels-hub.port");
  let start = ["start", "-D"];
  fs::remove_file(f.root.join("hosts")).unwrap();
  let result = f.run(&start);
  assert!(!result.status.success(), "{result:?}");
  assert!(
    String::from_utf8_lossy(&result.stderr).contains("SSH config"),
    "{result:?}"
  );
  assert!(!port.exists());

  fs::write(f.root.join("hosts"), "").unwrap();
  f.ok(&start);
  let original = fs::read(&pid).unwrap();
  assert!(port.exists());
  assert!(!f.run(&start).status.success());
  fs::remove_file(f.root.join("hosts")).unwrap();
  assert!(!f.run(&["restart"]).status.success());
  assert_eq!(fs::read(&pid).unwrap(), original);
  fs::write(f.root.join("hosts"), "").unwrap();
  f.ok(&["restart"]);
  assert!(pid.exists() && port.exists());
  f.ok(&["stop"]);
  assert!(!pid.exists() && !port.exists());
}

#[test]
fn strict_web_bind_failure_reaches_parent_and_releases_lock() {
  let f = Fixture::new("web-bind");
  let listener = TcpListener::bind("127.0.0.1:0").unwrap();
  let port = listener.local_addr().unwrap().port();
  f.configure(&format!("enabled = true\nstrict = true\nport = {port}"));
  let start = ["start", "-D"];
  let result = f.run(&start);
  assert!(!result.status.success());
  assert!(
    String::from_utf8_lossy(&result.stderr).contains("Web status"),
    "{result:?}"
  );
  drop(listener);
  f.ok(&start);
  f.ok(&["stop"]);
  TcpListener::bind(("127.0.0.1", port)).unwrap();
}

#[test]
fn invalid_stop_ack_does_not_remove_files_or_restart() {
  use std::io::{Read, Write};
  for ack in [b"no\n", b"ok\n"] {
    let f = Fixture::new("legacy-stop");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = f.root.join("ssh-channels-hub.port");
    fs::write(&port, listener.local_addr().unwrap().port().to_string()).unwrap();
    let server = std::thread::spawn(move || {
      let (mut stream, _) = listener.accept().unwrap();
      let mut buf = [0; 5];
      stream.read_exact(&mut buf).unwrap();
      assert_eq!(&buf, b"stop\n");
      stream.write_all(ack).unwrap();
    });
    let result = f.run(&["restart"]);
    assert!(!result.status.success(), "{result:?}");
    server.join().unwrap();
    assert!(port.exists());
    f.ok(&["stop"]);
    assert!(!port.exists());
  }
}

#[test]
fn stop_cleans_metadata_from_interrupted_startup() {
  let f = Fixture::new("interrupted");
  let files = [
    "ssh-channels-hub.pid",
    "ssh-channels-hub.web.port",
    "ssh-channels-hub.port",
  ]
  .map(|name| f.root.join(name));
  for path in &files {
    fs::write(path, "").unwrap();
  }
  f.ok(&["stop"]);
  assert!(files.iter().all(|path| !path.exists()));
}

#[test]
fn instances_in_one_directory_have_independent_lifecycles() {
  let mut f = Fixture::new("instances");
  f.custom.extend(CUSTOM);
  f.configure("enabled=true\nport=0");
  let running = |name: &str| {
    let output = f.run(&["-c", name, "status", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    status["state"] == "Running"
  };
  for name in CUSTOM {
    fs::copy(f.root.join("config.toml"), f.root.join(name)).unwrap();
  }
  for name in std::iter::once("config.toml").chain(CUSTOM) {
    assert!(!running(name));
    let output = f.run(&["-c", name, "start", "-D"]);
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("-c FILE"));
    assert!(running(name));
    assert!(!f.run(&["-c", name, "start", "-D"]).status.success());
  }
  let ports = fs::read_dir(&f.root)
    .unwrap()
    .filter_map(|e| {
      let path = e.unwrap().path();
      (path.extension()?.to_str()? == "port").then(|| fs::read_to_string(path).unwrap())
    })
    .collect::<std::collections::HashSet<_>>();
  assert_eq!(ports.len(), 6);
  let pid = fs::read(f.root.join("ssh-channels-hub.pid")).unwrap();
  f.ok(&["-c", "blue.toml", "restart"]);
  f.ok(&["-c", "green.toml", "stop"]);
  assert!(running("blue.toml"));
  assert!(!running("green.toml"));
  assert_eq!(fs::read(f.root.join("ssh-channels-hub.pid")).unwrap(), pid);
  f.ok(&["stop"]);
  assert!(running("blue.toml"));
  // Simulate a crashed default instance whose old port was reused by blue.
  let stale = f.root.join("ssh-channels-hub.port");
  let live = fs::read_dir(&f.root)
    .unwrap()
    .map(|e| e.unwrap().path())
    .find(|p| {
      let name = p.file_name().unwrap().to_string_lossy();
      name.ends_with(".port") && !name.ends_with(".web.port")
    })
    .unwrap();
  fs::copy(live, &stale).unwrap();
  assert!(!f.run(&["stop"]).status.success());
  assert!(!f.run(&["status", "--json"]).status.success());
  assert!(running("blue.toml"));
  fs::remove_file(stale).unwrap();
  fs::remove_file(f.root.join("blue.toml")).unwrap();
  f.ok(&["-c", "blue.toml", "stop"]);
}
