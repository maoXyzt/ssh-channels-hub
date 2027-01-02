# Changelog

## [Unreleased]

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
