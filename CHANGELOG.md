# Changelog

## [Unreleased]

### Upgrade notes

For reverse TCP relays, use `web = { R = "18080:8080", via_ssh = "other-server" }`
under `[hosts.my-server]`. Both aliases must be available to the hub. Existing
configurations keep their behavior. Rust callers constructing `ConnectionConfig`
should set `via_ssh` and `target` to `None` for ordinary channels. Set `relay` to
`None` in ordinary `ChannelStatus` literals and handle the new `Relay` and
`RelayExit` variants of `ChannelTypeParams` and the `via_ssh` field on `Commands::Add`.

## [0.13.0] - 2027-01-02

### Upgrade notes

Use port zero only on the listening side. Quoted TCP destinations with port
zero now fail validation. Set the actual destination port before upgrading.
Unix socket destinations are unaffected.

Existing `[[channels]]` definitions default to enabled. Use `schub list --all`
to include disabled entries. Run `schub config expand` to inspect explicit
fields offline. Its output omits authentication overrides, so keep your original
configuration. A `[hosts]` table, even an empty one, requires globally unique channel names.
With only `[[channels]]`, use `schub validate --strict` to catch duplicate names.

Rust callers constructing `ConnectionConfig` must set `enabled: true` to retain
existing behavior. Exhaustive matches on `cli::Commands` should handle `Config`,
`Enable`, `Disable` and the new `all` field on `List`.

### Bug Fixes

- Avoid IPC listener collisions and enforce unique names with empty hosts (#65)

### Features

- Normalize port, forwarding and proxy shortcuts in channel configs (#62)
- Group channels by SSH host and expand configurations offline (#63)
- Enable and disable configured channels without deleting them (#64)

## [0.12.0] - 2027-01-02

### Upgrade notes

Existing v0.11.0 configurations and the full command name continue to work.
The new short command is `schub`. The earlier name `sch` appeared only during
development. The package name remains `ssh-channels-hub`.
For one-off use run `uvx --from ssh-channels-hub schub --help`.

Human-readable `status` is compact by default. Use `status --verbose` for
session details and `status --json` for automation. Failed checks can include
an `advice` object. Match its `code` instead of parsing the hint text.

Rust callers matching `cli::Commands` should handle `Completions`, `Init`,
`List`, `Add` and `Remove`, and the new `view: StatusView` field of `Status`.

### Bug Fixes

- Preserve listener conflicts and keep channel output on one line (#61)

### Documentation

- Guide users through setup, channel editing and diagnostics (#60)

### Features

- Ship sch and generate shell completions for both CLI names (#55)
- Add compact status and channel filters and rename the shortcut to schub (#56)
- Add actionable diagnostics for channel and service failures (#57)
- Guide first-time users through schub init (#58)
- List and edit configured channels from schub (#59)

## [0.11.0] - 2027-01-02

### Upgrade notes

Existing v0.10.0 TOML configurations work unchanged. Restart the daemon
with the new binary to collect gateway statistics.

Rust callers using struct literals should add `gateway_timeouts: None` to
`ConnectionConfig`, `gateway_timeouts: Default::default()` to `ChannelConfig`
and `gateway: None` to `ChannelActivity`. Exhaustive matches on `cli::Commands`
must handle `Doctor { json, timeout }`.

### Diagnose a configuration

```sh
ssh-channels-hub doctor -c config.toml --json --timeout 5
```

Run this before startup or against a running daemon. The timeout applies
to each network probe. The command checks credentials locally and opens
TCP connections to the first SSH hop without attempting login. It also
checks listeners and fixed local destinations. For HTTPS gateways it
verifies TLS without sending an HTTP request. Review skipped checks in
`channels[].checks` even when the command exits successfully.

### Tune and monitor an HTTP gateway

To limit new connections to 10 seconds and the total wait for response
headers to 60 seconds, add this line to an existing `http-gateway` channel.

```toml
gateway_timeouts = { connect_secs = 10, response_header_secs = 60 }
```

If the daemon is running, restart it with the same configuration path to
apply the change. For example, run `ssh-channels-hub -c config.toml restart`.

The total includes DNS, TCP, TLS and request upload. The first deadline
to expire returns 504. By default the total is 300 seconds with no separate
connection deadline. Neither limit applies to response bodies or upgraded
WebSocket traffic.

Use `ssh-channels-hub status --json` to inspect `channels[].activity.gateway`.
The counters cover upstream attempts through response headers. Transport
errors, timeouts, protocol failures and upstream 5xx responses count as
failures. Later response body and WebSocket relay errors are excluded.
A subsequent valid non-5xx response restores healthy
status while retaining the last error. These observations survive SSH
reconnects, reset on daemon restart and do not change SSH readiness.

### Bug Fixes

- Make archive checksums portable and reuse native PR runners (#48)

### Features

- Classify HTTP gateway upstream failures in structured logs (#50)
- Configure per-channel HTTP gateway deadlines (#51)
- Show per-channel gateway health and request statistics (#52)
- Add doctor for local credentials and channel connectivity checks (#53)

### Performance

- Load gateway TLS roots once per SSH session off Tokio workers (#49)

## [0.10.0] - 2027-01-02

### Upgrade notes

**Stop daemons using custom configuration filenames before upgrading.** Use
the old binary and the same path you used to start each instance. For example,
run `ssh-channels-hub -c blue.toml stop`, upgrade, then run
`ssh-channels-hub -c blue.toml start -D`. The default `config.toml` keeps its
existing runtime filenames.

Different configuration filenames can now share one directory. Keep using
the exact same filename for each instance, including case and symlink spelling.
Choose distinct listeners or request a dynamic TCP port with `127.0.0.1:0`.

Rust callers constructing `ChannelStatus` must provide `listener` and
`activity`. Update matches on `cli::Commands` for the new variants and
options. The `Test` command now uses the global configuration path.

### Using the new CLI

For a channel named `db`, wait for the SSH listener, then query its port.
Query again after a reconnect because the assigned port can change.

```sh
ssh-channels-hub wait --channel db --timeout 30
ssh-channels-hub port db
ssh-channels-hub status --json --require-all
```

The last command checks every channel. Its JSON includes per-channel byte
counts and the last eight health changes. Restarting resets these statistics.
Use `validate --json` and `test --json` for configuration and listener checks.

### Features

- Expose live listener endpoints and assigned TCP ports (#43)
- Add JSON reports and channel readiness checks (#44)
- Isolate daemon runtime files by config filename (#45)
- Report per-channel traffic and recent health events (#46)

## [0.9.1] - 2027-01-01

### Bug Fixes

- Wait for daemon readiness and orderly shutdown (#40)
- Verify live channel state and probe listeners without writing data (#41)
- Surface configuration warnings and protect existing scaffold output (#42)

## [0.9.0] - 2027-01-01

### Documentation

- Refresh bilingual guides and validate forwarding examples (#37)

### Features

- Bound concurrent relays and react to session disconnects (#33)
- Expose shared SSH diagnostics and authentication details (#34)
- Add optional per-cycle retry sleep budgets (#35)
- Support Unix sockets in direct and reverse forwards (#36)

## [0.8.0] - 2026-12-24

### Features

- Support HTTP and mixed reverse proxy modes (#31)

## [0.7.0] - 2026-12-24

### Features

- Support reverse SOCKS5 forwarding and add configuration examples (#30)

## [0.6.1] - 2026-11-02

### Features

- Display HTTP gateway routes in dashboard (#29)

## [0.6.0] - 2026-11-02

### Features

- Add HTTP-to-HTTPS gateway mode (#27)
- Support HTTPS/WSS upstreams and clarify mode selection (#28)

## [0.5.5] - 2026-10-30

### Features

- Support domain-based remote forwarding (#26)

## [0.5.4] - 2026-08-21

### Bug Fixes

- Detect local listener conflicts before startup (#23)
- Track reconnect history per channel (#24)

## [0.5.3] - 2026-08-19

### Bug Fixes

- Show host-key remediation commands (#20)
- Retry reverse forward after disconnect (#22)

### Documentation

- Reorganize bilingual documentation (#21)

## [0.5.2] - 2026-08-17

### Bug Fixes

- Honor XDG config directory on Unix (#19)

## [0.5.1] - 2026-08-16

### Documentation

- Add Cargo install and forwarding examples (#18)

## [0.5.0] - 2026-08-15

### Features

- Add channel status dashboard (#17)

## [0.4.5] - 2026-08-05

### Features

- Publish Python wheels (#16)

## [0.4.4] - 2026-08-04

### Bug Fixes

- Use OpenSSH known_hosts path on Windows (#15)

## [0.4.3] - 2026-08-04

### Bug Fixes

- Allow rebinding after active connections (#14)

## [0.4.2] - 2026-07-31

### Bug Fixes

- Prefer trusted host key algorithms (#13)

## [0.4.1] - 2026-07-23

### Bug Fixes

- Harden reconnect behavior (#12)

## [0.4.0] - 2026-06-23

### Features

- Add hosts support check command (#11)

## [0.3.2] - 2026-05-15

### Refactor

- Rich colored output, rename to config.toml

## [0.3.1] - 2026-05-14

### Release tooling

- Update the git-cliff action used to build release notes (#10).

## [0.3.0] - 2026-05-14

### Upgrade notes

- Move SSH connection details to SSH config and define channels with
  `direction`, `local` and `remote` (#5, #9).
- Improve parsing of SSH config defaults, quoting and whitespace (#6, #7).
- Add a Chinese README and rewrite the quick start (#8).

## [0.2.0] - 2026-02-09

### Features

- Configure local and remote SSH port forwards in TOML.
- Run the service in the background and manage it over local IPC.
- Add keepalives, automatic reconnection and tunnel connectivity checks.
