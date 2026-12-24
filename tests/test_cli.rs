use std::{fs, process::Command};

#[test]
fn test_validates_channels_before_skipping_remote_listeners() {
  let path = std::env::temp_dir().join(format!("sch-test-cli-{}.toml", std::process::id()));
  for (direction, mode, expected) in [
    ("local->remote", "tcp", Some("requires remote->local")),
    ("remote->local", "http-gateway", Some("incompatible")),
    ("remote->local", "tcp", None),
  ] {
    fs::write(
      &path,
      format!(
        r#"
ssh_config = "does-not-exist"
[[channels]]
name = "proxy"
hostname = "fixture"
direction = "{direction}"
mode = "{mode}"
local = "socks5"
remote = "1080"
"#
      ),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ssh-channels-hub"))
      .args(["test", "-c"])
      .arg(&path)
      .output()
      .unwrap();
    fs::remove_file(&path).unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if let Some(message) = expected {
      assert!(!output.status.success(), "{stdout}");
      assert!(
        stderr.contains("proxy") && stderr.contains(message),
        "{stderr}"
      );
      assert!(!stdout.contains("skipped"));
    } else {
      assert!(output.status.success(), "{stderr}");
      assert!(stdout.contains("skipped"));
    }
  }
}
