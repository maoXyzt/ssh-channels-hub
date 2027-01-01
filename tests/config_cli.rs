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
