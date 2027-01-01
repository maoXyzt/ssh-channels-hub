# SSH Channels Hub

> English | [中文](./README-zh.md)

Declarative SSH tunnels with auto-reconnect. Define your port forwards once in
TOML, start one service, and they all come up — reconnecting automatically when
the link drops.

Cross-platform (Linux, macOS, Windows). Written in Rust on top of [russh](https://docs.rs/russh).

## Why

Reach for this when `ssh -L 3306:127.0.0.1:3306 db.example.com` has grown into
*"I have five of those, my laptop sleeps, my Wi-Fi flakes, and I want them all
back when I open the lid."*

- **Declarative**: tunnels live in `config.toml`, not in shell history or terminal panes.
- **No host config duplication**: host info (`HostName` / `User` / `Port` / `IdentityFile`) is read straight from `~/.ssh/config` — you reference aliases.
- **ProxyJump aware**: chain through bastions defined in `~/.ssh/config` — using
alias-only references, public-key authentication, and strict `known_hosts`
checks for targets and jumps. See [docs/configuration.md §3.4](docs/configuration.md#34-where-host-information-comes-from).
- **Auto-reconnect**: compatible tunnels share one SSH session; a dropped route reconnects with jittered backoff without disturbing other routes.
- **Both directions in one schema**: local-to-remote (`ssh -L`) and remote-to-local (`ssh -R`).
- **Foreground or daemon**: `start` attaches to the terminal, `start -D` detaches; `stop` / `restart` / `status` talk to the running process via IPC.

## Quickstart

**1. Run or install**

Run directly with `uvx` (recommended, no installation required):

```bash
uvx ssh-channels-hub --help
```

Or install it with `pip` inside an activated virtual environment:

```bash
pip install ssh-channels-hub
ssh-channels-hub --help
```

The wheel installs the same `ssh-channels-hub` binary on Linux x86_64, macOS ARM64, and Windows x86_64; it does not run through Python.

If you already have a Rust/Cargo toolchain, you can also install with:

```bash
cargo binstall ssh-channels-hub          # requires cargo-binstall; installs a prebuilt binary
cargo install ssh-channels-hub --locked # build and install from source
```

For development, clone and build the source:

```bash
git clone https://github.com/maoXyzt/ssh-channels-hub.git
cd ssh-channels-hub
cargo build --release           # binary at target/release/ssh-channels-hub (or .exe on Windows)
```

**2. Have the host in** `~/.ssh/config`

```
Host my-db
  HostName db.example.com
  User myuser
  IdentityFile ~/.ssh/id_rsa
```

**3. Write** `config.toml` in the current directory:

```toml
[[channels]]
name      = "db"
hostname  = "my-db"             # alias from ~/.ssh/config
direction = "local->remote"     # ssh -L
local     = "3306"              # listen on 127.0.0.1:3306
remote    = "3306"              # server connects to 127.0.0.1:3306
```

**4. Run**

```bash
uvx ssh-channels-hub start      # no installation
# or, after pip or Cargo installation:
ssh-channels-hub start          # Ctrl+C to stop
# or, after cargo build:
./target/release/ssh-channels-hub start       # Linux/macOS
.\target\release\ssh-channels-hub.exe start  # Windows PowerShell
```

Now `mysql -h 127.0.0.1 -P 3306` goes through the tunnel.

> **Tip:** `ssh-channels-hub generate -o config.toml` scaffolds one commented-out `[[channels]]` block per alias in your SSH config — uncomment and fill in ports. Or `cp config.example.toml config.toml` for an annotated template.

## Choose an example

The [examples guide](examples/README.md) walks through starting and testing a tunnel to a local HTTP service. Or pick a standalone TOML file and adjust its SSH aliases and ports.

| Goal | Examples |
|---|---|
| Reach a fixed port on the other machine | [Remote database](examples/local-forward.toml) · [Local website](examples/remote-forward.toml) |
| Forward Unix sockets | [Both directions](examples/unix-sockets.toml) |
| Reach multiple destinations through this machine | [Built-in SOCKS5](examples/reverse-socks5.toml) · [HTTP](examples/reverse-http.toml) · [Mixed](examples/reverse-mixed.toml) · [Existing HTTP proxy](examples/forward-existing-proxy.toml) |
| Reach one HTTPS service from the server | [Client handles TLS](examples/https-passthrough.toml) · [Gateway handles TLS](examples/http-gateway.toml) |
| Connect via a bastion or share access | [ProxyJump](examples/proxy-jump.toml) · [LAN sharing](examples/lan-sharing.toml) |
| Manage long-running tunnels | [Multiple channels](examples/multiple-channels.toml) · [Reconnection](examples/reconnection.toml) |

## Configuration

`config.toml` is looked up in this order (first existing wins):


| Platform                               | Path                                                                         |
| -------------------------------------- | ---------------------------------------------------------------------------- |
| Current directory (always tried first) | `./config.toml`                                                              |
| Linux / macOS                          | `$XDG_CONFIG_HOME/ssh-channels-hub/config.toml` (`~/.config/...` when unset) |
| Windows                                | `%APPDATA%\ssh-channels-hub\config.toml`                                     |


`--config /path/to/file` overrides the lookup.

### Channel schema

```text
[[channels]]
name      = "string"                            # required, unique identifier
hostname  = "ssh-config-alias"                  # required; resolves via ~/.ssh/config
direction = "local->remote" | "remote->local"   # required
local     = "port" | "host:port" | "URL" | "unix:/path"  # required for tcp and http-gateway
remote    = "port" | "host:port" | "URL" | "unix:/path"        # required, the SSH server's side
mode      = "tcp" | "http-gateway" | "socks5" | "http" | "mixed"  # optional, default: tcp
```

`local` and `remote` always name the address on their respective side regardless of direction. Direction decides who listens:

- `local->remote` (≈ `ssh -L`): this machine listens on `local`; the server dials `remote` for each connection.
- `remote->local` (≈ `ssh -R`): the server listens on `remote`. This machine connects to `local` or to the destination requested by the proxy client.

In default `tcp` mode, use `unix:/absolute/path` on either or both sides. Local Unix sockets require Unix. Put local listeners in a private directory with mode `0700`. Remote paths require SSH streamlocal forwarding and the server manages remote listener files.

Each shared SSH session handles up to 1024 concurrent relays across both directions. Local clients wait up to 15 seconds for a direct channel to open.

For `remote->local`, omit `local` and set `mode` to `socks5` (TCP CONNECT), `http` (HTTP/1.1 and HTTPS via CONNECT), or `mixed` (both on one port). Replace the old `local = "socks5"` with `mode = "socks5"`. These proxies have no authentication. Bind to loopback on a trusted server. See [shell, Git, pip and npm examples](examples/README.md#http--mixed).

Endpoints accept:

- `"3306"` → `127.0.0.1:3306` (bare port, host defaults to loopback)
- `"127.0.0.1:3306"` → explicit form
- `"0.0.0.0:8080"` → bind on every interface
- `"db.internal:5432"` → hostname and port
- `"[::1]:3306"` → IPv6
- `"https://api.internal/v1"` → `api.internal:443` (HTTP defaults to 80)

For `remote->local`, this machine resolves and dials the `local` hostname for every incoming connection. URL paths are not part of the TCP target. In the default `tcp` mode, HTTPS remains end-to-end: the daemon does not terminate TLS or rewrite Host, SNI, or request paths.

#### Choose a forwarding mode

| Need | Mode |
| --- | --- |
| Forward TCP traffic and let the client handle TLS, including HTTPS/WSS, mTLS, or HTTP/2 | Default `tcp`; omit `mode` |
| Let the daemon handle TLS and upstream Host/SNI for one fixed HTTPS/WSS service | `http-gateway`; clients use HTTP/WS |

TCP mode carries HTTPS/WSS end to end; gateway mode accepts HTTP/WS and uses
HTTPS/WSS to the upstream. An `https://` endpoint alone does not enable
gateway mode; in TCP mode it only supplies the target host and port.

Gateway listeners must be loopback, and the SSH server must use
`GatewayPorts no` or `clientspecified`. The client-to-loopback leg is plaintext;
SSH encrypts traffic between the server and daemon.

See the [step-by-step examples](docs/HowToUse.md#access-a-fixed-httpswss-service)
or [configuration semantics and limits](docs/configuration.md#forwarding-modes).

### Web status page

`status` and the dashboard show the shared session’s active relay count, SSH round-trip time, negotiated algorithms and last disconnect. Channels on the same session repeat these totals. A missing RTT means no recent sample. Authentication errors distinguish rejection from an additional authentication step and list the methods offered by the server.

The Web status page is enabled by default, and its loopback URL is printed at startup. It shows channel endpoints, health, retries, latest errors, and host-key remediation commands. HTTP Gateway channels include a mode badge, the remote HTTP listener, and the local HTTPS upstream; **Open upstream** opens the upstream using HTTPS. Health describes the SSH channel, not upstream HTTP availability.

**Open local** opens the channel's local endpoint. Set `[web].enabled = false` to disable the page; see the [configuration reference](docs/configuration.md) for other options.

### Credentials

`~/.ssh/config` can't hold passwords or key passphrases. If SSH config alone can't authenticate to a host, add an `[auth.<alias>]` block keyed by its alias:

```toml
[auth.my-db]
password   = "..."          # for password-auth hosts (no IdentityFile in SSH config)
# or
passphrase = "..."          # for encrypted IdentityFile
```

`password` overrides any `IdentityFile`. Hosts that authenticate cleanly via SSH config alone don't need an `[auth.*]` block at all.

### Reconnection (global)

```toml
[reconnection]
# max_retries             = 0     # default: 0 = no count limit
# max_total_delay_secs    = 120   # optional, omitted by default
# initial_delay_secs      = 1     # default: 1 second
# max_delay_secs          = 30    # default: 30 seconds
# use_exponential_backoff = true  # default: true
```

Omit this section to use all defaults.

Optional `max_total_delay_secs` limits scheduled retry sleeps per cycle, including jitter. Connection time and outer recovery delays are excluded. Omit it for no time limit. Zero allows only the initial attempt in each cycle. If the next delay would exceed the budget, recovery moves to the outer backoff even when `max_retries = 0`.

Each retry delay includes jitter. After a finite retry cycle is exhausted, automatic recovery continues with a second exponential backoff capped at 60 seconds before jitter; a successful session resets both counters. SSH handshakes are serialized to avoid reconnect storms.

## Commands


| Command                   | What it does                                                                                                                                                                         |
| ------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `start`                   | Run in the foreground (Ctrl+C to stop).                                                                                                                                              |
| `start -D` / `--daemon`   | Spawn a detached background process.                                                                                                                                                 |
| `stop`                    | Tell the running process to exit gracefully (via IPC).                                                                                                                               |
| `restart`                 | Stop the running service, then restart it as a daemon.                                                                                                                               |
| `status`                  | Show service state, per-channel health (Connected / Reconnecting / Failed / Stopped), PID, and endpoints. Add `--watch / -w` to refresh every `--interval / -n` seconds (default 2). |
| `test`                    | Probe each configured `local->remote` listener to confirm the tunnel is alive. `remote->local` channels are skipped — verify those server-side.                                      |
| `validate`                | Resolve every channel against `~/.ssh/config` and report any problems.                                                                                                               |
| `generate -o config.toml` | Scaffold a `config.toml` from existing SSH config aliases.                                                                                                                           |
| `hosts`                   | Scan SSH config aliases and show whether each host is supported. Use `--format json` for script-friendly output.                                                                     |


All commands accept `--config /path/to/config.toml` to point at a non-default file, and `--debug` for verbose logging.

## Further reading

- [Troubleshooting](docs/troubleshooting.md) — common connection, host-key, and port issues.
- [Configuration reference](docs/configuration.md) — every field, every edge case.
- [How to use](docs/HowToUse.md) — task-oriented walkthroughs.
- [Connection testing](docs/testing.md) — verify configured channels.
- [Architecture](docs/architecture.md) — how channels, sessions, and reconnection fit together.

## License

MIT — see [LICENSE](LICENSE).
