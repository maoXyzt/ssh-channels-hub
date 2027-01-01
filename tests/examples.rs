use ssh_channels_hub::config::{AppConfig, ChannelMode, ChannelTypeParams::*};

#[test]
fn standalone_examples_resolve_with_fixture_hosts() {
  let mut files = std::collections::BTreeSet::new();
  for entry in std::fs::read_dir("examples").unwrap() {
    let path = entry.unwrap().path();
    if path.extension().is_none_or(|ext| ext != "toml") {
      continue;
    }
    files.insert(path.file_name().unwrap().to_str().unwrap().to_owned());
    let mut config = AppConfig::from_file(&path).unwrap_or_else(|err| panic!("{path:?}: {err}"));
    config.ssh_config = Some("tests/examples_ssh_config".into());
    config.validate_local_listeners().unwrap();
    let channels = config
      .build_channels()
      .unwrap_or_else(|err| panic!("{path:?}: {err}"));
    let types = channels
      .iter()
      .map(|channel| match channel.params {
        Stream { .. } => "stream",
        DirectTcpIp { .. } => "local",
        ForwardedTcpIp {
          mode: ChannelMode::HttpGateway,
          ..
        } => "gateway",
        ForwardedTcpIp {
          mode: ChannelMode::Tcp,
          ..
        } => "remote",
        ReverseProxy { mode, .. } => mode.label(),
        _ => panic!("unexpected fixed mode"),
      })
      .collect::<Vec<_>>();
    let expected = match path.file_stem().unwrap().to_str().unwrap() {
      "unix-sockets" => vec!["stream", "stream"],
      "reverse-http" => vec!["HTTP"],
      "reverse-mixed" => vec!["Mixed (SOCKS5/HTTP)"],
      "reverse-socks5" => vec!["SOCKS5"],
      "http-gateway" => vec!["gateway"],
      "remote-forward" | "forward-existing-proxy" | "https-passthrough" => vec!["remote"],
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
  assert!(!files.is_empty());
  for (index, prefix) in [
    ("examples/README.md", ""),
    ("examples/README-zh.md", ""),
    ("README.md", "examples/"),
    ("README-zh.md", "examples/"),
  ] {
    let contents = std::fs::read_to_string(index).unwrap();
    let linked = contents
      .split("](")
      .skip(1)
      .filter_map(|link| link.split_once(')'))
      .filter_map(|(target, _)| target.strip_prefix(prefix))
      .filter(|name| name.ends_with(".toml"))
      .map(str::to_owned)
      .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(linked, files, "Example links in {index}");
  }
}
