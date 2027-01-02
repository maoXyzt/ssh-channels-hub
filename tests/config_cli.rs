use std::fs;
use std::process::{Command, Output};
use tempfile::TempDir;

fn setup() -> TempDir {
  let dir = tempfile::tempdir().unwrap();
  fs::write(
    dir.path().join("hosts"),
    "Host demo\n HostName localhost\n User user\n IdentityFile test_key\n",
  )
  .unwrap();
  dir
}

fn run(dir: &TempDir, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_ssh-channels-hub"))
    .current_dir(dir.path())
    .env("HOME", dir.path())
    .env("USERPROFILE", dir.path())
    .args(args)
    .output()
    .unwrap()
}

#[test]
fn strict_promotes_collected_warnings_without_printing_auth_values() {
  let dir = setup();
  let file = dir.path().join("config.toml");
  let clean = r#"
ssh_config = 'hosts'
[[channels]]
name='db'
hostname='demo'
local='5001'
remote='5432'
direction='local->remote'
[auth.demo]
password='do-not-display'
"#;
  fs::write(&file, clean).unwrap();
  let result = run(&dir, &["validate", "--strict"]);
  assert!(result.status.success(), "{result:?}");
  let suspect = format!(
    r#"channnels = []
{clean}
pasword = "do-not-display"
[web]
strcit=true
[reconnection]
max_retires=2
[auth.stale]
password="do-not-display"
[[channels]]
name=" db "
hostname="demo"
direction="local->remote"
local="5002"
remote="5432"
[[channels]]
name="  "
hostname="demo"
direction="local->remote"
local="5003"
remote="5432"
"#
  );
  fs::write(&file, suspect).unwrap();
  for strict in [false, true] {
    let args = if strict {
      &["validate", "--strict"][..]
    } else {
      &["validate"][..]
    };
    let result = run(&dir, args);
    assert_eq!(result.status.success(), !strict, "{result:?}");
    let text = format!(
      "{}{}",
      String::from_utf8_lossy(&result.stdout),
      String::from_utf8_lossy(&result.stderr)
    );
    for key in [
      "channnels",
      "web.strcit",
      "auth.demo.pasword",
      "reconnection.max_retires",
      "Duplicate channel name",
      "blank name",
      "Unused authentication override for \"stale\"",
    ] {
      assert!(text.contains(key), "missing {key} in {text}");
    }
    assert!(!text.contains("do-not-display"));
    assert!(!text.contains("override for \"demo\""));
  }
}

#[test]
fn generate_requires_explicit_overwrite_and_protects_input() {
  let dir = setup();
  let output = dir.path().join("config.toml");
  let hosts = dir.path().join("hosts");
  let original = fs::read(&hosts).unwrap();
  let mut args = vec!["generate", "--ssh-config", "hosts"];
  assert!(run(&dir, &args).status.success());
  fs::write(&output, "existing").unwrap();
  let denied = run(&dir, &args);
  assert!(!denied.status.success());
  assert!(String::from_utf8_lossy(&denied.stderr).contains("--force"));
  assert_eq!(fs::read(&output).unwrap(), b"existing");
  args.push("--force");
  let result = run(&dir, &args);
  assert!(result.status.success(), "{result:?}");
  assert!(fs::read_to_string(&output).unwrap().contains("demo-tunnel"));
  args.extend(["-o", "./hosts"]);
  assert!(!run(&dir, &args).status.success());
  assert_eq!(fs::read(&hosts).unwrap(), original);
  #[cfg(unix)]
  {
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&output, &link).unwrap();
    *args.last_mut().unwrap() = "link";
    assert!(!run(&dir, &args).status.success());
    assert!(link.is_symlink());
  }
}

#[test]
fn channel_errors_do_not_hide_warnings_or_each_other() {
  let dir = setup();
  fs::write(
    dir.path().join("config.toml"),
    r#"
[web]
enabld=false
[[channels]]
name="first"
hostname="demo"
direction="local->remote"
remote="80"
[[channels]]
name="second"
hostname="demo"
direction="local->remote"
remote="80"
"#,
  )
  .unwrap();
  let result = run(&dir, &["validate"]);
  assert!(!result.status.success());
  let text = String::from_utf8_lossy(&result.stdout);
  for key in ["web.enabld", "first", "second"] {
    assert!(text.contains(key), "{text}");
  }
}

#[test]
fn conflicting_reverse_paths_fail_even_without_strict() {
  let dir = setup();
  let channel = r#"
[[channels]]
name="db"
hostname="demo"
direction="remote->local"
local="5432"
remote="unix:/tmp/remote.sock"
"#;
  fs::write(
    dir.path().join("config.toml"),
    format!(
      "ssh_config='hosts'\n{channel}{}",
      channel.replace("db", "db2")
    ),
  )
  .unwrap();
  for args in [&["validate"][..], &["validate", "--strict"][..]] {
    let result = run(&dir, args);
    assert!(!result.status.success());
    assert!(
      String::from_utf8_lossy(&result.stderr).contains("remote Unix listener conflict"),
      "{result:?}"
    );
  }
}

#[test]
fn strict_includes_jump_preflight_warnings() {
  let dir = setup();
  fs::write(dir.path().join("jump_key"), "fixture").unwrap();
  fs::write(dir.path().join("hosts"),"Host demo\n HostName localhost\n User me\n ProxyJump hop\n IdentityFile test_key\nHost hop\n HostName sch-jump-test.invalid\n User me\n IdentityFile jump_key\n").unwrap();
  fs::write(
    dir.path().join("config.toml"),
    r#"
ssh_config='hosts'
[[channels]]
name="db"
hostname="demo"
direction="local->remote"
local="5001"
remote="5432"
"#,
  )
  .unwrap();
  let regular = run(&dir, &["validate"]);
  assert!(regular.status.success(), "{regular:?}");
  assert!(
    String::from_utf8_lossy(&regular.stdout).contains("known_hosts"),
    "{regular:?}"
  );
  let strict = run(&dir, &["validate", "--strict"]);
  assert!(!strict.status.success());
  assert!(
    String::from_utf8_lossy(&strict.stderr).contains("Strict validation"),
    "{strict:?}"
  );
}

#[test]
fn machine_reports_keep_stdout_parseable_and_secrets_private() {
  let dir = setup();
  let path = dir.path().join("config.toml");
  fs::write(&path, "ssh_config='hosts'\nchannels=[]\nextra=true").unwrap();
  for (args, success, field, value) in [
    (vec!["validate", "--json", "--debug"], true, "ok", true),
    (vec!["validate", "--json", "--strict"], false, "ok", false),
    (vec!["test", "--json"], true, "ok", true),
    (vec!["status", "--json"], true, "ready", false),
    (
      vec!["status", "--json", "--require-all"],
      false,
      "ready",
      false,
    ),
  ] {
    let output = run(&dir, &args);
    assert_eq!(output.status.success(), success, "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report[field], value);
  }
  assert!(!run(&dir, &["wait", "--timeout", "1"]).status.success());
  fs::write(&path, "[auth.demo]\npassword='secret-value' invalid").unwrap();
  for command in ["status", "validate", "test"] {
    let output = run(&dir, &[command, "--json"]);
    assert!(!output.status.success());
    serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap();
    assert!(!format!("{output:?}").contains("secret-value"));
  }
}

#[tokio::test]
async fn watch_prints_one_json_snapshot_per_line() {
  use tokio::io::{AsyncBufReadExt, BufReader};
  let dir = setup();
  fs::write(dir.path().join("config.toml"), "channels=[]").unwrap();
  let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_ssh-channels-hub"))
    .current_dir(dir.path())
    .args(["status", "--watch", "--json", "-n", "1"])
    .stdout(std::process::Stdio::piped())
    .kill_on_drop(true)
    .spawn()
    .unwrap();
  let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
  for _ in 0..2 {
    let line = tokio::time::timeout(std::time::Duration::from_secs(10), lines.next_line())
      .await
      .unwrap()
      .unwrap()
      .unwrap();
    let snapshot: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(snapshot["ready"], false);
    assert!(snapshot["error"].is_null());
  }
  child.kill().await.unwrap();
}

#[test]
fn doctor_checks_first_hop_binds_and_upstreams_without_sending_credentials() {
  use std::{io::Read, net::TcpListener, time::Duration};
  let dir = setup();
  let first = TcpListener::bind("127.0.0.1:0").unwrap();
  let target = TcpListener::bind("127.0.0.1:0").unwrap();
  let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
  fs::write(
    dir.path().join("hosts"),
    format!(
      "Host demo\n HostName 127.0.0.1\n Port {}\n User test\n",
      first.local_addr().unwrap().port()
    ),
  )
  .unwrap();
  let config = format!(
    r#"ssh_config="hosts"
[auth.demo]
password="never-print-this"
[[channels]]
name="local"
hostname="demo"
direction="local->remote"
local="0"
remote="80"
[[channels]]
name="reverse"
hostname="demo"
direction="remote->local"
remote="9101"
local="{}"
"#,
    target.local_addr().unwrap().port()
  );
  fs::write(dir.path().join("custom.toml"), &config).unwrap();
  let args = ["doctor", "--json", "-c", "custom.toml", "--timeout", "2"];
  let result = run(&dir, &args);
  assert!(result.status.success(), "{result:?}");
  let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
  assert_eq!(report["ok"], true);
  assert!(report.get("advice").is_none());
  assert_eq!(report["channels"][1]["checks"][2]["status"], "skip");
  assert_eq!(report["channels"][1]["checks"][3]["status"], "pass");
  for listener in [&first, &target] {
    listener.set_nonblocking(true).unwrap();
    let (mut stream, _) = listener.accept().unwrap();
    stream.set_nonblocking(false).unwrap();
    stream
      .set_read_timeout(Some(Duration::from_secs(2)))
      .unwrap();
    assert_eq!(stream.read(&mut [0; 1]).unwrap(), 0);
    assert_eq!(
      listener.accept().unwrap_err().kind(),
      std::io::ErrorKind::WouldBlock
    );
  }
  drop(target);
  fs::write(
    dir.path().join("custom.toml"),
    config.replace(
      "local=\"0\"",
      &format!("local=\"{}\"", occupied.local_addr().unwrap().port()),
    ),
  )
  .unwrap();
  let failed = run(&dir, &args);
  assert!(!failed.status.success());
  let report: serde_json::Value = serde_json::from_slice(&failed.stdout).unwrap();
  assert_eq!(report["channels"][0]["checks"][2]["status"], "fail");
  assert_eq!(report["channels"][1]["checks"][3]["status"], "fail");
  assert_eq!(report["advice"]["code"], "CHANNEL_CHECKS");
  assert_eq!(
    report["channels"][0]["checks"][2]["advice"]["code"],
    "PORT_IN_USE"
  );
  assert_eq!(
    report["channels"][1]["checks"][3]["advice"]["code"],
    "UPSTREAM_UNAVAILABLE"
  );
  let startup = run(&dir, &["start", "-c", "custom.toml"]);
  assert!(!startup.status.success());
  let details = format!("{startup:?}");
  assert!(
    details.contains("PORT_IN_USE")
      && details.contains(&format!("local ({})", occupied.local_addr().unwrap())),
    "{details}"
  );
  assert!(!details.contains("reverse ("));
  fs::write(
    dir.path().join("custom.toml"),
    config.replace("never-print-this", ""),
  )
  .unwrap();
  let empty = run(&dir, &args);
  let empty: serde_json::Value = serde_json::from_slice(&empty.stdout).unwrap();
  let advice = &empty["channels"][0]["checks"][0]["advice"];
  assert_eq!(advice["code"], "AUTH_MATERIAL");
  assert!(advice["hint"].as_str().unwrap().contains("password"));
  assert!(!format!("{failed:?}").contains("never-print-this"));
}

#[test]
fn doctor_redacts_invalid_config_and_reports_unreadable_keys() {
  let dir = setup();
  let path = dir.path().join("config.toml");
  for input in [
    "password = 'secret-marker",
    r#"ssh_config="hosts"
[[channels]]
name="broken"
hostname="demo"
direction="local->remote"
local="0"
remote="80"
[auth.demo]
passphrase="secret-marker"
"#,
  ] {
    fs::write(&path, input).unwrap();
    let result = run(&dir, &["doctor", "--json", "--timeout", "1"]);
    assert!(!result.status.success());
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["ok"], false);
    assert!(!format!("{result:?}").contains("secret-marker"));
    if input.starts_with("ssh_config") {
      assert_eq!(
        report["channels"][0]["checks"][0]["advice"]["code"],
        "AUTH_MATERIAL"
      );
    } else {
      assert_eq!(report["advice"]["code"], "CONFIG_INVALID");
      let status = run(&dir, &["status", "--json"]);
      assert!(!format!("{status:?}").contains("secret-marker"));
      let snapshot: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
      assert_eq!(snapshot["advice"]["code"], "CONFIG_INVALID");
    }
  }
}

#[test]
fn status_selects_named_details_and_keeps_json_errors_parseable() {
  let dir = setup();
  let config = r#"[[channels]]
name="db"
hostname="prod"
direction="local->remote"
local="5432"
remote="5432"
"#;
  let path = dir.path().join("config.toml");
  fs::write(
    &path,
    format!(
      "{config}{}",
      config.replace("db", "cache").replace("5432", "6379")
    ),
  )
  .unwrap();
  let compact = run(&dir, &["status"]);
  assert!(compact.status.success());
  let compact = String::from_utf8(compact.stdout).unwrap();
  assert!(compact.contains("SSH STATE") && compact.contains("cache"));
  let details = run(&dir, &["status", "db"]);
  assert!(details.status.success());
  let details = String::from_utf8(details.stdout).unwrap();
  assert!(details.contains("SSH host prod") && !details.contains("cache"));
  for (args, count, ok) in [
    (vec!["status", "--failed", "--json"], 0, true),
    (vec!["status", "db", "--json"], 1, true),
    (vec!["status", "missing", "--json"], 0, false),
    (
      vec!["status", "--failed", "--require-all", "--json"],
      0,
      false,
    ),
  ] {
    let output = run(&dir, &args);
    assert_eq!(output.status.success(), ok);
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["channels"].as_array().unwrap().len(), count);
    assert_eq!(v["ready"], false);
  }
  fs::write(&path, format!("{config}{config}")).unwrap();
  let duplicate = run(&dir, &["status", "db", "--json"]);
  assert!(!duplicate.status.success());
  assert!(
    String::from_utf8(duplicate.stdout)
      .unwrap()
      .contains("ambiguous channel name")
  );
}

fn wizard(dir: &TempDir, input: &str) -> Output {
  use std::{io::Write, process::Stdio};
  let mut child = Command::new(env!("CARGO_BIN_EXE_schub"))
    .current_dir(dir.path())
    .args(["-c", "new.toml", "init", "--ssh-config", "hosts"])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
  if !input.is_empty() {
    child
      .stdin
      .take()
      .unwrap()
      .write_all(input.as_bytes())
      .unwrap();
  }
  child.wait_with_output().unwrap()
}

#[test]
fn init_checks_ports_and_round_trips_multiple_modes() {
  let dir = setup();
  let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
  let result = wizard(
    &dir,
    &format!(
      "1\ndb\n1\n{}\n0\nuser:secret-marker@example.org:22\n5432\ny\n1\ndb\nweb\n2\n8080\n3000\ny\n1\ntls\n3\n9000\nhttps://localhost:443\ny\n1\nproxy\n4\n0.0.0.0:1080\n1080\nn\nn\n",
      busy.local_addr().unwrap().port()
    ),
  );
  assert!(result.status.success(), "{result:?}");
  assert!(String::from_utf8_lossy(&result.stdout).contains("Cannot bind"));
  let path = dir.path().join("new.toml");
  let contents = fs::read_to_string(&path).unwrap();
  let config: toml::Value = toml::from_str(&contents).unwrap();
  let rows = config["channels"].as_array().unwrap();
  assert_eq!(rows.len(), 4);
  assert!(!contents.contains("secret-marker"));
  assert_eq!(rows[3]["remote"].as_str(), Some("127.0.0.1:1080"));
  assert!(
    run(&dir, &["-c", "absent.toml", "validate", "new.toml"])
      .status
      .success()
  );
  assert_eq!(rows[0]["local"].as_str(), Some("127.0.0.1:0"));
  assert_eq!(rows[1]["name"].as_str(), Some("web"));
  assert_eq!(rows[2]["mode"].as_str(), Some("http-gateway"));
  assert!(rows[3].get("local").is_none());
  let validation = run(&dir, &["validate", "-c", "new.toml"]);
  assert!(validation.status.success(), "{validation:?}");
  assert!(!wizard(&dir, "").status.success());
  assert_eq!(fs::read_to_string(path).unwrap(), contents);
}

#[test]
fn init_cancels_before_save_and_skips_start_for_password_auth() {
  let dir = setup();
  let path = dir.path().join("new.toml");
  assert!(!wizard(&dir, "1\ndb\n").status.success());
  assert!(!path.exists());
  fs::write(
    dir.path().join("hosts"),
    "Host demo\n HostName localhost\n User user\n",
  )
  .unwrap();
  let result = wizard(&dir, "1\ndb\n1\n0\n5432\nn\n");
  assert!(result.status.success(), "{result:?}");
  assert!(!fs::read_to_string(path).unwrap().contains("password"));
  assert!(!String::from_utf8_lossy(&result.stdout).contains("Start the daemon"));
}

#[cfg(unix)]
#[test]
fn init_reprompts_for_occupied_socket() {
  let dir = setup();
  let path = dir.path().join("occupied");
  fs::write(&path, "unchanged").unwrap();
  let result = wizard(
    &dir,
    &format!("1\ndb\n1\nunix:{}\n0\n5432\nn\nn\n", path.display()),
  );
  assert!(result.status.success(), "{result:?}");
  assert_eq!(fs::read_to_string(path).unwrap(), "unchanged");
  assert!(
    !fs::read_to_string(dir.path().join("new.toml"))
      .unwrap()
      .contains("occupied")
  );
}

#[test]
fn channel_edits_preserve_unrelated_settings_and_list_offline() {
  let dir = setup();
  let path = dir.path().join("custom.toml");
  let original =
    "# keep this\nssh_config = 'hosts'\n[auth.demo]\npassword = 'never-list' # keep too\n";
  fs::write(&path, original).unwrap();
  let cmd = |args: &[&str]| run(&dir, &[&["-c", "custom.toml"][..], args].concat());
  for (name, direction, spec) in [
    ("db", "-L", "0:localhost:5432"),
    ("web", "-R", "[::1]:8080:[::1]:3000"),
  ] {
    let out = cmd(&["add", name, "--host", "demo", direction, spec]);
    assert!(out.status.success(), "{out:?}");
  }
  fs::remove_file(dir.path().join("hosts")).unwrap();
  let output = cmd(&["list", "--json"]);
  assert!(output.status.success(), "{output:?}");
  assert!(!format!("{output:?}").contains("never-list"));
  let rows: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
  assert_eq!(rows[0]["remote"], "localhost:5432");
  assert_eq!(rows[1]["remote"], "[::1]:8080");
  assert_eq!(rows[1]["local"], "[::1]:3000");
  for name in ["db", "web"] {
    let result = cmd(&["remove", name]);
    assert!(result.status.success(), "{result:?}");
    assert!(fs::read_to_string(&path).unwrap().starts_with(original));
  }
  assert_eq!(
    String::from_utf8(cmd(&["list", "--json"]).stdout)
      .unwrap()
      .trim(),
    "[]"
  );
}

#[test]
fn failed_edits_leave_original_intact() {
  let dir = setup();
  let path = dir.path().join("config.toml");
  let channel = "[[channels]]\nname='db'\nhostname='demo'\ndirection='local->remote'\nlocal='1234'\nremote='80'\n";
  let original = format!("ssh_config='hosts'\n{channel}");
  fs::write(&path, &original).unwrap();
  for args in [
    &["remove", "missing"][..],
    &["add", "db", "--host", "demo", "-L", "0:localhost:80"],
    &["add", "new", "--host", "demo", "-L", "1234:localhost:80"],
    &["add", "new", "--host", "missing", "-R", "0:localhost:80"],
    &["add", "new", "--host", "demo", "-R", "0:localhost:0"],
    &["add", "new", "--host", "demo", "-R", "[broken:80"],
    &["add", "new", "--host", "demo", "-L", "0:x:1", "-R", "0:y:2"],
  ] {
    let result = run(&dir, args);
    assert!(!result.status.success(), "{args:?} {result:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
  }
  fs::write(
    &path,
    format!(
      "{original}{}",
      channel.replace("'db'", "' db '").replace("1234", "2345")
    ),
  )
  .unwrap();
  assert!(run(&dir, &["remove", "db"]).status.success());
  assert!(fs::read_to_string(&path).unwrap().contains("' db '"));
  let ambiguous = format!("{original}{channel}");
  fs::write(&path, &ambiguous).unwrap();
  assert!(!run(&dir, &["remove", "db"]).status.success());
  assert_eq!(fs::read_to_string(&path).unwrap(), ambiguous);
  fs::write(&path, "password='secret-marker").unwrap();
  let result = run(&dir, &["list", "--json"]);
  assert!(!result.status.success());
  assert!(!format!("{result:?}").contains("secret-marker"));
}

#[cfg(unix)]
#[test]
fn channel_edits_refuse_links_and_locked_files() {
  let dir = setup();
  let path = dir.path().join("config.toml");
  let text = "ssh_config='hosts'\n";
  fs::write(&path, text).unwrap();
  let link = dir.path().join("link");
  std::os::unix::fs::symlink(&path, &link).unwrap();
  let add = |p: &str| {
    run(
      &dir,
      &[
        "-c",
        p,
        "add",
        "db",
        "--host",
        "demo",
        "-L",
        "0:localhost:5432",
      ],
    )
  };
  assert!(!add("link").status.success());
  let hard = dir.path().join("hard");
  fs::hard_link(&path, &hard).unwrap();
  assert!(!add("hard").status.success());
  fs::remove_file(hard).unwrap();
  use std::os::unix::fs::PermissionsExt;
  fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
  assert!(!add("config.toml").status.success());
  fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
  let file = fs::File::open(&path).unwrap();
  file.try_lock().unwrap();
  assert!(!add("config.toml").status.success());
  assert_eq!(fs::read_to_string(path).unwrap(), text);
}

#[test]
fn remove_preserves_example_guidance_and_unrelated_tables() {
  let dir = setup();
  let path = dir.path().join("config.toml");
  let original = include_str!("../config.example.toml");
  fs::write(&path, original).unwrap();
  let out = run(&dir, &["remove", "db-tunnel"]);
  assert!(out.status.success(), "{out:?}");
  let edited = fs::read_to_string(&path).unwrap();
  assert!(edited.starts_with(original.split_once("[[channels]]").unwrap().0));
  assert!(edited.contains("web-tunnel"));
  assert!(!edited.contains("name      = \"db-tunnel\""));
  let gateway = "[[channels]]\nname='a'\nhostname='demo'\nmode='http-gateway'\nlocal='https://localhost'\nremote='8080'\ndirection='remote->local'\n[channels.gateway_timeouts]\nconnect_secs=5\n";
  let keep = "[web]\nport=8081\n";
  fs::write(&path, format!("{gateway}{keep}")).unwrap();
  let out = run(&dir, &["remove", "a"]);
  assert!(out.status.success(), "{out:?}");
  assert_eq!(fs::read_to_string(path).unwrap(), keep);
}

#[test]
fn terminal_fields_stay_on_one_line_and_json_preserves_data() {
  let dir = setup();
  fs::write(
    dir.path().join("config.toml"),
    r#"[[channels]]
name="db\r\nname"
hostname="demo\r\n\u001b[2J"
direction="local->remote"
local="0"
remote="db\nextra:3306"
"#,
  )
  .unwrap();
  for args in [
    &["list"][..],
    &["status"],
    &["status", "--verbose"],
    &["status", "db\r\nname"],
  ] {
    let output = run(&dir, args);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("demo���[2J"), "{text}");
    assert!(
      text.contains("db��name") && text.contains("db�extra:3306"),
      "{text}"
    );
    assert!(
      !text.contains("demo\r\n\x1b") && !text.contains("db\r\nname"),
      "{text}"
    );
  }
  let missing = run(&dir, &["status", "not\nhere"]);
  assert!(!missing.status.success());
  assert!(String::from_utf8_lossy(&missing.stdout).contains("not�here"));
  for command in ["list", "status"] {
    let output = run(&dir, &[command, "--json"]);
    assert!(output.status.success(), "{output:?}");
    let data: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let row = if command == "list" {
      &data[0]
    } else {
      &data["channels"][0]
    };
    assert_eq!(row["name"], "db\r\nname");
    assert_eq!(row["hostname"], "demo\r\n\x1b[2J");
    assert_eq!(row["remote"], "db\nextra:3306");
  }
}

#[test]
fn add_and_toml_share_short_forwarding_forms() {
  let dir = setup();
  fs::write(
    dir.path().join("config.toml"),
    "ssh_config='hosts'\n[[channels]]\nname='db'\nhost='demo'\nL='auto:5432'\n",
  )
  .unwrap();
  for (name, flag, spec) in [("other", "-L", "auto:5432"), ("web", "-R", "8080")] {
    let output = run(&dir, &["add", name, "--host", "demo", flag, spec]);
    assert!(output.status.success(), "{output:?}");
  }
  let data: serde_json::Value =
    serde_json::from_slice(&run(&dir, &["list", "--json"]).stdout).unwrap();
  for key in ["local", "remote", "direction"] {
    assert_eq!(data[0][key], data[1][key]);
  }
  assert_eq!(data[2]["remote"], "127.0.0.1:8080");
  assert_eq!(data[2]["local"], data[2]["remote"]);
}

#[test]
fn validate_collects_gateway_errors_for_both_forms() {
  let dir = setup();
  fs::write(
    dir.path().join("config.toml"),
    r#"
[[channels]]
name="short"
host="demo"
mode="http-gateway"
R="0.0.0.0:8080:api.test:443"
[[channels]]
name="long"
hostname="demo"
mode="http-gateway"
direction="remote->local"
local="api.test:443"
remote="0.0.0.0:8081"
"#,
  )
  .unwrap();
  let result = run(&dir, &["validate", "--json"]);
  assert!(!result.status.success());
  let data: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
  for name in ["short", "long"] {
    assert!(
      data["errors"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e.as_str())
        .any(|e| e.contains(name) && e.contains("loopback")),
      "{data}"
    );
  }
}

#[test]
fn grouped_expand_is_offline_redacted_and_round_trips() {
  let dir = setup();
  let path = dir.path().join("config.toml");
  let src = r#"ssh_config="absent"
[auth.prod]
password="do-not-print"
passphrase="do-not-print"
[web]
enabled=false
[reconnection]
max_retries=7
[[channels]]
name="legacy"
host="prod"
L=3000
[hosts.prod]
z = { L="auto:5432" }
a = { mixed=1080 }
[hosts."stage.example".gateway]
mode="http-gateway"
local="https://upstream"
remote=8080
[hosts."stage.example".gateway.gateway_timeouts]
connect_secs=5
"#;
  fs::write(&path, src).unwrap();
  let output = run(&dir, &["config", "expand"]);
  assert!(output.status.success(), "{output:?}");
  let text = String::from_utf8(output.stdout).unwrap();
  assert!(!text.contains("do-not-print") && !text.contains("[auth") && !text.contains("[hosts"));
  let expanded: toml::Value = toml::from_str(&text).unwrap();
  assert_eq!(
    expanded["channels"][1]["local"].as_str(),
    Some("127.0.0.1:0")
  );
  let json = run(&dir, &["config", "expand", "--json"]);
  assert!(json.status.success() && !format!("{json:?}").contains("do-not-print"));
  let data: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
  assert!(data.get("auth").is_none());
  assert_eq!(data["reconnection"]["max_retries"], 7);
  assert_eq!(data["web"]["enabled"], false);
  assert_eq!(data["channels"][3]["gateway_timeouts"]["connect_secs"], 5);
  assert_eq!(data["channels"][3]["hostname"], "stage.example");
  let names = data["channels"]
    .as_array()
    .unwrap()
    .iter()
    .map(|c| c["name"].as_str().unwrap())
    .collect::<Vec<_>>();
  assert_eq!(names, ["legacy", "z", "a", "gateway"]);
  assert_eq!(fs::read_to_string(&path).unwrap(), src);
  fs::write(&path, text).unwrap();
  assert_eq!(
    run(&dir, &["config", "expand", "--json"]).stdout,
    json.stdout
  );
}

#[test]
fn grouped_edits_preserve_comments_and_quoted_keys() {
  let dir = setup();
  let path = dir.path().join("config.toml");
  for group in [
    "[hosts.demo]\n'web.v1' = { R = '8080:3000' }",
    "[hosts.demo.'web.v1']\nR='8080:3000'",
  ] {
    let source = format!(
      "ssh_config='hosts'\n# keep guide\n{group}\n# keep credentials\n[auth.demo]\npassword='test-marker'\n"
    );
    fs::write(&path, &source).unwrap();
    for args in [
      &["add", "db.v2", "--host", "demo", "-L", "auto:5432"][..],
      &["remove", "web.v1"],
      &["validate"],
    ] {
      let result = run(&dir, args);
      assert!(result.status.success(), "{result:?}");
    }
    let content = fs::read_to_string(&path).unwrap();
    assert!(
      content.contains("# keep guide")
        && content.contains("# keep credentials")
        && content.contains("password='test-marker'"),
      "{content}"
    );
    let config: toml::Value = toml::from_str(&content).unwrap();
    assert_eq!(
      config["hosts"]["demo"]["db.v2"]["L"].as_str(),
      Some("auto:5432")
    );
    assert!(config["hosts"]["demo"].get("web.v1").is_none());
    assert!(run(&dir, &["remove", "db.v2"]).status.success());
    let result = run(&dir, &["add", "again", "--host", "demo", "-L", "5432"]);
    assert!(result.status.success(), "{result:?}");
    let roundtrip: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
      roundtrip["hosts"]["demo"]["again"]["L"].as_str(),
      Some("5432")
    );
  }
}

#[test]
fn empty_hosts_table_enforces_grouped_names_before_edits() {
  let dir = setup();
  let file = dir.path().join("config.toml");
  let classic = "ssh_config='hosts'\n[[channels]]\nname='db'\nhost='demo'\nL=5432\n[[channels]]\nname='db'\nhost='demo'\nL=5433\nenabled=false\n";
  fs::write(&file, classic).unwrap();
  assert!(run(&dir, &["validate"]).status.success());
  assert!(!run(&dir, &["validate", "--strict"]).status.success());
  let grouped = format!("{classic}[hosts]\n");
  fs::write(&file, &grouped).unwrap();
  for args in [
    &["validate"][..],
    &["config", "expand"],
    &["add", "web", "--host", "demo", "-L", "8080"],
  ] {
    assert!(!run(&dir, args).status.success());
    assert_eq!(fs::read_to_string(&file).unwrap(), grouped);
  }
}

#[test]
fn groups_reject_duplicate_or_overridden_identity() {
  let dir = setup();
  for input in [
    "[hosts.a]\nx={L=22}\n[hosts.b]\nx={R=23}",
    "[[channels]]\nname='x'\nhost='a'\nL=22\n[hosts.a]\nx={R=23}",
    "[hosts.a]\nx={name='other',L=22}",
    "[hosts.a]\nx={hostname='other',L=22}",
    "[hosts.a]\nx={host='other',L=22}",
    "[hosts.a]\nx={R=80, extra=3}",
  ] {
    fs::write(dir.path().join("config.toml"), input).unwrap();
    assert!(
      !run(&dir, &["config", "expand"]).status.success(),
      "{input}"
    );
  }
}

#[test]
fn unsupported_group_edits_and_invalid_expansion_leave_secrets_private() {
  let dir = setup();
  let path = dir.path().join("config.toml");
  let source = "ssh_config='hosts'\nhosts = { demo = { db = { L = 22 } } }\n";
  fs::write(&path, source).unwrap();
  for args in [
    &["remove", "db"][..],
    &["add", "web", "--host", "demo", "-R", "8080"],
  ] {
    let result = run(&dir, args);
    assert!(!result.status.success(), "{result:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
  }
  fs::write(&path, "[auth.demo]\npassword='secret-marker").unwrap();
  for args in [&["config", "expand"][..], &["config", "expand", "--json"]] {
    let result = run(&dir, args);
    assert!(!result.status.success() && result.stdout.is_empty());
    assert!(!format!("{result:?}").contains("secret-marker"));
  }
}

#[test]
fn toggle_channels_preserves_style_and_displays_disabled_state() {
  let dir = setup();
  let path = dir.path().join("config.toml");
  for entry in [
    "[[channels]]\nname='web'\nhost='demo'\nR='8080:3000'",
    "[hosts.demo]\nweb = { R = '8080:3000' }",
    "[hosts.demo.web]\nR='8080:3000'",
  ] {
    fs::write(
      &path,
      format!("ssh_config='hosts'\n# keep this\n{entry} # retain\n"),
    )
    .unwrap();
    for state in ["disable", "enable"] {
      let result = run(&dir, &[state, "web"]);
      assert!(result.status.success(), "{result:?}");
      let text = fs::read_to_string(&path).unwrap();
      assert!(
        text.contains("# keep this") && text.contains("# retain") && text.contains("'8080:3000'"),
        "{text}"
      );
      assert!(run(&dir, &[state, "web"]).status.success());
      assert_eq!(fs::read_to_string(&path).unwrap(), text);
      let active = state == "enable";
      let list = run(&dir, &["list", "--all"]);
      assert!(String::from_utf8_lossy(&list.stdout).contains(if active {
        "\tenabled"
      } else {
        "\tdisabled"
      }));
      for args in [
        &["list", "--all", "--json"][..],
        &["config", "expand", "--json"],
      ] {
        let result = run(&dir, args);
        let data: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        let row = if args[0] == "list" {
          &data[0]
        } else {
          &data["channels"][0]
        };
        assert_eq!(row["enabled"], active);
      }
      for cmd in ["list", "status", "validate"] {
        let out = run(&dir, &[cmd, "--json"]);
        assert!(out.status.success(), "{out:?}");
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let rows = if cmd == "list" {
          &json
        } else {
          &json["channels"]
        };
        assert_eq!(
          rows.as_array().unwrap().len(),
          usize::from(active),
          "{json}"
        );
      }
    }
  }
}

#[test]
fn disabled_channels_skip_ssh_and_listener_checks_but_reserve_names() {
  let dir = setup();
  let path = dir.path().join("config.toml");
  let src = r#"ssh_config="hosts"
[web]
port=9100
strict=true
[hosts.missing]
unresolved={L=9100,enabled=false}
[hosts.demo]
inactive={L=8888,enabled=false}
active={L=8888}
"#;
  fs::write(&path, src).unwrap();
  let out = run(&dir, &["validate", "--strict", "--json"]);
  assert!(out.status.success(), "{out:?}");
  for args in [
    &["enable", "inactive"][..],
    &["enable", "unresolved"],
    &["disable", "unknown"],
    &["add", "inactive", "--host", "demo", "-L", "8080"],
  ] {
    let out = run(&dir, args);
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), src);
  }
  let out = run(&dir, &["doctor", "--json", "--timeout", "1"]);
  let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
  assert_eq!(data["channels"].as_array().unwrap().len(), 1);
  assert_eq!(data["channels"][0]["name"], "active");
  fs::write(
    &path,
    "ssh_config='absent'\n[hosts.demo]\nweb={L=80,enabled=false}",
  )
  .unwrap();
  assert!(run(&dir, &["validate"]).status.success());
  assert!(!run(&dir, &["enable", "web"]).status.success());
  assert!(run(&dir, &["remove", "web"]).status.success());
}

#[test]
fn fully_disabled_skips_ipc_and_enable_checks_all_definitions() {
  let dir = setup();
  let path = dir.path().join("config.toml");
  let src = "ssh_config='hosts'\n[hosts.demo]\nweb={L=8080,enabled=false}\n";
  fs::write(&path, src).unwrap();
  fs::write(dir.path().join("ssh-channels-hub.port"), "invalid").unwrap();
  for cmd in ["doctor", "test"] {
    let out = run(&dir, &[cmd, "--json"]);
    assert!(out.status.success(), "{out:?}");
    assert!(
      String::from_utf8_lossy(&out.stdout).contains("No enabled channels"),
      "{out:?}"
    );
  }
  let bad = format!("{src}broken={{direction='local->remote',remote=80,enabled=false}}");
  fs::write(&path, &bad).unwrap();
  assert!(!run(&dir, &["enable", "web"]).status.success());
  assert_eq!(fs::read_to_string(path).unwrap(), bad);
}

#[test]
fn relay_edits_and_expansion_keep_the_destination_off_the_local_host() {
  let dir = setup();
  let path = dir.path().join("config.toml");
  fs::write(
    dir.path().join("hosts"),
    "Host demo\n HostName b\n User alice\nHost other\n HostName c\n User bob\n",
  )
  .unwrap();
  for style in ["", "[hosts.demo]", "[hosts.demo.existing]\nL=1234"] {
    let src = format!(
      "ssh_config='hosts'\n[auth.demo]\npassword='one'\n[auth.other]\npassword='secret'\n{style}\n"
    );
    fs::write(&path, &src).unwrap();
    for (flag, alias) in [("-L", "other"), ("-R", "missing")] {
      let out = run(
        &dir,
        &[
          "add",
          "db",
          "--host",
          "demo",
          flag,
          "5432",
          "--via-ssh",
          alias,
        ],
      );
      assert!(!out.status.success(), "{out:?}");
      assert_eq!(fs::read_to_string(&path).unwrap(), src);
    }
    let out = run(
      &dir,
      &[
        "add",
        "db",
        "--host",
        "demo",
        "-R",
        "auto:[::1]:5432",
        "--via-ssh",
        "other",
      ],
    );
    assert!(out.status.success(), "{out:?}");
    let out = run(&dir, &["validate", "--strict"]);
    assert!(out.status.success(), "{out:?}");
    let out = run(&dir, &["config", "expand"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(!text.contains("secret"));
    let expanded: toml::Value = toml::from_str(&text).unwrap();
    let db = expanded["channels"]
      .as_array()
      .unwrap()
      .iter()
      .find(|v| v["name"].as_str() == Some("db"))
      .unwrap();
    assert_eq!(db["target"].as_str(), Some("[::1]:5432"));
    assert_eq!(db["via_ssh"].as_str(), Some("other"));
    assert!(db.get("local").is_none());
    assert!(toml::from_str::<ssh_channels_hub::config::AppConfig>(&text).is_ok());
    for cmd in ["disable", "enable", "remove"] {
      let out = run(&dir, &[cmd, "db"]);
      assert!(out.status.success(), "{out:?}");
    }
  }
}

#[test]
fn relay_requires_reverse_tcp_and_a_distinct_target_field() {
  let dir = setup();
  let path = dir.path().join("config.toml");
  for bad in [
    "L=80,via_ssh='c'",
    "R=80,via_ssh=''",
    "R=80,via_ssh='c',mode='http-gateway'",
    "mixed=1080,via_ssh='c'",
    "R=80,via_ssh='c',target=80",
    "direction='remote->local',remote=80,target=80",
    "direction='remote->local',remote=80,via_ssh='c',local=80",
    "direction='remote->local',remote=80,via_ssh='c',target='unix:/tmp/socket'",
  ] {
    fs::write(&path, format!("[hosts.demo]\nx={{ {bad} }}")).unwrap();
    assert!(!run(&dir, &["config", "expand"]).status.success(), "{bad}");
  }
  fs::write(
    &path,
    "[hosts.demo]\nx={R=80,via_ssh='missing',enabled=false}",
  )
  .unwrap();
  assert!(run(&dir, &["validate"]).status.success());
}
