// Integration tests for AppConfig::build_channels: resolve `[[channels]]`
// against ~/.ssh/config and apply [auth.<alias>] overrides.

use ssh_channels_hub::config::{
  AppConfig, AuthConfig, ChannelMode, ChannelTypeParams, ConnectionConfig, Direction,
};
use std::path::PathBuf;

/// SSH config fixture shared by these tests:
///   myserver  -> example.com:22, user myuser, IdentityFile ~/.ssh/id_rsa
///   myserver2 -> example2.com:2222, user user2, NO IdentityFile
///   myserver3 -> example3.com:22, user admin, IdentityFile ~/.ssh/id_ed25519
fn test_ssh_config_path() -> PathBuf {
  PathBuf::from("tests/test_ssh_config")
}

fn parse(toml: &str) -> AppConfig {
  let mut config: AppConfig = toml::from_str(toml).expect("parse TOML");
  // Point at the test fixture rather than the user's real ~/.ssh/config.
  config.ssh_config = Some(test_ssh_config_path());
  config
}

// --- SSH-config integration ---

#[test]
fn channel_uses_identity_file_from_ssh_config() {
  let config = parse(
    r#"
[[channels]]
name = "rsa-tunnel"
hostname = "myserver"
direction = "local->remote"
local = "8080"
remote = "80"
"#,
  );

  let channels = config.build_channels().expect("build_channels");
  assert_eq!(channels.len(), 1);

  let ch = &channels[0];
  assert_eq!(ch.host, "example.com");
  assert_eq!(ch.port, 22);
  assert_eq!(ch.username, "myuser");
  match &ch.auth {
    AuthConfig::Key {
      key_path,
      passphrase,
    } => {
      assert!(key_path.to_string_lossy().ends_with("id_rsa"));
      assert!(passphrase.is_none());
    }
    AuthConfig::Password { .. } => panic!("expected key auth from SSH config IdentityFile"),
  }
}

#[test]
fn auth_override_password_wins_over_identity_file() {
  let config = parse(
    r#"
[[channels]]
name = "pw-tunnel"
hostname = "myserver"
direction = "local->remote"
local = "8080"
remote = "80"

[auth.myserver]
password = "secret"
"#,
  );

  let channels = config.build_channels().expect("build_channels");
  match &channels[0].auth {
    AuthConfig::Password { password } => assert_eq!(password, "secret"),
    _ => panic!("password override should take precedence over SSH config IdentityFile"),
  }
}

#[test]
fn auth_override_passphrase_attaches_to_ssh_config_key() {
  let config = parse(
    r#"
[[channels]]
name = "ed25519-tunnel"
hostname = "myserver3"
direction = "local->remote"
local = "9090"
remote = "90"

[auth.myserver3]
passphrase = "open-sesame"
"#,
  );

  let channels = config.build_channels().expect("build_channels");
  match &channels[0].auth {
    AuthConfig::Key {
      key_path,
      passphrase,
    } => {
      assert!(key_path.to_string_lossy().ends_with("id_ed25519"));
      assert_eq!(passphrase.as_deref(), Some("open-sesame"));
    }
    _ => panic!("expected key auth with passphrase override"),
  }
}

#[test]
fn password_required_when_ssh_config_has_no_identity_file() {
  // myserver2 has no IdentityFile and no [auth.myserver2] override → must error.
  let config = parse(
    r#"
[[channels]]
name = "broken"
hostname = "myserver2"
direction = "local->remote"
local = "8080"
remote = "80"
"#,
  );

  let err = config
    .build_channels()
    .expect_err("build should fail without IdentityFile or password override");
  let msg = err.to_string();
  assert!(
    msg.contains("myserver2"),
    "error should name the offending alias, got: {msg}"
  );
}

#[test]
fn password_override_satisfies_host_without_identity_file() {
  let config = parse(
    r#"
[[channels]]
name = "pw-only"
hostname = "myserver2"
direction = "local->remote"
local = "8080"
remote = "80"

[auth.myserver2]
password = "pw"
"#,
  );

  let channels = config.build_channels().expect("build_channels");
  assert_eq!(channels[0].host, "example2.com");
  assert_eq!(channels[0].port, 2222); // Non-default port from SSH config
  match &channels[0].auth {
    AuthConfig::Password { password } => assert_eq!(password, "pw"),
    _ => panic!("expected password auth from override"),
  }
}

#[test]
fn unknown_host_alias_is_rejected() {
  let config = parse(
    r#"
[[channels]]
name = "ghost"
hostname = "does-not-exist"
direction = "local->remote"
local = "8080"
remote = "80"
"#,
  );

  let err = config
    .build_channels()
    .expect_err("unknown alias must fail");
  let msg = err.to_string();
  assert!(
    msg.contains("does-not-exist"),
    "error should name the missing alias, got: {msg}"
  );
}

#[test]
fn multiple_channels_can_share_one_alias() {
  let config = parse(
    r#"
[[channels]]
name = "web"
hostname = "myserver"
direction = "local->remote"
local = "8080"
remote = "80"

[[channels]]
name = "db"
hostname = "myserver"
direction = "local->remote"
local = "3306"
remote = "3306"
"#,
  );

  let channels = config.build_channels().expect("build_channels");
  assert_eq!(channels.len(), 2);
  assert_eq!(channels[0].host, channels[1].host);
  assert_eq!(channels[0].username, channels[1].username);
}

// --- Direction / Endpoint coverage ---

#[test]
fn direction_local_to_remote_maps_to_direct_tcpip() {
  let config = parse(
    r#"
[[channels]]
name = "db"
hostname = "myserver"
direction = "local->remote"
local = "127.0.0.1:3306"
remote = "10.0.0.5:5432"
"#,
  );

  let channels = config.build_channels().expect("build_channels");
  match &channels[0].params {
    ChannelTypeParams::DirectTcpIp {
      listen_host,
      local_port,
      dest_host,
      dest_port,
    } => {
      assert_eq!(listen_host, "127.0.0.1");
      assert_eq!(*local_port, 3306);
      assert_eq!(dest_host, "10.0.0.5");
      assert_eq!(*dest_port, 5432);
    }
    other => panic!("expected DirectTcpIp, got {:?}", other),
  }
}

#[test]
fn direction_remote_to_local_maps_to_forwarded_tcpip() {
  let config = parse(
    r#"
[[channels]]
name = "expose"
hostname = "myserver"
direction = "remote->local"
remote = "0.0.0.0:8022"
local = "127.0.0.1:80"
"#,
  );

  let channels = config.build_channels().expect("build_channels");
  match &channels[0].params {
    ChannelTypeParams::ForwardedTcpIp {
      remote_bind_host,
      remote_bind_port,
      local_connect_host,
      local_connect_port,
      ..
    } => {
      assert_eq!(remote_bind_host, "0.0.0.0");
      assert_eq!(*remote_bind_port, 8022);
      assert_eq!(local_connect_host, "127.0.0.1");
      assert_eq!(*local_connect_port, 80);
    }
    other => panic!("expected ForwardedTcpIp, got {:?}", other),
  }
}

#[test]
fn remote_to_local_accepts_an_https_url_destination() {
  let config = parse(
    r#"
[[channels]]
name = "internal-api"
hostname = "myserver"
direction = "remote->local"
remote = "18443"
local = "https://api.internal.example/v1"
"#,
  );

  let channels = config.build_channels().expect("build_channels");
  match &channels[0].params {
    ChannelTypeParams::ForwardedTcpIp {
      local_connect_host,
      local_connect_port,
      ..
    } => {
      assert_eq!(local_connect_host, "api.internal.example");
      assert_eq!(*local_connect_port, 443);
    }
    other => panic!("expected ForwardedTcpIp, got {:?}", other),
  }
}

#[test]
fn endpoint_defaults_to_loopback_when_port_only() {
  let config = parse(
    r#"
[[channels]]
name = "db"
hostname = "myserver"
direction = "local->remote"
local = "3306"
remote = "3306"
"#,
  );

  let channels = config.build_channels().expect("build_channels");
  match &channels[0].params {
    ChannelTypeParams::DirectTcpIp {
      listen_host,
      dest_host,
      ..
    } => {
      assert_eq!(listen_host, "127.0.0.1");
      assert_eq!(dest_host, "127.0.0.1");
    }
    _ => panic!("expected DirectTcpIp"),
  }
}

#[test]
fn endpoint_accepts_explicit_host_to_listen_on_all_interfaces() {
  let config = parse(
    r#"
[[channels]]
name = "shared-db"
hostname = "myserver"
direction = "local->remote"
local = "0.0.0.0:3306"
remote = "3306"
"#,
  );

  let channels = config.build_channels().expect("build_channels");
  match &channels[0].params {
    ChannelTypeParams::DirectTcpIp { listen_host, .. } => {
      assert_eq!(listen_host, "0.0.0.0");
    }
    _ => panic!("expected DirectTcpIp"),
  }
}

#[test]
fn local_listen_bind_only_reported_for_local_to_remote() {
  let l2r: ConnectionConfig = toml::from_str(
    r#"
name = "out"
hostname = "myserver"
direction = "local->remote"
local = "0.0.0.0:3306"
remote = "3306"
"#,
  )
  .unwrap();
  assert_eq!(l2r.local_listen_bind(), Some(("0.0.0.0".to_string(), 3306)));
  assert_eq!(l2r.direction, Direction::LocalToRemote);

  let r2l: ConnectionConfig = toml::from_str(
    r#"
name = "in"
hostname = "myserver"
direction = "remote->local"
remote = "8022"
local = "80"
"#,
  )
  .unwrap();
  assert_eq!(r2l.local_listen_bind(), None);
  assert_eq!(r2l.direction, Direction::RemoteToLocal);
}

#[test]
fn unknown_direction_is_rejected_with_clear_error() {
  let err = toml::from_str::<AppConfig>(
    r#"
[[channels]]
name = "bad"
hostname = "myserver"
direction = "outbound"
local = "80"
remote = "80"
"#,
  )
  .expect_err("invalid direction must fail at deserialization");
  let msg = err.to_string();
  assert!(
    msg.contains("local->remote") && msg.contains("remote->local"),
    "error should mention valid choices, got: {msg}"
  );
}

#[test]
fn unknown_fields_are_rejected() {
  let err = toml::from_str::<AppConfig>(
    r#"
[[channels]]
name = "bogus"
hostname = "myserver"
direction = "local->remote"
local = "8080"
remote = "80"
extra_field = "nope"
"#,
  )
  .expect_err("unknown fields must be rejected via deny_unknown_fields");
  assert!(err.to_string().contains("extra_field"));
}

#[test]
fn missing_direction_is_rejected() {
  let err = toml::from_str::<AppConfig>(
    r#"
[[channels]]
name = "no-direction"
hostname = "myserver"
local = "80"
remote = "80"
"#,
  )
  .expect_err("missing `direction` must be rejected");
  let msg = err.to_string();
  assert!(
    msg.contains("direction"),
    "error should name the missing field, got: {msg}"
  );
}

#[test]
fn missing_local_or_remote_is_rejected() {
  let err = toml::from_str::<AppConfig>(
    r#"
[[channels]]
name = "incomplete"
hostname = "myserver"
direction = "local->remote"
local = "80"
"#,
  )
  .expect_err("missing `remote` must be rejected");
  assert!(err.to_string().contains("missing field `remote`"));

  let err = parse(
    r#"
[[channels]]
name = "incomplete"
hostname = "myserver"
direction = "local->remote"
remote = "80"
"#,
  )
  .build_channels()
  .expect_err("missing `local` must be rejected");
  assert!(err.to_string().contains("TCP requires local"));
}

#[test]
fn bad_endpoint_format_is_rejected_with_useful_message() {
  let err = toml::from_str::<AppConfig>(
    r#"
[[channels]]
name = "bad-port"
hostname = "myserver"
direction = "local->remote"
local = "127.0.0.1:not-a-port"
remote = "80"
"#,
  )
  .expect_err("bad port must be rejected");
  let msg = err.to_string();
  assert!(
    msg.contains("port") || msg.contains("bad port"),
    "error should mention the port problem, got: {msg}"
  );
}

#[test]
fn ipv6_bracketed_endpoint_works() {
  let config = parse(
    r#"
[[channels]]
name = "v6"
hostname = "myserver"
direction = "local->remote"
local = "[::1]:3306"
remote = "127.0.0.1:3306"
"#,
  );

  let channels = config.build_channels().expect("build_channels");
  match &channels[0].params {
    ChannelTypeParams::DirectTcpIp { listen_host, .. } => assert_eq!(listen_host, "::1"),
    _ => panic!("expected DirectTcpIp"),
  }
}

#[test]
fn dynamic_proxies_require_reverse_direction_and_no_local_address() {
  let base = r#"
[[channels]]
name = "proxy"
hostname = "myserver"
direction = "remote->local"
remote = "1080"
"#;
  assert!(toml::from_str::<AppConfig>(&format!("{base}local = \"socks5\"")).is_err());
  for (name, expected) in [
    ("socks5", ChannelMode::Socks5),
    ("http", ChannelMode::Http),
    ("mixed", ChannelMode::Mixed),
  ] {
    let source = format!("{base}mode = {name:?}\n");
    let mut config = parse(&source);
    assert_eq!(config.channels[0].local_listen_bind(), None);
    let encoded = toml::to_string(&config.channels[0]).unwrap();
    assert!(encoded.contains(&format!("mode = {name:?}")));
    assert!(!encoded.contains("local ="));
    assert!(matches!(config.build_channels().unwrap()[0].params,
      ChannelTypeParams::ReverseProxy {remote_bind_port:1080,mode,..} if mode == expected));
    config.channels[0].direction = Direction::LocalToRemote;
    assert!(
      config
        .build_channels()
        .unwrap_err()
        .to_string()
        .contains("requires remote->local")
    );
    let fixed = parse(&format!("{source}local = \"8080\""));
    assert!(
      fixed
        .build_channels()
        .unwrap_err()
        .to_string()
        .contains("omit local")
    );
  }
}

#[test]
fn http_gateway_maps_to_a_reverse_forward() {
  let config = parse(
    r#"
[[channels]]
name = "llm-gateway"
hostname = "myserver"
direction = "remote->local"
remote = "5443"
local = "https://gateway.internal"
mode = "http-gateway"
"#,
  );

  let channels = config.build_channels().expect("build HTTP gateway channel");
  match &channels[0].params {
    ChannelTypeParams::ForwardedTcpIp {
      remote_bind_host,
      remote_bind_port,
      local_connect_host,
      local_connect_port,
      mode,
    } => {
      assert_eq!(remote_bind_host, "127.0.0.1");
      assert_eq!(*remote_bind_port, 5443);
      assert_eq!(local_connect_host, "gateway.internal");
      assert_eq!(*local_connect_port, 443);
      assert_eq!(*mode, ChannelMode::HttpGateway);
    }
    other => panic!("expected ForwardedTcpIp, got {other:?}"),
  }
}

#[test]
fn channel_mode_defaults_to_tcp() {
  let config = parse(
    r#"
[[channels]]
name = "plain"
hostname = "myserver"
direction = "remote->local"
remote = "5443"
local = "https://gateway.internal"
"#,
  );

  let channels = config.build_channels().expect("build TCP channel");
  match &channels[0].params {
    ChannelTypeParams::ForwardedTcpIp { mode, .. } => assert_eq!(*mode, ChannelMode::Tcp),
    other => panic!("expected ForwardedTcpIp, got {other:?}"),
  }
}

#[test]
fn http_gateway_rejects_unsafe_or_ambiguous_configuration() {
  let cases = [
    (
      "local->remote",
      "5443",
      "https://gateway.internal",
      "direction",
    ),
    ("remote->local", "5443", "http://gateway.internal", "HTTPS"),
    (
      "remote->local",
      "0.0.0.0:5443",
      "https://gateway.internal",
      "loopback",
    ),
  ];

  for (direction, remote, local, expected_error) in cases {
    let config = parse(&format!(
      r#"
[[channels]]
name = "invalid-gateway"
hostname = "myserver"
direction = "{direction}"
remote = "{remote}"
local = "{local}"
mode = "http-gateway"
"#
    ));
    let error = config.build_channels().unwrap_err().to_string();
    assert!(
      error.contains(expected_error),
      "expected '{expected_error}' in: {error}"
    );
  }
}

#[test]
fn http_gateway_accepts_tls_host_and_port() {
  let config = parse(
    r#"
[[channels]]
name = "prefect"
hostname = "myserver"
direction = "remote->local"
remote = "5443"
local = "prefect.mmdl.zoedev.top:443"
mode = "http-gateway"
"#,
  );
  assert!(config.build_channels().is_ok());
}

#[test]
fn http_gateway_accepts_bare_port_as_loopback_tls() {
  let config = parse(
    r#"
[[channels]]
name = "loopback-tls"
hostname = "myserver"
direction = "remote->local"
remote = "5443"
local = "8443"
mode = "http-gateway"
"#,
  );
  let Some(local) = &config.channels[0].local else {
    panic!("expected TCP endpoint")
  };
  assert_eq!(local.host, "127.0.0.1");
  assert_eq!(local.port, 8443);
  assert!(local.scheme.is_none());
  assert!(config.build_channels().is_ok());
}

#[test]
fn short_forms_normalize_to_explicit_channels() {
  for (fields, dir, mode, local, remote) in [
    (
      "L=5432",
      Direction::LocalToRemote,
      ChannelMode::Tcp,
      "127.0.0.1:5432",
      "127.0.0.1:5432",
    ),
    (
      "R='8080:3000'",
      Direction::RemoteToLocal,
      ChannelMode::Tcp,
      "127.0.0.1:3000",
      "127.0.0.1:8080",
    ),
    (
      "L='auto:db:3306'",
      Direction::LocalToRemote,
      ChannelMode::Tcp,
      "127.0.0.1:0",
      "db:3306",
    ),
    (
      "R='[::1]:auto:[::1]:80'",
      Direction::RemoteToLocal,
      ChannelMode::Tcp,
      "[::1]:80",
      "[::1]:0",
    ),
    (
      "R='8443:443'\nmode='http-gateway'",
      Direction::RemoteToLocal,
      ChannelMode::HttpGateway,
      "127.0.0.1:443",
      "127.0.0.1:8443",
    ),
    (
      "local='auto'\nremote=22\ndirection='local->remote'",
      Direction::LocalToRemote,
      ChannelMode::Tcp,
      "127.0.0.1:0",
      "127.0.0.1:22",
    ),
    (
      "mode='http-gateway'\nremote=8080\nlocal='https://api.test'",
      Direction::RemoteToLocal,
      ChannelMode::HttpGateway,
      "api.test:443",
      "127.0.0.1:8080",
    ),
  ] {
    let config = parse(&format!(
      "[[channels]]\nname='db'\nhost='myserver'\n{fields}"
    ));
    config.build_channels().unwrap();
    let c = &config.channels[0];
    assert_eq!(c.direction, dir);
    assert_eq!(c.mode, mode);
    assert_eq!(c.local.as_ref().unwrap().to_string(), local);
    assert_eq!(c.remote.to_string(), remote);
    let expanded = toml::to_string(c).unwrap();
    assert!(expanded.contains("hostname =") && expanded.contains("direction ="));
    assert_eq!(
      toml::to_string(&toml::from_str::<ConnectionConfig>(&expanded).unwrap()).unwrap(),
      expanded
    );
  }
  for (key, mode) in [
    ("http", ChannelMode::Http),
    ("mixed", ChannelMode::Mixed),
    ("socks5", ChannelMode::Socks5),
  ] {
    let config = parse(&format!(
      "[[channels]]\nname='proxy'\nhost='myserver'\n{key}=1080"
    ));
    let c = &config.channels[0];
    assert_eq!(c.mode, mode);
    assert_eq!(c.remote.to_string(), "127.0.0.1:1080");
    assert_eq!(c.direction, Direction::RemoteToLocal);
    assert!(c.local.is_none());
    config.build_channels().unwrap();
    let inferred = parse(&format!(
      "[[channels]]\nname='p'\nhost='myserver'\nmode='{key}'\nremote='auto'"
    ));
    assert_eq!(inferred.channels[0].direction, Direction::RemoteToLocal);
    assert_eq!(inferred.channels[0].remote.port, 0);
    inferred.build_channels().unwrap();
  }
}

#[test]
fn invalid_or_conflicting_shortcuts_are_rejected() {
  for fields in [
    "L=0",
    "direction='local->remote'\nlocal=1234\nremote='127.0.0.1:0'",
    "direction='remote->local'\nlocal='0'\nremote=1234",
    "direction='local->remote'\nlocal=1234\nremote=0",
    "L=-1",
    "L=65536",
    "L=1.5",
    "L='8080:auto'",
    "L='auto'",
    "L='auto:0'",
    "R='bad:port'",
    "L=1\nR=2",
    "L=1\nlocal=2",
    "R=1\ndirection='remote->local'",
    "R=1\nmode='http'",
    "L=1\nhostname='other'",
    "mixed=1\nhttp=2",
    "socks5='0.0.0.0:1080'",
    "http=80\nmode='http'",
    "R=80\nmixed=80",
    "direction='remote->local'\nlocal='auto'\nremote=80",
    "local=22\nremote=80",
  ] {
    assert!(
      toml::from_str::<AppConfig>(&format!(
        "[[channels]]\nname='db'\nhost='myserver'\n{fields}"
      ))
      .is_err(),
      "{fields}"
    );
  }
}
