use ssh_channels_hub::config::{
  AppConfig, ChannelConfig, ChannelMode, ChannelTypeParams::*, Direction,
};

fn resolve_example(config: &mut AppConfig) -> ssh_channels_hub::error::Result<Vec<ChannelConfig>> {
  config.ssh_config = Some("tests/examples_ssh_config".into());
  config.validate_local_listeners()?;
  config.build_channels()
}

#[test]
fn standalone_examples_resolve_with_fixture_hosts() {
  let mut files = std::collections::BTreeSet::new();
  for entry in std::fs::read_dir("examples").unwrap() {
    let path = entry.unwrap().path();
    if path.extension().is_none_or(|ext| ext != "toml") {
      continue;
    }
    files.insert(path.file_name().unwrap().to_str().unwrap().to_owned());
    #[cfg(not(unix))]
    if path.ends_with("unix-local.toml") {
      let error = AppConfig::from_file(&path).unwrap_err();
      assert!(
        error
          .to_string()
          .contains("local Unix sockets require Unix")
      );
      continue;
    }
    let mut config = AppConfig::from_file(&path).unwrap_or_else(|err| panic!("{path:?}: {err}"));
    let channels = resolve_example(&mut config).unwrap_or_else(|err| panic!("{path:?}: {err}"));
    let types = channels
      .iter()
      .map(|channel| match channel.params {
        Stream {
          direction,
          ref local,
          ref remote,
        } => match (direction, local.unix_path(), remote.unix_path()) {
          (Direction::LocalToRemote, None, Some(_)) => "tcp-to-socket",
          (Direction::RemoteToLocal, None, Some(_)) => "reverse-socket",
          (Direction::LocalToRemote, Some(_), None) => "socket-to-tcp",
          (Direction::LocalToRemote, Some(_), Some(_)) => "socket-to-socket",
          _ => panic!("Unexpected socket endpoints in {path:?}"),
        },
        Relay { .. } => "relay",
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
      "unix-sockets" => vec!["tcp-to-socket", "reverse-socket"],
      "unix-local" => vec!["socket-to-tcp", "socket-to-socket"],
      "reverse-http" => vec!["HTTP"],
      "reverse-mixed" => vec!["Mixed (SOCKS5/HTTP)"],
      "reverse-socks5" => vec!["SOCKS5"],
      "http-gateway" => vec!["gateway"],
      "remote-forward" | "forward-existing-proxy" | "https-passthrough" => vec!["remote"],
      "ssh-relay" => vec!["relay"],
      "grouped" => vec!["local"],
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

#[test]
fn annotated_config_resolves_with_fixture_hosts() {
  let mut config = AppConfig::from_file("config.example.toml").unwrap();
  let channels = resolve_example(&mut config).unwrap();
  assert_eq!(channels.len(), 2);
  for channel in channels {
    assert!(
      matches!(channel.params, DirectTcpIp { listen_host, .. } if listen_host == "127.0.0.1")
    );
  }
}

#[test]
fn guide_toml_blocks_parse_and_resolve() {
  for path in [
    "README.md",
    "README-zh.md",
    "docs/workflow.md",
    "docs/HowToUse.md",
    "docs/configuration.md",
    "docs/testing.md",
  ] {
    let contents = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    let mut channel_blocks = 0;
    for (offset, _) in contents.match_indices("```toml\n") {
      let line = contents[..offset].lines().count() + 1;
      let (toml, _) = contents[offset + "```toml\n".len()..]
        .split_once("\n```")
        .unwrap_or_else(|| panic!("{path}:{line}: unclosed TOML block"));
      let mut config: AppConfig =
        toml::from_str(toml).unwrap_or_else(|error| panic!("{path}:{line}: {error}"));
      if config.channels.is_empty() {
        continue;
      }
      channel_blocks += 1;
      let resolved = resolve_example(&mut config);
      #[cfg(not(unix))]
      if config
        .channels
        .iter()
        .any(|ch| ch.local.as_ref().is_some_and(|e| e.unix_path().is_some()))
      {
        assert!(
          resolved
            .unwrap_err()
            .to_string()
            .contains("local Unix sockets require Unix")
        );
        continue;
      }
      resolved.unwrap_or_else(|error| panic!("{path}:{line}: {error}"));
    }
    assert!(channel_blocks > 0, "No channel examples in {path}");
  }
}

#[test]
fn standalone_guide_commands_match_the_cli() {
  use clap::{Parser, error::ErrorKind};
  use ssh_channels_hub::cli::Cli;

  for path in [
    "README.md",
    "README-zh.md",
    "examples/README.md",
    "examples/README-zh.md",
    "docs/workflow.md",
    "docs/HowToUse.md",
    "docs/configuration.md",
    "docs/testing.md",
    "docs/troubleshooting.md",
  ] {
    let contents = std::fs::read_to_string(path).unwrap();
    // The standalone hub commands use literal arguments without shell quoting.
    for (index, line) in contents.lines().enumerate() {
      if !line.starts_with("ssh-channels-hub ") && !line.starts_with("schub ") {
        continue;
      }
      let command = line.split(['#', '|']).next().unwrap();
      if let Err(error) = Cli::try_parse_from(command.split_whitespace()) {
        assert_eq!(
          error.kind(),
          ErrorKind::DisplayHelp,
          "{path}:{}: {error}",
          index + 1
        );
      }
    }
  }
}
