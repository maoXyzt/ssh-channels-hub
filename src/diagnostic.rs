//! Stable diagnostics shared by CLI text and JSON. Keep credentials out of suggestions.
use std::fmt;

pub(crate) const GUIDE: &str =
  "https://github.com/maoXyzt/ssh-channels-hub/blob/main/docs/troubleshooting.md#diagnostic-codes";

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub(crate) struct Advice {
  pub code: &'static str,
  pub field: &'static str,
  pub hint: &'static str,
}

impl Advice {
  const fn new(code: &'static str, field: &'static str, hint: &'static str) -> Self {
    Self { code, field, hint }
  }
}

impl fmt::Display for Advice {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "[{}] {} — {}", self.code, self.field, self.hint)
  }
}

pub(crate) const CONFIG: Advice = Advice::new(
  "CONFIG_INVALID",
  "config",
  "Check the file path, TOML and SSH aliases with schub validate -c FILE.",
);
pub(crate) const AUTH: Advice = Advice::new(
  "AUTH_MATERIAL",
  "auth / IdentityFile",
  "Ensure auth.<alias>.password is nonempty for password login. For key login check that each key is readable and decodes with its passphrase. Jump keys must be unencrypted.",
);
pub(crate) const FIRST_HOP: Advice = Advice::new(
  "SSH_UNREACHABLE",
  "hostname / ProxyJump",
  "Check HostName, Port and firewall rules on the first SSH hop.",
);
pub(crate) const PORT_BUSY: Advice = Advice::new(
  "PORT_IN_USE",
  "local",
  "Choose a free port or use local = \"127.0.0.1:0\" and query schub port NAME after startup.",
);
pub(crate) const BIND: Advice = Advice::new(
  "LISTENER_BIND",
  "local",
  "Verify the bind address and permissions. For a Unix socket use an unused path in a private directory (0700).",
);
pub(crate) const LIVE: Advice = Advice::new(
  "LISTENER_UNAVAILABLE",
  "channels",
  "Run schub status --verbose and compare the listener with the running configuration.",
);
pub(crate) const UPSTREAM: Advice = Advice::new(
  "UPSTREAM_UNAVAILABLE",
  "local",
  "Verify the destination from the daemon host. For HTTPS check the hostname and system trust store.",
);
pub(crate) const TIMEOUT: Advice = Advice::new(
  "PROBE_TIMEOUT",
  "--timeout",
  "Check network latency and retry with schub doctor --timeout 10.",
);
pub(crate) const IPC: Advice = Advice::new(
  "SERVICE_STATUS",
  "-c FILE",
  "Check the selected instance with schub status -c FILE and verify its IPC metadata.",
);
pub(crate) const CHECKS: Advice = Advice::new(
  "CHANNEL_CHECKS",
  "channels",
  "Inspect failed checks by channel. Repeat the same -c FILE for every command.",
);
pub(crate) const TEST: Advice = Advice::new(
  "TEST_FAILED",
  "channels",
  "Check that the daemon is running with the same configuration and run schub doctor.",
);
pub(crate) const SELECTION: Advice = Advice::new(
  "CHANNEL_SELECTION",
  "name",
  "Run schub status and select an exact, unique channel name.",
);
