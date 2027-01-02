use clap::{Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

/// SSH Channels Hub — manage SSH port-forwarding tunnels with auto-reconnect.
///
/// Workflow:
///   1. `generate` — scaffold a config.toml from ~/.ssh/config
///   2. edit config.toml — uncomment channels, fill in ports
///   3. `validate` — sanity-check the config against ~/.ssh/config
///   4. `start -D` — run as a background daemon
///   5. `status` / `test` — inspect the live state
///
/// Configuration lookup (when `-c` is not given):
///   ./config.toml        →  $XDG_CONFIG_HOME/ssh-channels-hub/config.toml
#[derive(Parser)]
#[command(name = "ssh-channels-hub")]
#[command(version)]
#[command(
  about = "Manage SSH port-forwarding tunnels with auto-reconnect",
  long_about = None,
  after_help = "Quick start
  schub hosts
  schub init
  schub validate
  schub doctor
  schub start -D
  schub status

Use -c FILE to select a configuration. Both schub and ssh-channels-hub accept the same commands.",

)]
#[command(propagate_version = true)]
#[command(arg_required_else_help = true)]
pub struct Cli {
  #[command(subcommand)]
  pub command: Commands,

  /// Path to config.toml (default: ./config.toml or platform config dir).
  #[arg(short, long, global = true, value_name = "FILE")]
  pub config: Option<PathBuf>,

  /// Enable debug-level logging (overrides RUST_LOG=info).
  #[arg(short, long, global = true)]
  pub debug: bool,

  /// Disable ANSI colors in output (also honors NO_COLOR env var).
  #[arg(long, global = true)]
  pub no_color: bool,
}

#[derive(Subcommand)]
pub enum Commands {
  /// Write a shell completion script for the invoked command name.
  Completions {
    #[arg(value_enum)]
    shell: clap_complete::Shell,
  },

  /// Start the service (foreground, or detached with -D).
  #[command(long_about = "\
Bring up every channel defined in config.toml.

By default runs in the foreground until Ctrl+C; pass -D to detach.
While running, `status` / `stop` / `restart` connect over a local
IPC socket recorded next to config.toml.")]
  Start {
    /// Detach as a background daemon (writes PID/port file next to config).
    #[arg(short = 'D', long)]
    daemon: bool,
  },

  /// Print the current local or remote TCP listener port of a connected channel.
  Port { name: String },

  /// Stop the running service (signals the daemon via IPC).
  Stop,

  /// Stop the running service, then start it again in daemon mode.
  Restart,

  /// Show whether the service is running, plus configured channels.
  #[command(long_about = "\
Connects to the running daemon over IPC to report live state, with
per-channel health (Connected / Reconnecting / Failed / Stopped).

When no daemon is running, falls back to printing the channels
declared in config.toml so you can still see the intended setup.

With --watch, re-renders periodically until interrupted (Ctrl+C);
useful for monitoring a fragile link.")]
  Status {
    #[command(flatten)]
    view: StatusView,
    /// Re-render every <interval> seconds until Ctrl+C.
    #[arg(short = 'w', long)]
    watch: bool,
    /// Watch refresh interval in seconds (minimum 1, only used with --watch).
    #[arg(short = 'n', long, default_value_t = 2, value_name = "SECONDS")]
    interval: u64,
    /// Emit one JSON object per snapshot.
    #[arg(long)]
    json: bool,
    /// Fail unless the service is running and every channel is connected.
    #[arg(long, conflicts_with = "watch")]
    require_all: bool,
  },

  /// Wait until all channels (or one named channel) are connected.
  Wait {
    /// Maximum wait in seconds.
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..))]
    timeout: u32,
    /// Only require this channel to be connected.
    #[arg(long)]
    channel: Option<String>,
  },

  /// Check configuration, local credentials, first-hop TCP, listeners and local upstreams.
  /// Sends no SSH credentials or HTTP requests. See docs/workflow.md for probe scope.
  Doctor {
    /// Emit a single JSON report.
    #[arg(long)]
    json: bool,
    /// Maximum seconds per network probe.
    #[arg(long,default_value_t=5,value_parser=clap::value_parser!(u32).range(1..))]
    timeout: u32,
  },

  /// Validate config.toml — resolves each channel against ~/.ssh/config.
  #[command(long_about = "\
Parses config.toml and resolves every `[[channels]]` entry against
~/.ssh/config. Catches missing host aliases, missing HostName/User,
unparseable ports, and hosts that need a password but have no
[auth.<alias>] block.")]
  Validate {
    /// Fail on configuration or jump-host preflight warnings.
    #[arg(long)]
    strict: bool,
    /// Emit a JSON validation report.
    #[arg(long)]
    json: bool,

    /// config.toml to validate (overrides -c).
    #[arg(id = "validation_path", value_name = "CONFIG")]
    config: Option<PathBuf>,
  },

  /// Inspect the configuration offline.
  Config {
    #[command(subcommand)]
    command: ConfigCommand,
  },

  /// Enable a channel in the configuration for the next start.
  Enable { name: String },

  /// Disable a channel in the configuration for the next start.
  Disable { name: String },

  /// List enabled channels without contacting the daemon.
  List {
    /// Include disabled channels and show their state.
    #[arg(long)]
    all: bool,
    #[arg(long)]
    json: bool,
  },

  /// Append a fixed forward to an existing configuration.
  Add {
    name: String,
    /// SSH Host alias.
    #[arg(long)]
    host: String,
    /// Local listener and remote destination.
    #[arg(
      short = 'L',
      value_name = "PORT|PORT:PORT|[BIND:]PORT:HOST:PORT",
      required_unless_present = "reverse",
      conflicts_with = "reverse"
    )]
    local: Option<String>,
    /// Remote listener and local destination.
    #[arg(
      short = 'R',
      value_name = "PORT|PORT:PORT|[BIND:]PORT:HOST:PORT",
      required_unless_present = "local"
    )]
    reverse: Option<String>,
    /// Open the -R destination through this second SSH Host alias.
    #[arg(long, requires = "reverse")]
    via_ssh: Option<String>,
  },

  /// Remove one uniquely named channel from the configuration.
  Remove { name: String },

  /// Create a new configuration interactively, without overwriting files.
  Init {
    /// SSH config to read (defaults to ~/.ssh/config).
    #[arg(long)]
    ssh_config: Option<PathBuf>,
  },

  /// Scaffold a config.toml from your SSH config (~/.ssh/config).
  #[command(long_about = "\
Reads ~/.ssh/config and writes a config.toml with one commented-out
`[[channels]]` template per Host alias, plus stub [auth.<alias>]
blocks for hosts that have no IdentityFile. Use --force to replace an existing
regular output file. The input SSH configuration is protected.")]
  Generate {
    /// SSH config to read (default: ~/.ssh/config).
    #[arg(short, long, value_name = "FILE")]
    ssh_config: Option<PathBuf>,

    /// Replace an existing regular output file.
    #[arg(long)]
    force: bool,

    /// Output path (default: ./config.toml).
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,
  },

  /// List SSH config Host aliases and whether this tool can use them.
  #[command(long_about = "\
Scans SSH config and reports each `Host <alias>` block as supported or
unsupported for ssh-channels-hub. Use this before writing channels to find
missing HostName/User fields, unsupported ProxyJump forms, and hosts that
will need a password in config.toml.")]
  Hosts {
    /// SSH config to read (default: ~/.ssh/config).
    #[arg(short, long, value_name = "FILE")]
    ssh_config: Option<PathBuf>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = HostOutputFormat::Table)]
    format: HostOutputFormat,
  },

  /// Check live channel setup and probe local listeners without sending data.
  #[command(long_about = "\
Check each configured channel against live IPC status. Local TCP and Unix
listeners receive a connection without payload. Reverse forwards report
registration only. Use an application client to verify end-to-end traffic.")]
  Test {
    /// Emit a JSON listener check report.
    #[arg(long)]
    json: bool,
  },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum HostOutputFormat {
  Table,
  Json,
}

#[derive(Default, clap::Args)]
pub struct StatusView {
  /// Show details for one uniquely named channel.
  #[arg(value_name = "NAME", conflicts_with = "failed")]
  pub name: Option<String>,
  /// Include session, traffic, recent events and failure details.
  #[arg(short = 'v', long, conflicts_with = "json")]
  pub verbose: bool,
  /// Show failed or reconnecting channels and degraded gateways.
  #[arg(long)]
  pub failed: bool,
}

#[derive(Subcommand)]
pub enum ConfigCommand {
  /// Print explicit configuration without authentication overrides.
  Expand {
    /// Print JSON instead of TOML.
    #[arg(long)]
    json: bool,
  },
}
