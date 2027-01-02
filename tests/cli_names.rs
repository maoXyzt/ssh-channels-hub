use std::process::Command;

#[test]
fn both_entry_points_offer_help_and_completions_without_configuration() {
  let dir = tempfile::tempdir().unwrap();
  for (name, bin) in [
    ("schub", env!("CARGO_BIN_EXE_schub")),
    ("ssh-channels-hub", env!("CARGO_BIN_EXE_ssh-channels-hub")),
  ] {
    let run = |args: &[&str]| {
      let result = Command::new(bin)
        .current_dir(dir.path())
        .args(args)
        .output()
        .unwrap();
      assert!(result.status.success(), "{result:?}");
      String::from_utf8(result.stdout).unwrap()
    };
    assert!(run(&["--help"]).contains(&format!("Usage: {name} ")));
    assert!(run(&["--version"]).contains(env!("CARGO_PKG_VERSION")));
    for (shell, registration) in [
      ("bash", format!("-o default {name}\n")),
      ("zsh", format!("#compdef {name}\n")),
      ("fish", format!("complete -c {name} ")),
      (
        "powershell",
        format!("Register-ArgumentCompleter -Native -CommandName '{name}' "),
      ),
    ] {
      let script = run(&["completions", shell]);
      assert!(
        script.contains(&registration) && script.contains("doctor"),
        "{name} {shell}"
      );
    }
    let invalid = Command::new(bin)
      .current_dir(dir.path())
      .args(["completions", "invalid"])
      .output()
      .unwrap();
    assert!(!invalid.status.success());
    assert!(invalid.stdout.is_empty());
  }
  assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}
