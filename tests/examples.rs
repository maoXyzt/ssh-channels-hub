use ssh_channels_hub::config::{AppConfig, ChannelTypeParams::*};

#[test]
fn standalone_examples_resolve_with_fixture_hosts() {
  let mut count = 0;
  for entry in std::fs::read_dir("examples").unwrap() {
    let path = entry.unwrap().path();
    if path.extension().is_none_or(|ext| ext != "toml") {
      continue;
    }
    count += 1;
    let mut config = AppConfig::from_file(&path).unwrap_or_else(|err| panic!("{path:?}: {err}"));
    config.ssh_config = Some("tests/examples_ssh_config".into());
    config.validate_local_listeners().unwrap();
    let channels = config
      .build_channels()
      .unwrap_or_else(|err| panic!("{path:?}: {err}"));
    let types = channels
      .iter()
      .map(|channel| match channel.params {
        DirectTcpIp { .. } => "local",
        ForwardedTcpIp { .. } => "remote",
        ReverseSocks5 { .. } => "socks5",
      })
      .collect::<Vec<_>>();
    let expected = match path.file_stem().unwrap().to_str().unwrap() {
      "reverse-socks5" => vec!["socks5"],
      "remote-forward" | "reverse-proxy" | "internal-service" => vec!["remote"],
      "multiple-channels" => vec!["local", "remote", "local"],
      "proxy-jump" => {
        assert_eq!(channels[0].proxy_jumps[0].alias, "bastion");
        vec!["local"]
      }
      "local-forward" | "lan-sharing" | "reconnection" => vec!["local"],
      _ => panic!("Missing expectations for {path:?}"),
    };
    assert_eq!(types, expected, "{path:?}");
  }
  assert_eq!(count, 9);
}
