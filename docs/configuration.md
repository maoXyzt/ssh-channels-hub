# Configuration Reference / 配置文档

> English | [中文](#中文)

## English

SSH Channels Hub reads host details (`HostName`, `User`, `Port`, and
`IdentityFile`) from `~/.ssh/config`. `config.toml` contains only channel
definitions, optional password or passphrase overrides, reconnection settings,
and Web status page settings.

### 1. Configuration file locations

The first existing file is used:

- Current directory: `./config.toml`
- Linux/macOS: `$XDG_CONFIG_HOME/ssh-channels-hub/config.toml` (uses
  `~/.config/ssh-channels-hub/config.toml` if the variable is unset or relative)
- Windows: `%APPDATA%\ssh-channels-hub\config.toml`

When `--config` is provided, only that file is used. The SSH config defaults to
`~/.ssh/config`; override it with `ssh_config = "/path/to/config"` at the top
level of `config.toml`.

### 2. File structure

```toml
# Optional: override the SSH config path (default: ~/.ssh/config)
# ssh_config = "~/.ssh/config"

# Port-forwarding channel
[[channels]]
name      = "db-tunnel"
hostname  = "my-server"           # Host my-server in SSH config
direction = "local->remote"       # or "remote->local"
local     = "3306"                # bare port means 127.0.0.1:3306
remote    = "3306"

# Optional password or passphrase for an alias
[auth.my-server]
# passphrase = "key-passphrase"

[reconnection]
max_retries = 0
initial_delay_secs = 1
max_delay_secs = 30
use_exponential_backoff = true

[web]
enabled = true
port = 9090
strict = false
```

### 3. Fields

#### 3.1 Top level

| Field | Type | Default | Description |
|---|---|---|---|
| `ssh_config` | string | `~/.ssh/config` | SSH config path |
| `hosts` | table | `{}` | Definitions keyed by SSH alias and channel name |
| `channels` | array | `[]` | Channel definitions; see section 3.2 |
| `auth` | table | `{}` | Password/passphrase overrides by alias; see section 3.3 |
| `reconnection` | table | defaults | Reconnection policy; see section 3.5 |
| `web` | table | defaults | Local Web status page; see section 3.6 |

#### 3.2 `[[channels]]`

From v0.13.0, try `db = { L = "auto:5432" }` under `[hosts.my-server]`. Group keys supply the host and globally unique name. See [port and proxy shortcuts](workflow.md#short-forms).

| Field | Type | Required | Description |
|---|---|---|---|
| `enabled` | boolean | no | Defaults to true. Disabled entries stay in the file and are skipped at the next start |
| `L` / `R` | integer or string | no | Local or remote listener, replacing direction, local and remote |
| `socks5` / `http` / `mixed` | integer or string | no | Remote loopback proxy listener port, replacing the full proxy definition |
| `name` | string | yes | Unique channel name |
| `hostname` / `host` | string | yes | `Host <alias>` from SSH config |
| `direction` | string | explicit TCP only | `"local->remote"` (`ssh -L`) or `"remote->local"` (`ssh -R`) |
| `via_ssh` | string | no | SSH alias that opens a reverse TCP destination |
| `target` | integer or string | explicit relay | TCP destination as seen by that SSH host |
| `local` | integer or string | conditional | Local address for regular fixed forwards and HTTP gateways |
| `remote` | integer or string | without shortcuts | Endpoint on the SSH-server side |
| `mode` | string | no | `"tcp"` (default), `"http-gateway"`, `"socks5"`, `"http"`, `"mixed"` |

The meanings are fixed: `local` always means this machine and `remote` always
means the SSH-server side. `direction` determines which endpoint listens:

- `local->remote`: this machine listens on `local`; the server connects to the TCP or Unix
  destination specified by `remote`.
- `remote->local`: the server listens on `remote`. This machine connects to the
  configured `local` address or the destination requested by the proxy client.
- With `via_ssh`, the second SSH server opens `target` instead. The example below expands `R = "18080:8080", via_ssh = "other-server"`. A bare target port means loopback on the second server. Use `target = "app.internal:8080"` for DNS resolution there. SSH encrypts both hops to the hub. Protect the final TCP hop separately when needed. Each SSH alias can have its own authentication and ProxyJump settings.

```toml
[[channels]]
name = "web"
hostname = "my-server"
direction = "remote->local"
remote = 18080
via_ssh = "other-server"
target = 8080
```

Use only reverse TCP with `via_ssh`. Omit `local`. Proxy modes, HTTP gateways, Unix sockets and `L` are unsupported. When using `R`, omit `target`, `remote` and `direction`.

When migrating an existing SOCKS5 channel, replace `local = "socks5"` with `mode = "socks5"`. If the channel already has `mode = "tcp"`, edit that line and remove `local`. Keep `remote` unchanged.

Use `unix:/absolute/path` only with the default `tcp` mode. In proxy modes omit `local` entirely. For `http-gateway` use a TCP loopback listener and a TLS upstream.

Both endpoints accept these forms:

| Form | Parsed as |
|---|---|
| `"3306"` | `127.0.0.1:3306` |
| `"127.0.0.1:3306"` | `127.0.0.1:3306` |
| `"0.0.0.0:8080"` | Every interface on that side; remote use also requires `GatewayPorts` |
| `"db.internal:5432"` | Hostname and port |
| `"unix:/run/app.sock"` | Unix stream socket on the specified side |
| `"[::1]:3306"` | IPv6 loopback and port |
| `"http://api.internal/v1"` | `api.internal:80` |
| `"https://api.internal:8443/v1"` | `api.internal:8443` |

Fixed forwards (default `tcp`) accept `unix:/absolute/path` on either side.
Use a literal path without empty, `.` or `..` components. TCP and Unix sockets
can be mixed in [both directions](../examples/unix-sockets.toml).
Local Unix sockets require Unix. For a local listener, create a trusted
private directory (mode `0700`) owned by the daemon user first.
The listener binds relative to the open directory. Outside macOS this requires
`/proc/self/fd` and a socket filename short enough for the descriptor path.
The daemon binds a free path, sets mode
`0600` and checks the device and inode before unlinking on shutdown or reconnect.
After a crash, check for a stale socket before restarting. The CLI test checks channel status and whether a local socket accepts connections.
Remote sockets require SSH streamlocal support. Check server forwarding policy
and permissions. Duplicate listener paths on the same SSH route are rejected. The client never removes remote files. If a remote listener
path remains occupied, check the owner and active listeners before clearing it.

HTTP and HTTPS URLs default to ports 80 and 443 respectively. The path, query,
and fragment are not part of the TCP target. For `remote->local`, the daemon
resolves and dials the `local` hostname on this machine for every incoming
connection; it does not cache a configured IP address. In the default `tcp`
mode, TLS is passed through end-to-end without terminating it or rewriting Host,
SNI, or request paths. The remote client remains responsible for its URL,
DNS/hostname mapping, and certificate verification.

Use `127.0.0.1:0` on the listening side (local for direct, remote for reverse). After connection, `ssh-channels-hub port NAME` prints the allocated TCP port. Missing, ambiguous, disconnected and Unix listeners return an error. Query again after reconnecting. The SSH server can override the requested bind address.

##### Forwarding modes

**Built-in proxies.** Use `direction = "remote->local"` and omit `local`. The hub rejects a fixed local address in these modes.

| Mode | Server-side proxy URL in the example | Supported traffic |
| --- | --- | --- |
| [`http`](../examples/reverse-http.toml) | `http://127.0.0.1:8080` | HTTP/1.1 requests with an absolute URL and TCP tunnels via CONNECT |
| [`socks5`](../examples/reverse-socks5.toml) | `socks5h://127.0.0.1:1080` | SOCKS5 TCP CONNECT only, no BIND or UDP ASSOCIATE |
| [`mixed`](../examples/reverse-mixed.toml) | `http://127.0.0.1:7890` or `socks5h://127.0.0.1:7890` | Both protocols, detected per connection |

The hub resolves destination names sent in HTTP URLs, CONNECT targets or SOCKS5 requests. With curl, `socks5h://` sends the name to the hub and `socks5://` resolves it on the SSH server. HTTPS through CONNECT keeps TLS between the client and the destination.

These proxies do not authenticate clients. Use a trusted server, bind `remote` to loopback and check that sshd does not force wildcard binds with `GatewayPorts yes`. Other users on the server may still reach the proxy. See [client examples](../examples/README.md#http--mixed).

**Fixed destinations.** Both modes below require `local`.

`mode` defaults to `tcp`. Use `http-gateway` when remote clients should access
one fixed HTTPS/WSS service through HTTP/WS and the daemon should handle
upstream TLS and Host/SNI.

| Behavior | `tcp` (default) | `http-gateway` |
| --- | --- | --- |
| Protocols | Any TCP, including HTTPS/WSS, mTLS and HTTP/2 | HTTP/1.1 and WebSocket |
| Direction | Either direction | `remote->local` only |
| Client URL for a TLS upstream | HTTPS/WSS with the upstream hostname | HTTP/WS on the server's loopback port |
| Upstream TLS | Managed and verified by the client | Managed by the daemon, verified using native roots |
| Host and SNI | Supplied by the client | Set to the configured upstream |
| Remote listener | Normal forwarding rules | Loopback only |

**Upstream address.** In gateway mode, `local = "https://api.internal.example"`
and `local = "api.internal.example:443"` both select TLS and support HTTPS/WSS
on the same upstream. A bare port such as `local = "8443"` means TLS to
`127.0.0.1:8443`; the upstream certificate must be trusted and valid for that IP.
Explicit `http://` endpoints are rejected.
URL paths, queries and fragments in `local` are ignored; each client's request
path and query are forwarded without adding a prefix.

**Gateway deadlines.** Set `gateway_timeouts = { connect_secs = 10, response_header_secs = 60 }`
inside a single HTTP gateway channel. Both keys are optional positive integers in seconds.
`connect_secs` covers DNS, TCP and TLS for a new connection only. By default there
is no additional connection deadline. `response_header_secs` defaults to 300 and
covers the entire request through response headers, including connection and upload.
The first deadline to expire returns 504. Neither limits the response body or
an upgraded WebSocket. Other modes reject this table.

**Request and response handling.** The gateway streams bodies and preserves
ordinary headers, including authorization headers, while removing hop-by-hop
headers and setting the upstream Host. WebSocket upgrades switch to a
bidirectional byte relay; upgrade requests must use HTTP/1.1. CONNECT and other upgrades are rejected.
Upstream client-certificate configuration and HTTP/2 forwarding are not provided;
use TCP mode when those are required.

**Application URLs.** The gateway does not rewrite redirects, cookies or HTML
URLs. Applications that generate absolute URLs may need their public/base URL
configured to match the client's access URL. Clients must accept HTTP/WS URLs.

**Listener and transport.** The client-to-loopback connection is plaintext.
SSH encrypts the server-to-daemon leg; the daemon connects to the upstream using
TLS. The SSH server must use `GatewayPorts no` or `clientspecified`:
`GatewayPorts yes` ignores the requested loopback bind and can expose the
plaintext listener on all interfaces.

For complete configurations and client commands for both modes, see
[Access a fixed HTTPS/WSS service](HowToUse.md#access-a-fixed-httpswss-service).

Unknown fields are rejected instead of silently ignored.

#### 3.3 `[auth.<alias>]`

Use `[auth."db.example"]` for a literal alias containing a dot. Credentials are plaintext. Limit access to the file and keep it out of version control.

Use this table only when SSH config cannot complete authentication:

- The host uses a password and has no `IdentityFile`.
- The configured `IdentityFile` is passphrase-protected.

| Field | Type | Description |
|---|---|---|
| `password` | string | Password authentication; takes precedence over `IdentityFile` |
| `passphrase` | string | Passphrase for the alias's `IdentityFile` |

The table key is the SSH config alias. Hosts that need no override require no
`[auth.X]` table.

#### 3.4 Where host information comes from

The hub parses the selected file directly. Place `Host *` defaults before aliases that need them. Use explicit aliases in that file. Do not rely on `Include`, `Match`, host pattern expansion or an SSH agent. Use `hosts --ssh-config FILE` to see what the parser found.

The following directives are read from `~/.ssh/config`; other directives are
ignored:

| SSH directive | Usage |
|---|---|
| `Host <alias>` | Referenced by `channels[].hostname` |
| `HostName` | Required connection target |
| `User` | Required SSH username |
| `Port` | Optional; default: 22 |
| `IdentityFile` | Optional key; without one, configure `[auth.<alias>].password` |
| `Host *` | Supplies defaults to subsequent blocks |
| `ProxyJump` | Optional; values must refer to `Host` aliases |

**Limited `ProxyCommand` compatibility:** The tool accepts only
`ProxyCommand ssh <alias> -W %h:%p` and `ssh -W %h:%p <alias>`, treating them as
`ProxyJump <alias>`. Other commands, tools, or additional options are rejected.
Explicit `ProxyJump` takes precedence over `ProxyCommand`.

**`ProxyJump` limitations:**

- Every value must be a defined `Host` alias. Comma-separated multi-hop chains
  are supported; raw `user@host:port` targets are rejected.
- Jump hosts support public-key authentication only. Keys are selected in this
  order: alias `IdentityFile`, inherited `Host *` `IdentityFile`, or exactly one
  default key under `~/.ssh/`. If several default keys exist, configure one
  explicitly.
- A jump-host `IdentityFile` cannot be passphrase-protected because the daemon
  cannot prompt interactively.
- Targets and jump hosts are strictly checked against `~/.ssh/known_hosts`.
  For a new host, compare its fingerprint with a trusted source before accepting the key in OpenSSH.
- A jump alias's own `ProxyJump` is not followed recursively. Put the complete
  ordered chain on the channel target.

#### 3.5 `[reconnection]`

| Field | Type | Default | Description |
|---|---|---|---|
| `max_retries` | u32 | 0 | Maximum retries per cycle; 0 means no count limit |
| `max_total_delay_secs` | u64 | omitted | Per-cycle sleep budget in seconds, including jitter |
| `initial_delay_secs` | u64 | 1 | Initial base delay, at least 1 second |
| `max_delay_secs` | u64 | 30 | Cap on exponential base delay before jitter, at least the initial delay |
| `use_exponential_backoff` | bool | true | Exponential or fixed base delay, both with jitter |

Optional `max_total_delay_secs` limits scheduled retry sleeps per cycle, including jitter. Connection time and outer recovery delays are excluded. Omit it for no time limit. Zero allows only the initial attempt in each cycle. If the next delay would exceed the budget, recovery moves to the outer backoff even when `max_retries = 0`.

Normal retries include jitter. After a finite retry cycle is exhausted, a
second jittered exponential backoff, capped at 60 seconds before jitter, starts a new cycle.
A successful session resets both counters. SSH handshakes are serialized within
the process to avoid reconnection storms.

#### 3.6 `[web]`

| Field | Type | Default | Description |
|---|---|---|---|
| `enabled` | bool | true | Start the Web status page |
| `port` | u16 | 9090 | Preferred port |
| `strict` | bool | false | Fail if the port is occupied; otherwise try subsequent ports |

The status page listens only on `127.0.0.1`, and startup prints its final URL.
It shows channel directions, endpoints, health, and host-key remediation
commands. **Open local** uses HTTP for TCP addresses. Gateways use **Open upstream** with HTTPS. Local sockets and dynamic proxies have no browser action.

Channel listeners take priority: duplicate or overlapping `local->remote` binds
are rejected before SSH startup. Web uses the first port not conflicting with
them; with `strict = true`, a conflict fails validation. Wildcards (`0.0.0.0` /
`::`) conflict with every address in their family; `remote->local` channels and
different concrete addresses or families are excluded. Hostnames are compared
case-insensitively without DNS resolution.

### 4. Examples

#### 4.1 Standard key authentication

`~/.ssh/config`:

```text
Host prod-db
  HostName db.example.com
  User dbuser
  IdentityFile ~/.ssh/id_rsa
```

`config.toml`:

```toml
[[channels]]
name      = "db-tunnel"
hostname  = "prod-db"
direction = "local->remote"
local     = "3306"
remote    = "3306"
```

No `[auth.prod-db]` table is needed.

#### 4.2 Password-authenticated host

`~/.ssh/config`:

```text
Host jumpbox
  HostName jump.example.com
  User admin
  # No IdentityFile
```

`config.toml`:

```toml
[[channels]]
name      = "jumpbox-web"
hostname  = "jumpbox"
direction = "local->remote"
local     = "8080"
remote    = "80"

[auth.jumpbox]
password = "your-password"
```

#### 4.3 Passphrase-protected `IdentityFile`

```toml
[[channels]]
name      = "backup-tunnel"
hostname  = "backup"
direction = "local->remote"
local     = "2222"
remote    = "22"

[auth.backup]
passphrase = "key-passphrase"
```

#### 4.4 Expose a local port to the server (`remote->local` / `ssh -R`)

Both alternatives use the key-authenticated alias from section 4.1.

```toml
[[channels]]
name      = "expose-local-web"
hostname  = "prod-db"
direction = "remote->local"
remote    = "8022"           # server listens on 127.0.0.1:8022
local     = "80"             # forwards to local 127.0.0.1:80
```

Keep the loopback bind for server-only access. For a specific LAN interface, use `GatewayPorts clientspecified` with an explicit address and restrict inbound clients. [GatewayPorts yes](https://man.openbsd.org/sshd_config.5#GatewayPorts) forces wildcard binds even when a loopback address is requested.

To expose an internal HTTPS service that only this machine can resolve and reach:

```toml
[[channels]]
name      = "internal-api"
hostname  = "prod-db"
direction = "remote->local"
remote    = "18443"
local     = "https://api.internal.example/v1"
```

Each connection to the server's `127.0.0.1:18443` makes this machine resolve
`api.internal.example` and connect to port 443. The configured `/v1` path is not
added to client requests: clients must include it in their request URLs. The
daemon forwards only client-sent bytes, passing the TLS stream through unchanged.

#### 4.5 Share a local listener on a trusted LAN

Replace the IP with your LAN address. Restrict inbound traffic to trusted devices. The application still needs its own authentication.

```toml
[[channels]]
name      = "shared-db"
hostname  = "prod-db"
direction = "local->remote"
local     = "192.168.1.10:13306"
remote    = "3306"
```

#### 4.6 Reuse one alias across channels

```toml
[[channels]]
name      = "db"
hostname  = "prod-server"
direction = "local->remote"
local     = "3306"
remote    = "3306"

[[channels]]
name      = "redis"
hostname  = "prod-server"
direction = "local->remote"
local     = "6379"
remote    = "6379"

[[channels]]
name      = "web"
hostname  = "prod-server"
direction = "local->remote"
local     = "8080"
remote    = "80"
```

Channels with the same target, user, authentication, and `ProxyJump` chain
share one SSH session and reconnect together. Remote forwards using the same
nonzero remote port are placed in separate sessions to keep callback routing
unambiguous.

#### 4.7 Reach an internal host through `ProxyJump`

`~/.ssh/config`:

```text
Host bastion
  HostName bastion.example.com
  User opsadmin
  IdentityFile ~/.ssh/id_ed25519

Host inner-db
  HostName 10.0.5.20
  User dbuser
  IdentityFile ~/.ssh/id_ed25519
  ProxyJump bastion
```

`config.toml`:

```toml
[[channels]]
name      = "inner-db-tunnel"
hostname  = "inner-db"
direction = "local->remote"
local     = "3306"
remote    = "3306"
```

Result: local `127.0.0.1:3306` <-> `bastion` <-> `10.0.5.20:3306`. For multiple
jumps, use an outer-to-inner list such as `ProxyJump dmz-jump,inner-jump`.

Check each fingerprint independently before accepting the key. Log out after each connection.

```bash
ssh bastion
ssh inner-db
```

#### 4.8 Generate a scaffold

For a guided setup, use `schub init -c project.toml`. It saves active channels and records a custom `--ssh-config` path. To change an existing file, see [editing channels](workflow.md#editing-channels).

Generation refuses to overwrite existing files by default. Use `generate --force -o draft.toml` to replace a regular file. This replaces the entire file, including any credentials in it. The input SSH configuration, symbolic links and non-regular files are protected. If you use `--ssh-config FILE` for generation, set top-level `ssh_config` in the resulting TOML to use that file at runtime.

```bash
ssh-channels-hub generate -o draft.toml
```

The command scans SSH config and emits commented `[[channels]]` templates. It
also includes `[auth.<alias>]` templates for hosts without `IdentityFile`.

#### 4.9 Check SSH host support

```bash
ssh-channels-hub hosts
ssh-channels-hub hosts --ssh-config /path/to/ssh_config
ssh-channels-hub hosts --format json
```

`hosts` reports whether each SSH config alias is usable. JSON output contains
`alias`, `hostname`, `status`, `reasons`, and `warnings`.

- `supported`: `HostName` and `User` exist, target authentication can be
  configured, and the `ProxyJump` chain is supported.
- `unsupported`: required fields, aliases, or jump-host keys are missing, or a
  raw jump target is used.
- A target without `IdentityFile` produces a warning because its channel must
  provide `[auth.<alias>].password`.

### 5. Configuration validation

```bash
ssh-channels-hub validate /path/to/config.toml
```

Run `ssh-channels-hub validate --strict config.toml` to fail on warnings, including jump-host preflight warnings. By default, validation reports unknown keys at the top level or in `[web]`, `[reconnection]` and `[auth.<alias>]`, blank or duplicate channel names after trimming whitespace, and authentication overrides unused by any target alias. Unknown keys inside `[[channels]]` remain errors. Duplicate reverse Unix listeners on the same route are also errors.

Pass the path as a positional argument after `validate`. Validation runs offline. A successful result does not prove the SSH server accepts the credentials, that socket paths are available or that the application responds.

Validation checks:

- TOML syntax
- Every channel alias exists and supplies `HostName` and `User`
- Each target has `IdentityFile` or `[auth.<alias>].password`
- Direction, mode, endpoint formats and local listener conflicts, including Unix paths
- Every `ProxyJump` alias exists, contains required fields and resolves to a key path
- Explicit jump-host key files exist; missing `known_hosts` records produce a
  warning because runtime verification will reject them

Output includes each resolved `user@host:port` and forwarding endpoint.

### 6. Configuration error reference

For general problems, see [Troubleshooting](./troubleshooting.md). This
section explains specific validation and startup errors.

#### `Channel 'X' references host alias 'Y', but no Host Y block exists in ~/.ssh/config`

The alias in `channels[].hostname` has no matching SSH config `Host` block.

#### `SSH config Host 'X' is missing HostName` / `User`

Add the missing directive. `User` may be inherited from `Host *`.

#### `Host 'X' has no IdentityFile in SSH config and no [auth.X].password in config.toml`

Add either `IdentityFile` to the SSH config alias or `[auth.X].password` to
`config.toml`.

#### `Channel host 'X' has 'ProxyCommand ...' which this tool does not understand`

Only `ssh <alias> -W %h:%p` and `ssh -W %h:%p <alias>` are accepted. Prefer
OpenSSH 7.3+ and `ProxyJump <alias>` for other cases.

#### `Channel host 'X' has ProxyJump 'user@host:port' written as a raw target`

Define the jump target as an SSH config `Host` alias and reference that alias.

#### `ProxyJump alias 'X' ... has no IdentityFile and no default key ... exists`

Configure `IdentityFile` on the jump alias or provide exactly one standard
default key under `~/.ssh/`.

#### `ProxyJump alias 'X' ... multiple default keys exist`

Set an explicit `IdentityFile`; the tool will not guess among several keys.

#### `ProxyJump alias 'X' uses encrypted IdentityFile`

Use an unencrypted jump-host key. Target hosts may use
`[auth.<alias>].passphrase`.

#### `SSH target key is not trusted; refusing`

See [host key verification](troubleshooting.md#missing-host-key) for a first connection.

#### `SSH target host key changed; refusing`

Confirm the change with the administrator, remove the stale entry with a tool
such as `ssh-keygen -R`, and record the new key.

#### `ProxyJump host not in known_hosts; refusing`

Verify the jump host separately as described in [host key verification](troubleshooting.md#missing-host-key).

#### `ProxyJump host key changed since last contact`

Treat the mismatch as a possible man-in-the-middle attack until the change is
verified. Then remove the stale `known_hosts` entry.

#### `invalid direction '...', expected "local->remote" or "remote->local"`

Use one of those two exact ASCII strings.

#### `Failed to read SSH config at <path>`

Check that the file exists and is readable, or set `ssh_config` explicitly.

#### Debugging

```bash
ssh-channels-hub start --debug --config /path/to/config.toml
```

Debug output includes channel resolution, SSH handshakes, and retries.

## 中文

SSH Channels Hub 把 host 信息(`HostName` / `User` / `Port` / `IdentityFile`)托管给 `~/.ssh/config`。`config.toml` 只保留 channels 定义、可选的密码 / passphrase 覆盖、重连策略和 Web 状态页设置。

### 1. 配置文件位置

按顺序查找，使用第一个存在的文件:

- 当前目录: `./config.toml`
- Linux/macOS: `$XDG_CONFIG_HOME/ssh-channels-hub/config.toml`(未设置或为相对路径时默认为 `~/.config/ssh-channels-hub/config.toml`)
- Windows: `%APPDATA%\ssh-channels-hub\config.toml`

`--config` 指定时仅使用该文件，不再查找默认路径。

`~/.ssh/config` 的位置:操作系统默认 `~/.ssh/config`；可在 `config.toml` 顶层用 `ssh_config = "/path/to/config"` 覆盖。

### 2. 文件结构

```toml
# 可选:覆盖 SSH config 路径(默认 ~/.ssh/config)
# ssh_config = "~/.ssh/config"

# Channel 定义(端口转发)
[[channels]]
name      = "db-tunnel"
hostname  = "my-server"           # ← SSH config 里 `Host my-server` 的别名
direction = "local->remote"       # 或 "remote->local"
local     = "3306"                # 本机这一侧的地址,bare port → 127.0.0.1:3306
remote    = "3306"                # 远端这一侧的地址

# 可选:为某个 alias 提供密码 / passphrase(SSH config 存不了)
[auth.my-server]
# passphrase = "key-passphrase"

# 重连策略
[reconnection]
max_retries = 0
initial_delay_secs = 1
max_delay_secs = 30
use_exponential_backoff = true

# Web 状态页(以下均为默认值)
[web]
enabled = true
port = 9090
strict = false
```

### 3. 字段说明

#### 3.1 顶层

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `ssh_config` | string | `~/.ssh/config` | SSH config 文件路径 |
| `hosts` | table | `{}` | 按 SSH 别名和通道名组织的定义 |
| `channels` | array | `[]` | channel 定义，见 §3.2 |
| `auth` | table | `{}` | 按 alias 提供密码 / passphrase，见 §3.3 |
| `reconnection` | table | 默认值 | 重连策略，见 §3.5 |
| `web` | table | 默认值 | 本地 Web 状态页，见 §3.6 |

#### 3.2 `[[channels]]`

v0.13.0 可用 `[hosts.my-server]` 下的 `db = { L = "auto:5432" }`。使用分组时，主机和名称由键名指定，通道名必须全局唯一。[端口与代理简写](workflow.md#配置简写)

| 字段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `enabled` | boolean | 可选 | 默认为 true。禁用后保留配置，下次启动跳过此通道 |
| `L` / `R` | integer or string | 可选 | 本地或远端监听，取代 direction、local 和 remote |
| `socks5` / `http` / `mixed` | integer or string | 可选 | 远端回环代理监听端口，替代完整代理定义 |
| `name` | string | ✅ | channel 唯一标识 |
| `hostname` / `host` | string | ✅ | SSH config 中的 `Host <alias>` 别名 |
| `direction` | string | 完整 TCP 写法必填 | `"local->remote"`(ssh -L) 或 `"remote->local"`(ssh -R) |
| `via_ssh` | string | 可选 | 为反向 TCP 转发连接目标的 SSH 别名 |
| `target` | integer or string | 中转完整写法必填 | 从该 SSH 主机访问的 TCP 目标 |
| `local` | integer or string | 按模式 | 普通固定转发和 HTTP 网关使用的本机地址 |
| `remote` | integer or string | 未用简写时必填 | 远端这一侧的地址 |
| `mode` | string | 可选 | `"tcp"`（默认）、`"http-gateway"`、`"socks5"`、`"http"`、`"mixed"` |

**字段语义恒定**:`local` 永远表示本机这一侧、`remote` 永远表示 SSH 服务器这一侧 —— 与 `direction` 无关。变动的只是「谁监听 / 谁连接」:

- `direction = "local->remote"`:本机监听 `local`，新连接通过隧道在服务器端连接到 `remote` 指定的 TCP 或 Unix Socket 目标。流量方向 `本机 local → 服务器 → 远端 remote`。
- `direction = "remote->local"`:服务器监听 `remote`，本机连接固定的 `local` 地址或代理客户端指定的目标。
- 使用 `via_ssh` 时，由第二台 SSH 服务器连接 `target`。下面是 `R = "18080:8080", via_ssh = "other-server"` 的完整写法。单个目标端口表示第二台服务器的回环地址。填写 `target = "app.internal:8080"` 时由该服务器解析域名。两条 SSH 链路均加密，最后一段 TCP 按需单独保护。两个别名各自使用自己的认证和 ProxyJump 配置。

```toml
[[channels]]
name = "web"
hostname = "my-server"
direction = "remote->local"
remote = 18080
via_ssh = "other-server"
target = 8080
```

`via_ssh` 仅支持反向 TCP，省略 `local`。不支持动态代理、HTTP 网关、Unix Socket 和 `L`。使用 `R` 时不要再写 `target`、`remote` 或 `direction`。

迁移已有 SOCKS5 通道时，将 `local = "socks5"` 替换为 `mode = "socks5"`。如果已有 `mode = "tcp"`，直接修改该行并删除 `local`，保留原来的 `remote`。

`unix:/绝对路径` 只适用于默认 `tcp` 模式。代理模式必须省略 `local`。`http-gateway` 使用 TCP 回环监听和 TLS 上游。

**Endpoint 格式**(`local` / `remote` 都按这个解析):

| 写法 | 解析为 |
|---|---|
| `"3306"` | `127.0.0.1:3306` |
| `"127.0.0.1:3306"` | `127.0.0.1:3306` |
| `"0.0.0.0:8080"` | 监听这一侧所有 IPv4 接口。远端绑定还受 `GatewayPorts` 和防火墙限制。 |
| `"db.internal:5432"` | `db.internal:5432`(主机名) |
| `"unix:/run/app.sock"` | 对应一侧的 Unix 流套接字 |
| `"[::1]:3306"` | `::1:3306`(IPv6 用方括号) |
| `"http://api.internal/v1"` | `api.internal:80` |
| `"https://api.internal:8443/v1"` | `api.internal:8443` |

固定转发（默认 `tcp`）的任一端都可写成 `unix:/绝对路径`，路径中不能有空段、`.` 或 `..`。
[两个方向](../examples/unix-sockets.toml)都可混用 TCP 和 Unix Socket。本机 Unix Socket 需要 Unix 系统。
本地监听前请创建归运行用户所有的可信私有目录（权限 `0700`）。
程序通过已打开的目录绑定监听器。在 macOS 以外的 Unix 系统上，需要能访问 `/proc/self/fd`，
文件名还需为描述符路径前缀留出空间。程序只绑定空闲路径，设置权限为 `0600`，
停止或重连时核对设备号和 inode 再清理。异常退出后请检查是否有残留文件。
CLI 的 test 命令检查通道状态和本机套接字能否接受连接。
远端需要 SSH 服务器支持并允许 streamlocal 转发。同一 SSH 路由不能重复监听相同路径。客户端不会删除远端文件。
远端监听路径被占用时，请先检查文件所有者及实际监听情况，再决定是否清理。

HTTP / HTTPS URL 未指定端口时分别使用 80 / 443。URL 的 path、query 和 fragment
不属于 TCP 连接目标。对于 `remote->local`，daemon 会在本机为每个远端新连接解析并
拨号 `local` 域名，不会缓存一个固定目标 IP。默认 `tcp` 模式下，TLS 端到端透传，
daemon 不终止 TLS，也不改写 Host、SNI 或请求路径；远端客户端仍需自行处理 URL、
域名映射和证书校验。

正向转发的 local 或反向转发的 remote 可填 `127.0.0.1:0`。连接后运行 `ssh-channels-hub port NAME` 查询分配的 TCP 端口，重连后请再次查询。名称不存在、重名、未连接或监听 Unix Socket 时返回错误。SSH 服务器可能改写请求的监听地址。

##### 转发模式

**内置代理**仅支持 `direction = "remote->local"`，必须省略 `local`。同时指定固定本机地址会导致配置校验失败。

| 模式 | 示例中的远端代理地址 | 支持的流量 |
| --- | --- | --- |
| [`http`](../examples/reverse-http.toml) | `http://127.0.0.1:8080` | 使用完整 URL 的 HTTP/1.1 请求，以及通过 CONNECT 建立的 TCP 隧道 |
| [`socks5`](../examples/reverse-socks5.toml) | `socks5h://127.0.0.1:1080` | 仅 SOCKS5 TCP CONNECT，不支持 BIND 和 UDP ASSOCIATE |
| [`mixed`](../examples/reverse-mixed.toml) | `http://127.0.0.1:7890` 或 `socks5h://127.0.0.1:7890` | 共用一个端口，按连接识别协议 |

客户端通过 HTTP URL、CONNECT 或 SOCKS5 发送目标域名时，由运行 Hub 的本机解析。远端使用 curl 时，`socks5h://` 将域名交给本机解析，`socks5://` 则由 SSH 服务器解析。通过 CONNECT 访问 HTTPS 时，客户端与目标服务之间保持端到端 TLS。

内置代理不验证客户端身份。请使用可信服务器，将 `remote` 绑定到回环地址，并确认 sshd 没有通过 `GatewayPorts yes` 强制监听所有网卡。同一服务器上的其他用户仍可能访问代理。参见[客户端用法](../examples/README-zh.md#http--mixed)。

**固定目标**的两种模式均要求填写 `local`。

`mode` 默认为 `tcp`。当远端客户端需要通过 HTTP/WS 访问固定的 HTTPS/WSS 服务，
并由 daemon 处理上游 TLS 和 Host/SNI 时，使用 `http-gateway`。

| 行为 | 默认 `tcp` | `http-gateway` |
| --- | --- | --- |
| 支持协议 | 任意 TCP，包括 HTTPS/WSS、mTLS、HTTP/2 | HTTP/1.1、WebSocket |
| 方向 | 两种方向均可 | 仅 `remote->local` |
| 访问 TLS 上游的客户端 URL | 使用上游域名的 HTTPS/WSS | 服务器 loopback 端口上的 HTTP/WS |
| 上游 TLS | 由客户端建立并验证 | 由 daemon 建立，使用系统根证书验证 |
| Host 和 SNI | 由客户端提供 | 设置为配置的上游 |
| 远端监听 | 遵循普通转发规则 | 仅 loopback |

**上游地址。** Gateway 模式下，`local = "https://api.internal.example"` 和
`local = "api.internal.example:443"` 都使用 TLS，并同时支持 HTTPS/WSS。
纯端口 `local = "8443"` 表示通过 TLS 连接 `127.0.0.1:8443`，
证书必须受信任且对该 IP 有效。显式的 `http://` endpoint 会被拒绝。`local` URL 中的 path、query、fragment
被忽略；客户端请求的路径和查询参数原样转发，不添加路径前缀。

**网关超时。** 在单条 HTTP 网关通道中设置 `gateway_timeouts = { connect_secs = 10, response_header_secs = 60 }`。
两项都可省略，值为正整数秒。`connect_secs` 仅限制新连接的 DNS、TCP 和 TLS 阶段，
默认不额外限制建连时间。`response_header_secs` 默认 300 秒，从请求开始计至收到响应头，
包括建连和上传。先到期的时限触发 504。响应体传输和已升级的 WebSocket 不受限制。
其他模式不接受该配置表。

**请求与响应。** Gateway 流式转发 body，保留认证等普通 header，移除 hop-by-hop
header，并设置上游 Host。WebSocket 升级仅接受 HTTP/1.1，升级后进行双向字节转发。
不支持 CONNECT 或其他协议升级，也未提供上游客户端证书配置和 HTTP/2 转发；
需要这些能力时使用 TCP 模式。

**应用 URL。** Gateway 不改写重定向、Cookie 或 HTML URL。生成绝对 URL 的应用
可能需要调整 public/base URL，使其与客户端访问地址一致。客户端必须支持 HTTP/WS URL。

**监听与传输。** 客户端到 loopback 监听的连接是明文，服务器与 daemon 之间由 SSH
加密，daemon 再通过 TLS 连接上游。SSH 服务器须使用 `GatewayPorts no` 或
`clientspecified`；`GatewayPorts yes` 会忽略请求的 loopback 地址，可能将明文端口
暴露到所有网卡。

两种模式的完整配置与客户端命令见[访问固定的 HTTPS/WSS 服务](HowToUse.md#访问固定的-httpswss-服务)。

未识别的字段会直接报错(`deny_unknown_fields`)，不会被静默忽略。

#### 3.3 `[auth.<alias>]`

别名含点号时请加引号，如 `[auth."db.example"]`。凭证以明文保存，请限制文件权限并避免提交到版本库。

仅在 SSH config 本身无法完成认证时填:

- host 是密码登录(SSH config 没有 `IdentityFile`)
- `IdentityFile` 受 passphrase 保护

| 字段 | 类型 | 说明 |
|---|---|---|
| `password` | string | 密码。**优先于** SSH config 的 `IdentityFile` —— 一旦填写就走密码登录 |
| `passphrase` | string | 密钥 passphrase，附在 SSH config 的 `IdentityFile` 上 |

key 是 SSH config 里的 alias 字符串。**没有覆盖需求的 host 不需要任何 `[auth.X]` 块**。

#### 3.4 host info 从哪里来

Hub 直接解析指定的文件。把 `Host *` 默认配置放在需要继承的别名前。请在该文件内显式定义别名，不要依赖 `Include`、`Match`、主机模式展开或 SSH agent。运行 `hosts --ssh-config FILE` 核对解析结果。

完全从 `~/.ssh/config` 读。这里只列本工具用到的字段(其它 SSH directives 一律忽略):

| SSH directive | 工具如何用 |
|---|---|
| `Host <alias>` | channel 通过 `hostname = "<alias>"` 引用 |
| `HostName` | 必需。runtime 连接的目标主机 |
| `User` | 必需。SSH 用户名 |
| `Port` | 可选，默认 22 |
| `IdentityFile` | 可选。有则走密钥认证；没有则必须配 `[auth.<alias>].password` |
| `Host *` | 后续 Host 块可继承通配默认值 |
| `ProxyJump` | 可选。仅支持「指向 Host 别名」的写法，详见下文「ProxyJump 限制」 |

**不支持**(SSH 客户端有，工具没有):`ControlMaster` / `Include` / `Match` 等。

**`ProxyCommand` 兼容(限定形态)**:OpenSSH 7.3 之前没有 `ProxyJump`，常见做法是 `ProxyCommand ssh <alias> -W %h:%p`。本工具仅识别这一种形态(`ssh -W %h:%p <alias>` 同样接受)，并把它当作 `ProxyJump <alias>` 处理 —— 所有 ProxyJump 限制(见下)同样适用。其它任何 `ProxyCommand` 写法(比如 `nc`、`-o ...` 额外选项、其它 ssh 子命令)一律报错，提示用户升级 OpenSSH 并改用 `ProxyJump`。当 `ProxyJump` 已显式设置时，`ProxyCommand` 被忽略。

**ProxyJump 限制**:

- 值必须是已经在 `~/.ssh/config` 里定义为 `Host <alias>` 的别名，可以用逗号串成多跳(`ProxyJump alpha,beta`)。原始的 `user@host:port` 形式会被拒绝，提示用户先把跳板写成一个 `Host` 块。
- 跳板仅支持 **publickey 认证**。密钥按 ssh 命令的惯例查找:跳板别名显式 `IdentityFile` > `Host *` 全局 `IdentityFile` > 默认路径(`~/.ssh/id_ed25519` / `id_ecdsa` / `id_rsa` / `id_dsa`)。默认路径只在刚好找到一个 key 时自动使用；如果找到多个默认 key，工具会要求你在跳板 `Host` 上显式写 `IdentityFile`，避免选错 key。
- 跳板的 IdentityFile **不能被 passphrase 加密**(守护进程没法交互输入)。如需配置，请使用符合组织策略的专用无口令密钥。
- 目标主机和跳板都会**严格校验** `~/.ssh/known_hosts`:未记录的主机会被拒绝(不做 TOFU 自动追加)。首次通过 OpenSSH 登录每台主机时，先向管理员核对指纹，再接受密钥。
- 跳板别名自己的 `ProxyJump` 设置**不会递归生效**:本工具只读取 channel 目标 host 自身的 `ProxyJump` 链，不再深入。如果你的跳板别名也写了 `ProxyJump`，本工具会忽略，直接把它当成最终一跳。如有真的多级跳板需求，请在目标 host 的 `ProxyJump` 里把所有跳板按顺序逗号列出。

#### 3.5 `[reconnection]`

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `max_retries` | u32 | 0 | 每轮最大重试次数，0 = 不限次数 |
| `max_total_delay_secs` | u64 | 未设置 | 每轮累计等待秒数，包含抖动 |
| `initial_delay_secs` | u64 | 1 | 首次重试的基础延迟，至少 1 秒 |
| `max_delay_secs` | u64 | 30 | 指数退避的基础延迟上限，至少为初始延迟，另加抖动 |
| `use_exponential_backoff` | bool | true | 指数退避或固定基础延迟，两者都加抖动 |

可选的 `max_total_delay_secs` 限制每轮累计重试等待时间，包含抖动，不含建连时间和外层退避。省略时不限制时间，设为 0 时每轮只尝试初次连接。即使 `max_retries = 0`，下一次等待将超出预算时也会进入外层退避。

每次普通重试都带 jitter。有限重试轮次耗尽后不会每秒重新开始，而是进入另一层带 jitter 的指数退避，基础延迟上限为 60 秒，再启动新一轮。session 成功建立后连续失败次数和外层退避都会重置。进程内 SSH 握手会串行执行，避免多个连接同时冲击服务器。

#### 3.6 `[web]`

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `enabled` | bool | true | 是否启动 Web 状态页 |
| `port` | u16 | 9090 | 首选监听端口 |
| `strict` | bool | false | true 时端口占用即失败；false 时依次尝试后续端口 |

状态页只监听 `127.0.0.1`。启动时 CLI 会打印最终 URL；若首选端口被占用且
`strict = false`，打印的是实际顺延后绑定的端口。要关闭页面，必须显式设置
`enabled = false`。页面展示每条 channel 的方向、local / remote 端点和实时健康
状态。**Open local** 为 TCP 地址生成 HTTP 链接。网关使用 HTTPS 的 **Open upstream**。本机套接字和动态代理不显示浏览器操作。

本机 channel 监听优先：重复或重叠的 `local->remote` 监听会在 SSH 启动前被拒绝。
Web 默认跳过 channel 已占用的端口；`strict = true` 时冲突直接校验失败。通配地址
(`0.0.0.0` / `::`)会与同地址族的所有地址冲突；`remote->local` 及不同具体地址或
地址族不参与此项检查。主机名仅按不区分大小写的文本比较，不执行 DNS 解析。

### 4. 示例

#### 4.1 标准密钥认证(最常见)

`~/.ssh/config`:
```
Host prod-db
  HostName db.example.com
  User dbuser
  IdentityFile ~/.ssh/id_rsa
```

`config.toml`:
```toml
[[channels]]
name      = "db-tunnel"
hostname  = "prod-db"
direction = "local->remote"
local     = "3306"
remote    = "3306"
```

不需要 `[auth.prod-db]`。

#### 4.2 密码登录的 host

`~/.ssh/config`:
```
Host jumpbox
  HostName jump.example.com
  User admin
  # 没有 IdentityFile
```

`config.toml`:
```toml
[[channels]]
name      = "jumpbox-web"
hostname  = "jumpbox"
direction = "local->remote"
local     = "8080"
remote    = "80"

[auth.jumpbox]
password = "your-password"
```

#### 4.3 IdentityFile 有 passphrase

```toml
[[channels]]
name      = "backup-tunnel"
hostname  = "backup"
direction = "local->remote"
local     = "2222"
remote    = "22"

[auth.backup]
passphrase = "key-passphrase"
```

#### 4.4 暴露本机端口给服务器(remote->local / ssh -R)

以下两个独立示例沿用 4.1 节的密钥登录别名。

```toml
[[channels]]
name      = "expose-local-web"
hostname  = "prod-db"
direction = "remote->local"
remote    = "8022"           # 服务器在 127.0.0.1:8022 监听
local     = "80"             # 收到连接桥接到本机 127.0.0.1:80
```

仅供服务器本机使用时保留回环绑定。如需监听指定的局域网接口，请使用 `GatewayPorts clientspecified`，指定地址并限制访问来源。[GatewayPorts yes](https://man.openbsd.org/sshd_config.5#GatewayPorts) 会强制通配绑定，即使客户端请求回环地址。

如果内网 HTTPS 服务只能由本机解析和访问，可以直接配置 URL：

```toml
[[channels]]
name      = "internal-api"
hostname  = "prod-db"
direction = "remote->local"
remote    = "18443"
local     = "https://api.internal.example/v1"
```

每个连接到服务器 `127.0.0.1:18443` 的请求，都会让本机重新解析
`api.internal.example` 并连接其 443 端口。配置中的 `/v1` 不会自动加入客户端请求，
客户端必须在请求 URL 中包含该路径。daemon 只转发客户端实际发送的字节，TLS
数据流原样透传。

#### 4.5 在可信局域网共享本机监听器

将 IP 替换为本机局域网地址。用防火墙限制来源，仅允许可信设备访问。应用仍需独立认证。

```toml
[[channels]]
name      = "shared-db"
hostname  = "prod-db"
direction = "local->remote"
local     = "192.168.1.10:13306"
remote    = "3306"
```

#### 4.6 多 channel 复用同一 alias

```toml
[[channels]]
name      = "db"
hostname  = "prod-server"
direction = "local->remote"
local     = "3306"
remote    = "3306"

[[channels]]
name      = "redis"
hostname  = "prod-server"
direction = "local->remote"
local     = "6379"
remote    = "6379"

[[channels]]
name      = "web"
hostname  = "prod-server"
direction = "local->remote"
local     = "8080"
remote    = "80"
```

三个 channel 的目标、用户、认证和 ProxyJump 链一致，因此共用一条 SSH session。该 session 断开时三个 channel 会一起重连；其他 SSH 路由不受影响。远程转发若使用相同的非零远端端口，会自动拆到不同 session，避免回调路由歧义。

#### 4.7 通过 ProxyJump 访问内网 host

`~/.ssh/config`:
```text
Host bastion
  HostName bastion.example.com
  User opsadmin
  IdentityFile ~/.ssh/id_ed25519

Host inner-db
  HostName 10.0.5.20
  User dbuser
  IdentityFile ~/.ssh/id_ed25519
  ProxyJump bastion
```

`config.toml`:
```toml
[[channels]]
name      = "inner-db-tunnel"
hostname  = "inner-db"
direction = "local->remote"
local     = "3306"
remote    = "3306"
```

效果:本机 `127.0.0.1:3306` ⇄ `bastion` ⇄ `10.0.5.20:3306`。多跳就把 `ProxyJump` 写成逗号列表(`ProxyJump dmz-jump,inner-jump`)，按从外到内的顺序。

首次登录时，分别核对跳板机和目标机的指纹后再接受密钥。每次登录后退出。

```bash
ssh bastion
ssh inner-db
```

#### 4.8 用 `generate` 生成脚手架

用 `schub init -c project.toml` 交互创建可用的通道配置。向导会保存自定义的 `--ssh-config` 路径。修改已有配置见[编辑通道](workflow.md#编辑通道)。

生成命令默认拒绝覆盖已有文件。`generate --force -o draft.toml` 可替换普通文件，原有内容（包括凭据）都会丢失。输入 SSH 配置、符号链接及非普通文件受保护。生成时若使用 `--ssh-config FILE`，请在生成的 TOML 顶层设置 `ssh_config`，让启动时读取同一个 SSH 配置。

```bash
ssh-channels-hub generate -o draft.toml
```

工具扫一遍 `~/.ssh/config`，为每个 alias 输出**注释掉的** `[[channels]]` 模板。取消注释、填上 `local` / `remote` 端口即可。无 `IdentityFile` 的 host 同时会附上 `[auth.<alias>]` 模板。

#### 4.9 检查 SSH host 支持状态

```bash
ssh-channels-hub hosts
ssh-channels-hub hosts --ssh-config /path/to/ssh_config
ssh-channels-hub hosts --format json
```

`hosts` 会列出 SSH config 里的每个 `Host <alias>` 以及本工具是否能使用它。默认读取 `~/.ssh/config`，默认输出面向人工查看的 table；`--format json` 输出稳定 JSON 数组，字段为 `alias`、`hostname`、`status`、`reasons`、`warnings`。

判定规则:

- `supported`:该 alias 有 `HostName` 和 `User`，目标 host 有 `IdentityFile` 或可在实际 channel 配置中补 `[auth.<alias>].password`，且 `ProxyJump` 链符合本工具限制。
- `unsupported`:缺 `HostName`、缺 `User`、`ProxyJump` 写成 `user@host:port` raw target、`ProxyJump` alias 不存在、跳板 alias 缺必要字段或无可用 key。
- 普通目标 host 无 `IdentityFile` 不直接判失败，但会给 warning:实际使用这个 host 的 channel 需要在 `config.toml` 中配置 `[auth.<alias>].password`。

### 5. 配置验证

```bash
ssh-channels-hub validate /path/to/config.toml
```

执行 `ssh-channels-hub validate --strict config.toml` 可让警告（包括跳板预检警告）导致验证失败。默认情况下，顶层、`[web]`、`[reconnection]` 和 `[auth.<alias>]` 中的未知键、去掉首尾空白后的空名称或重名，以及未被任何目标别名使用的认证配置都会产生警告。`[[channels]]` 中的未知键仍会报错，同一路由的重复反向 Unix 监听路径也会报错。

把配置路径作为位置参数放在 `validate` 后。验证在本机离线进行，成功只代表配置检查通过。SSH 登录、套接字路径是否空闲和应用响应还需启动后验证。

会做的检查:

- TOML 语法
- 每个 `channels[].hostname` 在 SSH config 里存在
- 该 alias 有 `HostName` 和 `User`
- 该 alias 有 `IdentityFile` 或 `[auth.<alias>].password` 二选一
- `direction` 取值合法
- 检查转发模式、端点格式和本地监听冲突，包括固定转发的 Unix Socket 路径
- 如果 channel 走 `ProxyJump`:每一跳的别名都已定义、有 `User` 和 `HostName`、能解析出密钥路径(显式 `IdentityFile`、`Host *` 全局，或唯一一个 `~/.ssh/id_*` 默认 key)
- 如果有 `ProxyJump`，还会做两项环境前置检查:
  - **失败**:跳板的 `IdentityFile` 文件确实不存在(键路径已解析但落不到磁盘)
  - **警告**:跳板主机在 `~/.ssh/known_hosts` 中没有对应记录(运行时会被严格校验拒绝)

输出会列出每个 channel 解析后的 `user@host:port` + 转发参数。

### 6. 配置错误参考

通用问题见 [故障排查](./troubleshooting.md)；本节仅解释配置校验和启动时的具体错误。

#### `Channel 'X' references host alias 'Y', but no Host Y block exists in ~/.ssh/config`

`channels[].hostname` 写的别名在 SSH config 里没对应 `Host` 块。检查拼写，或在 `~/.ssh/config` 添加该 alias。

#### `SSH config Host 'X' is missing HostName` / `User`

alias 的 `Host` 块里缺 `HostName` 或 `User`。补上即可。`User` 可以放在 `Host *` 里被继承。

#### `Host 'X' has no IdentityFile in SSH config and no [auth.X].password in config.toml`

二选一:在 `~/.ssh/config` 给该 host 加 `IdentityFile`，或在 `config.toml` 加 `[auth.X] password = "..."`。

#### `Channel host 'X' has 'ProxyCommand ...' which this tool does not understand`

`ProxyCommand` 仅兼容 `ssh <alias> -W %h:%p` 这一种写法(以及参数顺序换一下的 `ssh -W %h:%p <alias>`)。如果你的写法带其它选项(`-q`、`-o ...`)、用其它工具(`nc`、`socat`)或别的 ssh 子命令，本工具不会去解析。最干净的做法是升级到 OpenSSH 7.3+ 并改用 `ProxyJump <alias>`；不能升级的话，把 `ProxyCommand` 改写成上面那一种形态。

#### `Channel host 'X' has ProxyJump 'user@host:port' written as a raw target`

ProxyJump 写成了 `user@host:port` 的字面形式。在 `~/.ssh/config` 里为它建一个 `Host <alias>` 块(填好 `HostName / User / Port / IdentityFile`)，然后把 ProxyJump 的值换成那个 alias。

#### `ProxyJump alias 'X' ... has no IdentityFile and no default key ... exists`

跳板别名没有显式 `IdentityFile`,`Host *` 也没设默认，而 `~/.ssh/` 下没有 `id_ed25519 / id_ecdsa / id_rsa / id_dsa` 任何一个常见 key。给该跳板加 `IdentityFile`，或者把你常用的 key 改成上述任一标准文件名。

#### `ProxyJump alias 'X' ... multiple default keys exist`

跳板别名没有显式 `IdentityFile`，但 `~/.ssh/` 下存在多个默认 key。工具不会猜哪一把 key 应该用于跳板；在跳板的 `Host X` 块里补上明确的 `IdentityFile`。

#### `ProxyJump alias 'X' uses encrypted IdentityFile`

跳板不支持交互输入口令，请使用符合组织策略的专用无口令密钥。目标机可使用 `[auth.<alias>].passphrase`。

#### `SSH target key is not trusted; refusing`

按[主机密钥核验步骤](troubleshooting.md#缺少主机密钥记录)确认目标机指纹并记录密钥。

#### `SSH target host key changed; refusing`

目标 host 的主机密钥与已有记录不一致。先核实是否为预期变更，再删除旧记录（例如
`ssh-keygen -R <host>`）并重新写入。

#### `ProxyJump host not in known_hosts; refusing`

按[主机密钥核验步骤](troubleshooting.md#缺少主机密钥记录)独立核验跳板机。

#### `ProxyJump host key changed since last contact`

跳板主机的公钥与 `~/.ssh/known_hosts` 里记录的不一致 —— 可能是 MITM，也可能是跳板真的重装过。**先核实**(找运维确认指纹)，确认无误后把 `~/.ssh/known_hosts` 里的旧记录删掉(报错日志会带 line 行号)，让它重新被信任。

#### `invalid direction '...', expected "local->remote" or "remote->local"`

`direction` 只接受这两个字符串。注意是带箭头的 ASCII (`->`)，不是中文箭头或单破折号。

#### `Failed to read SSH config at <path>`

文件不存在或没读权限。检查路径(可在 `config.toml` 用 `ssh_config = "..."` 显式指定)。

#### 调试

```bash
ssh-channels-hub start --debug --config /path/to/config.toml
```

`--debug` 会打印每个 channel 解析过程、SSH 握手、重试等。
