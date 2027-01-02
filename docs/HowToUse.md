# Usage Guide / 使用教程

> English | [中文](#中文)

## English

[Install the CLI](../README.md#quickstart) first. **Local** means the machine running the hub. **Server** means the SSH target. For a test with no database, follow the [temporary website example](../examples/README.md#2-run-your-first-tunnel).

### Contents

1. [Local port forwarding](#1-local-port-forwarding-like-ssh--l)
2. [Remote port forwarding](#2-remote-port-forwarding-like-ssh--r)
3. [Common scenarios](#3-common-scenarios) · [Unix sockets](#36-unix-socket-forwarding) · [Proxies](#37-reverse-proxies)
4. [Managing multiple channels](#4-managing-multiple-channels)
5. [Monitoring tunnel health](#5-monitoring-tunnel-health)
6. [Troubleshooting](#6-troubleshooting)

---

### 1. Local port forwarding (like `ssh -L`)

Forward traffic from a local port through SSH to a remote destination. For
example: local `18080` -> remote `127.0.0.1:8080`.

#### 1.1 Configure `~/.ssh/config`

```text
Host remote-server
  HostName your-remote-server.com
  Port 22
  User your-username
  IdentityFile ~/.ssh/id_rsa
```

If the host has no `IdentityFile` or the key is encrypted, see
[1.4 Passwords and passphrases](#14-passwords-and-passphrases).

#### 1.2 Configure `config.toml`

With v0.12.0, run `schub init -c config.toml`, select `remote-server` and enter `web-service-tunnel`. Choose local forwarding, then enter `18080` and `8080`. Decline adding another channel and starting the daemon. The equivalent manual configuration follows.

```toml
[[channels]]
name      = "web-service-tunnel"
hostname  = "remote-server"     # matches Host remote-server in ~/.ssh/config
direction = "local->remote"
local     = "18080"
remote    = "8080"
```

This channel works with the default retry policy.

Default `config.toml` search order:

- Linux/macOS: `./config.toml` -> `$XDG_CONFIG_HOME/ssh-channels-hub/config.toml`
  (or `~/.config/ssh-channels-hub/config.toml` when `XDG_CONFIG_HOME` is unset or relative)
- Windows: `./config.toml` -> `%APPDATA%\ssh-channels-hub\config.toml`

Use `--config` to specify another path.

#### 1.3 Start the service

Run `ssh remote-server` and verify the host fingerprint with the administrator before accepting a new key. Check that the site responds at `127.0.0.1:8080` on the server, then run the following locally.

```bash
ssh-channels-hub hosts
ssh-channels-hub validate config.toml
ssh-channels-hub start -c config.toml
```

In a second local terminal, run `curl --noproxy '*' http://127.0.0.1:18080/`. Compare the response with the site on the server. Stop with Ctrl+C before switching to `start -D` for a daemon or `start --debug` for foreground diagnostics.

#### 1.4 Passwords and passphrases

`~/.ssh/config` cannot store passwords or passphrases. Add an
`[auth.<alias>]` table to `config.toml` when needed:

```toml
# Password authentication (no IdentityFile in SSH config)
[auth.remote-server]
password = "your-password"
```

Or, for an encrypted `IdentityFile`:

```toml
[auth.remote-server]
passphrase = "your-key-passphrase"
```

**`password` takes precedence over the SSH config `IdentityFile`.**

---

### 2. Remote port forwarding (like `ssh -R`)

Expose a service on this machine through a port on the SSH server. For example:
server port `8022` -> local `127.0.0.1:80`.

```toml
[[channels]]
name      = "expose-local-web"
hostname  = "remote-server"     # alias from ~/.ssh/config
direction = "remote->local"
remote    = "8022"              # server listens on 127.0.0.1:8022
local     = "80"                # connections reach local 127.0.0.1:80
```

After startup:

1. The client requests `tcpip-forward` and binds port `8022` on the server.
2. Connections to server port `8022` travel through SSH to local port `80`.
3. On the server, run `curl --noproxy '*' http://127.0.0.1:8022/`. Verify the actual listener address. OpenSSH's `GatewayPorts yes` can force wildcard binding. Use `no` or `clientspecified` to preserve loopback binding.

`ssh-channels-hub test` checks live status, local listeners and reverse registrations. Test `remote->local`
channels from the server side.

#### Access a fixed HTTPS/WSS service

Suppose the daemon can resolve and reach `api.internal.example:443`, and clients
run on the SSH server. Choose one of the following configurations; they use the
same listener port and should not be enabled together.
`edge-server` must be an alias in the daemon machine's `~/.ssh/config`.

**Option A: default TCP, with TLS handled by the client**

Use this for end-to-end TLS, mTLS, HTTP/2, or clients that already support
connecting through a tunnel while keeping the upstream hostname.

```toml
[[channels]]
name      = "https-tcp"
hostname  = "edge-server"
direction = "remote->local"
remote    = "5443"
local     = "api.internal.example:443"
# mode = "tcp" is the default
```

Run `ssh-channels-hub start` in the foreground on the local machine.
On the SSH server, test the tunnel:

```sh
curl --noproxy '*' --connect-to api.internal.example:443:127.0.0.1:5443 https://api.internal.example/v1
```

`--connect-to` changes the connection address while preserving the upstream
hostname for TLS verification, SNI and Host. WSS clients likewise need to
connect through the tunnel while preserving that hostname; how to configure
this depends on the client. Using `https://127.0.0.1:5443` directly may fail
certificate validation.

**Option B: HTTP gateway, with upstream TLS handled by the daemon**

Use this when clients should use loopback HTTP/WS URLs without configuring
upstream hostname mapping on the SSH server.

```toml
[[channels]]
name      = "https-gateway"
hostname  = "edge-server"
direction = "remote->local"
remote    = "5443"
local     = "https://api.internal.example"
mode      = "http-gateway"
```

The daemon must trust the upstream certificate through its native root store.
Set the SSH server's `GatewayPorts` to `no` or `clientspecified`, then start the
daemon with the chosen configuration. On the SSH server:

```sh
curl --noproxy '*' http://127.0.0.1:5443/v1
```

Connect a WebSocket client to `ws://127.0.0.1:5443/<actual-websocket-path>`,
replacing the placeholder with the application's endpoint. HTTP and WS share
this port and become HTTPS and WSS upstream. The host:port form
`local = "api.internal.example:443"` works too.

The gateway does not add a path prefix or rewrite application URLs.
For TLS, application URL and protocol limits, see the
[configuration reference](configuration.md#forwarding-modes).

---

### 3. Common scenarios

#### 3.1 Access a remote database

`~/.ssh/config`:

```text
Host db-server
  HostName db.example.com
  User admin
  IdentityFile ~/.ssh/id_rsa
```

`config.toml`:

```toml
[[channels]]
name      = "mysql-tunnel"
hostname  = "db-server"
direction = "local->remote"
local     = "3306"
remote    = "3306"
```

Then connect with `mysql -h 127.0.0.1 -P 3306`.

#### 3.2 Access a remote Web service

`~/.ssh/config`:

```text
Host web-server
  HostName web.example.com
  User deploy
  IdentityFile ~/.ssh/deploy_key
```

`config.toml`:

```toml
[[channels]]
name      = "web-tunnel"
hostname  = "web-server"
direction = "local->remote"
local     = "8080"
remote    = "80"
```

Open `http://127.0.0.1:8080` in a browser.

#### 3.3 Access Redis using an SSH password

`~/.ssh/config`:

```text
Host redis-server
  HostName redis.example.com
  User redis-user
```

`config.toml`:

```toml
[[channels]]
name      = "redis-tunnel"
hostname  = "redis-server"
direction = "local->remote"
local     = "6379"
remote    = "6379"

[auth.redis-server]
password = "your-password"
```

The password authenticates SSH. Run `redis-cli -h 127.0.0.1 -p 6379 PING` locally and supply Redis credentials separately if required.

#### 3.4 Share a tunnel on the LAN

```toml
[[channels]]
name      = "shared-tunnel"
hostname  = "remote-server"
direction = "local->remote"
local     = "192.168.1.10:18080"
remote    = "80"
```

Replace `192.168.1.10` with your LAN address and restrict the port to trusted clients. From another LAN device run `curl --noproxy '*' http://192.168.1.10:18080/`.

#### 3.5 Reach an internal host through `ProxyJump`

Define both the jump host and target as aliases in `~/.ssh/config`, then refer
to the jump alias from the target's `ProxyJump`. Separate multiple jumps with
commas, ordered from outermost to innermost.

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

`config.toml` does not need jump-host details:

```toml
[[channels]]
name      = "inner-db-tunnel"
hostname  = "inner-db"
direction = "local->remote"
local     = "3306"
remote    = "3306"
```

Result: local `127.0.0.1:3306` <-> `bastion` <-> `10.0.5.20:3306`.

Verify the fingerprint of each hop and the final target with their administrators before accepting keys. Log out after each check.

```bash
ssh bastion
ssh inner-db
```

`ssh-channels-hub validate` checks jump-host key files and `known_hosts`
entries before startup.

Limitations (see [configuration.md section 3.4](./configuration.md#34-where-host-information-comes-from)):

- `ProxyJump` values must be defined `Host` aliases, not raw
  `user@host:port` targets.
- Jump hosts support public-key authentication only, and their `IdentityFile`
  must not be passphrase-protected.
- A jump alias's own `ProxyJump` is not followed recursively. Put the complete
  ordered jump list on the target host.

---

#### 3.6 Unix socket forwarding

Use a Unix client. Check that the server serves HTTP on port 80 and the local machine on port 3000. Keep just one channel if you have only one site. The reverse channel requires the server to allow remote streamlocal forwarding.

Create a listener directory on each machine, for example with `mkdir -m 700 "$HOME/private"` for a new directory. Choose unused filenames. Replace `my-server` and the paths in `sockets.toml`. Use literal absolute paths including the actual home directory.

```toml
[[channels]]
name = "server-site"
hostname = "my-server"
direction = "local->remote"
local = "unix:/home/alice/private/site.sock"
remote = "127.0.0.1:80"

[[channels]]
name = "local-site"
hostname = "my-server"
direction = "remote->local"
local = "127.0.0.1:3000"
remote = "unix:/home/bob/private/web.sock"
```

Validate and start locally.

```sh
ssh-channels-hub validate sockets.toml
ssh-channels-hub start -c sockets.toml
```

- In another local shell, `curl --noproxy '*' --unix-socket /home/alice/private/site.sock http://localhost/` should return the server site.
- On the server, `curl --noproxy '*' --unix-socket /home/bob/private/web.sock http://localhost/` should return the local site.

Stop with Ctrl+C. The hub cleans up its local listener. Check the remote path on the server before reusing it. See [more socket combinations](../examples/README.md#unix-sockets).

#### 3.7 Reverse proxies

Use [SOCKS5, HTTP or mixed](../examples/README.md#4-use-the-local-network-from-the-server) to let a server application choose the destination. Omit `local`. For a proxy already running on this machine, use a fixed forward to its port. For a single HTTPS origin, see [gateway and passthrough](#access-a-fixed-httpswss-service). Built-in proxies have no authentication. Use a trusted server and verify the bind address.

### 4. Managing multiple channels

With v0.13.0, define `my-server` in your SSH configuration and save this group to a new `project.toml`.

```toml
[hosts.my-server]
postgres = { L = "auto:5432" }
preview = { R = "18080:3000", enabled = false }
```

```sh
schub -c project.toml list --all
schub -c project.toml enable preview
schub -c project.toml config expand
schub -c project.toml disable preview
schub -c project.toml validate
```

Changes take effect on the next start. Restart a running service with the same `-c project.toml`. Keep the original file because expansion omits authentication overrides. The next example uses classic syntax in a separate file.

```toml
# server1 and server2 are defined in ~/.ssh/config

[[channels]]
name      = "db-tunnel"
hostname  = "server1"
direction = "local->remote"
local     = "3306"
remote    = "3306"

[[channels]]
name      = "web-tunnel"
hostname  = "server2"
direction = "local->remote"
local     = "8080"
remote    = "80"

[[channels]]
name      = "redis-tunnel"
hostname  = "server1"           # channels can reuse an alias
direction = "local->remote"
local     = "6379"
remote    = "6379"

# server2 uses password authentication
[auth.server2]
password = "password2"

[reconnection]
max_retries = 0
initial_delay_secs = 1
max_delay_secs = 30
use_exponential_backoff = true
```

- Channels are grouped by SSH route at startup.
- Compatible channels with the same target, SSH port, user, authentication and `ProxyJump` chain share a session. Conflicting nonzero remote TCP ports use separate sessions. Duplicate remote socket paths on the same route are rejected.
- Different SSH routes run independently. Handshakes are serialized globally
  to avoid reconnection storms.
- `status` reports each channel's current health.

---

#### 4.1 Give B access to C through A

A runs the hub and opens SSH connections to B (`my-server`) and C (`other-server`). Save this in a separate file on A.

```toml
[hosts.my-server]
web = { R = "18080:8080", via_ssh = "other-server" }
```

On B connect to `127.0.0.1:18080`. C opens `127.0.0.1:8080`. To reach a different host from C, use `R = "18080:app.internal:8080"`. A needs no intermediate listening port. Follow the [three-machine test](../examples/README.md#ssh-relay-through-two-servers).

### 5. Monitoring tunnel health

`status` reports each channel's health, not only whether the manager is running:

| Status | Meaning |
|---|---|
| `Connected` | The SSH session is authenticated and the local listener or remote registration is active. |
| `Connecting #n` | Connection attempt number `n` is in progress. |
| `Reconnecting #n` | The previous connection ended and attempt `n` is waiting in backoff; the latest error is included. |
| `Failed` | A permanent authentication, host-key, or channel error stopped retries. |
| `Stopped` | The service has not started or has stopped. |

Connected confirms listener setup. Check the service with a real request. Shared channels repeat session-level relay counts, RTT, negotiated algorithms and last disconnect. Count each session once. A missing RTT means no current sample.

#### 5.1 One-time status

```sh
schub status
schub status --failed
schub status web-service-tunnel
schub status --verbose
schub status --json --require-all
```

Replace the name from section 1 with your own. Use `--failed` to find failed or reconnecting channels and degraded gateways. A name expands one channel, while `--verbose` expands all. Scripts should read JSON. Filters leave `ready` and `--require-all` service-wide.

Compare the saved configuration in `schub list` with the live service in `schub status`. Run `schub doctor --json` and inspect each failed check’s `advice.code`. For `PORT_IN_USE`, choose another port or set the local listener to `0` and run `schub port web-service-tunnel` after connection.

#### 5.2 Watch mode

```bash
ssh-channels-hub status --watch          # refresh every 2 seconds
ssh-channels-hub status -w -n 5          # every 5 seconds
ssh-channels-hub status -w -n 1          # minimum: every second
```

- ANSI control sequences redraw the status in place.
- `Ctrl+C` exits and restores the terminal.
- If the daemon is not running, watch mode keeps polling. Start it with
  `start -D` in another terminal to observe state changes.

Windows requires an ANSI-capable terminal such as Windows Terminal or
PowerShell 7+.

---

### 6. Troubleshooting

See [Troubleshooting](./troubleshooting.md#english) for connection,
authentication, `known_hosts`, port, and forwarding problems.

---

### Related documentation

- [Configuration reference](./configuration.md) - fields and examples
- [Troubleshooting](./troubleshooting.md#english) - common problems and commands
- [Connection testing](./testing.md) - verify channel operation
- [Architecture](./architecture.md) - system design
- [Workflow](./workflow.md) - startup, reconnection, and shutdown

## 中文

先按[中文 README](../README-zh.md) 安装 CLI。**本机**运行 Hub，**远端**是 SSH 目标服务器。没有现成的服务也可以从[临时网站示例](../examples/README-zh.md#2-第一次运行)开始。

### 目录

1. [端口转发(本地)](#1-端口转发本地---类-ssh--l)
2. [远程端口转发](#2-远程端口转发类-ssh--r)
3. [常见场景](#3-常见场景) · [Unix Socket](#36-unix-socket-转发) · [反向代理](#37-反向代理)
4. [多 channels 管理](#4-多-channels-管理)
5. [实时监控隧道健康](#5-实时监控隧道健康)
6. [故障排查](#6-故障排查)

---

### 1. 端口转发(本地) - 类 `ssh -L`

把本地端口的流量经 SSH 隧道转发到远程目标。例如:本地 `18080` → 远程 `127.0.0.1:8080`。

#### 1.1 配置 `~/.ssh/config`

```
Host remote-server
  HostName your-remote-server.com
  Port 22
  User your-username
  IdentityFile ~/.ssh/id_rsa
```

如果该 host 没有 `IdentityFile`(密码登录)，或者 `IdentityFile` 受 passphrase 保护，见 [§1.4 密码与 passphrase](#14-密码与-passphrase)。

#### 1.2 配置 `config.toml`

使用 v0.12.0 的 `schub init -c config.toml`，选择 `remote-server`，输入 `web-service-tunnel`，选择本地转发，依次输入 `18080`、`8080`。先不添加其他通道，也不启动。以下是等效的手写配置。

```toml
[[channels]]
name      = "web-service-tunnel"
hostname  = "remote-server"     # ← 对应 ~/.ssh/config 里的 `Host remote-server`
direction = "local->remote"
local     = "18080"
remote    = "8080"
```

以上配置即可运行。省略 `[reconnection]` 时使用默认重连策略。

`config.toml` 默认查找顺序:

- Linux/macOS: `./config.toml` → `$XDG_CONFIG_HOME/ssh-channels-hub/config.toml`(未设置或为相对路径时使用 `~/.config/ssh-channels-hub/config.toml`)
- Windows: `./config.toml` → `%APPDATA%\ssh-channels-hub\config.toml`

也可用 `--config` 显式指定。

#### 1.3 启动

首次登录时，运行 `ssh remote-server`，向管理员核对指纹后再接受主机密钥。先在远端确认 `127.0.0.1:8080` 上的 Web 服务可访问，再回到本机运行以下命令。

```bash
ssh-channels-hub hosts
ssh-channels-hub validate config.toml
ssh-channels-hub start -c config.toml
```

在本机另一个终端运行 `curl --noproxy '*' http://127.0.0.1:18080/`，响应应与远端服务一致。按 Ctrl+C 停止后，可改用 `start -D` 后台运行，或用 `start --debug` 前台排查。

#### 1.4 密码与 passphrase

`~/.ssh/config` 存不了密码 / passphrase。需要时在 `config.toml` 加 `[auth.<alias>]`:

```toml
# 密码登录(SSH config 无 IdentityFile)
[auth.remote-server]
password = "your-password"
```

如果 `IdentityFile` 受 passphrase 保护:

```toml
[auth.remote-server]
passphrase = "your-key-passphrase"
```

**`password` 优先于 SSH config 的 `IdentityFile`** —— 一旦填写就走密码登录。

---

### 2. 远程端口转发(类 `ssh -R`)

把**本机**服务暴露到**远程服务器**的端口。例如:服务器 `8022` 端口 → 本机 `127.0.0.1:80`。

```toml
[[channels]]
name      = "expose-local-web"
hostname  = "remote-server"     # ~/.ssh/config 里的别名
direction = "remote->local"
remote    = "8022"              # 服务器在 127.0.0.1:8022 绑定监听
local     = "80"                # 收到连接桥接到本机 127.0.0.1:80
```

启动后:

1. 工具向服务器发 `tcpip-forward`，在服务器上绑定 `8022`
2. 任何对「服务器:8022」的连接，流量经 SSH 隧道到本机 `127.0.0.1:80`
3. 在远端执行 `curl --noproxy '*' http://127.0.0.1:8022/`，并核对实际监听地址。OpenSSH 的 `GatewayPorts yes` 可能会强制监听所有接口。要保留回环绑定，请使用 `no` 或 `clientspecified`。

`ssh-channels-hub test` 检查运行状态、本机监听和反向注册，反向转发需在远端实际请求。

#### 访问固定的 HTTPS/WSS 服务

假设 daemon 能解析并访问 `api.internal.example:443`，客户端运行在 SSH 服务器上。
以下配置二选一，它们使用相同监听端口，不应同时启用。
`edge-server` 须是 daemon 所在机器的 `~/.ssh/config` 中的 alias。

**方式 A：默认 TCP，由客户端处理 TLS**

适用于端到端 TLS、mTLS、HTTP/2，或客户端已经支持通过隧道连接并保留上游域名的场景。

```toml
[[channels]]
name      = "https-tcp"
hostname  = "edge-server"
direction = "remote->local"
remote    = "5443"
local     = "api.internal.example:443"
# 默认 mode = "tcp"，可省略
```

使用该配置运行 `ssh-channels-hub start`，然后在 SSH 服务器上验证：

```sh
curl --noproxy '*' --connect-to api.internal.example:443:127.0.0.1:5443 https://api.internal.example/v1
```

`--connect-to` 只改变连接地址，保留上游域名用于 TLS 证书校验、SNI 和 Host。
WSS 客户端也需要通过隧道连接并保留该域名，具体配置取决于客户端。
直接访问 `https://127.0.0.1:5443` 可能无法通过证书校验。

**方式 B：HTTP gateway，由 daemon 处理上游 TLS**

适用于希望客户端使用 loopback HTTP/WS URL，且无需在 SSH 服务器上配置上游域名映射的场景。

```toml
[[channels]]
name      = "https-gateway"
hostname  = "edge-server"
direction = "remote->local"
remote    = "5443"
local     = "https://api.internal.example"
mode      = "http-gateway"
```

daemon 须通过系统根证书信任上游证书。将 SSH 服务器的 `GatewayPorts` 设为
`no` 或 `clientspecified`，再使用所选配置启动 daemon。在 SSH 服务器上执行：

```sh
curl --noproxy '*' http://127.0.0.1:5443/v1
```

WebSocket 客户端连接 `ws://127.0.0.1:5443/<实际的WebSocket路径>`，
将占位路径替换为应用的真实端点。HTTP 和 WS 共用此端口，上游分别使用 HTTPS 和 WSS。
也可写为 `local = "api.internal.example:443"`。

Gateway 不添加路径前缀，也不改写应用 URL。
TLS、应用 URL 与协议限制见[配置参考](configuration.md#转发模式)。

---

### 3. 常见场景

#### 3.1 访问远程数据库

`~/.ssh/config`:
```
Host db-server
  HostName db.example.com
  User admin
  IdentityFile ~/.ssh/id_rsa
```

`config.toml`:
```toml
[[channels]]
name      = "mysql-tunnel"
hostname  = "db-server"
direction = "local->remote"
local     = "3306"
remote    = "3306"
```

之后 `mysql -h 127.0.0.1 -P 3306` 即连到远程 MySQL。

#### 3.2 访问远程 Web 服务

`~/.ssh/config`:
```
Host web-server
  HostName web.example.com
  User deploy
  IdentityFile ~/.ssh/deploy_key
```

`config.toml`:
```toml
[[channels]]
name      = "web-tunnel"
hostname  = "web-server"
direction = "local->remote"
local     = "8080"
remote    = "80"
```

浏览器访问 `http://127.0.0.1:8080`。

#### 3.3 通过 SSH 密码登录访问 Redis

`~/.ssh/config`:
```
Host redis-server
  HostName redis.example.com
  User redis-user
```

`config.toml`:
```toml
[[channels]]
name      = "redis-tunnel"
hostname  = "redis-server"
direction = "local->remote"
local     = "6379"
remote    = "6379"

[auth.redis-server]
password = "your-password"
```

此处密码用于 SSH 登录。在本机用 `redis-cli -h 127.0.0.1 -p 6379 PING` 验证。Redis 如需认证，请另行提供凭证。

#### 3.4 暴露给局域网

```toml
[[channels]]
name      = "shared-tunnel"
hostname  = "remote-server"
direction = "local->remote"
local     = "192.168.1.10:18080"
remote    = "80"
```

将 `192.168.1.10` 替换为本机局域网 IP，用防火墙限制访问来源。在另一台可信设备运行 `curl --noproxy '*' http://192.168.1.10:18080/`。

#### 3.5 通过跳板访问内网 host(ProxyJump)

跳板和目标都写成 `~/.ssh/config` 的 `Host` 别名，在目标的 `ProxyJump` 字段引用跳板别名。多跳就用逗号串起来(顺序从外到内)。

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

`config.toml` 不用感知跳板，跟普通 channel 一样写:

```toml
[[channels]]
name      = "inner-db-tunnel"
hostname  = "inner-db"
direction = "local->remote"
local     = "3306"
remote    = "3306"
```

效果:本机 `127.0.0.1:3306` ⇄ `bastion` ⇄ `10.0.5.20:3306`。

用可信渠道分别核对跳板和目标机指纹，再接受密钥。每次验证后退出登录。

```bash
ssh bastion
ssh inner-db
```

`ssh-channels-hub validate` 会前置检查每个跳板的 IdentityFile 是否存在、`known_hosts` 是否已有条目，提早暴露问题。

**限制速览**(完整说明见 [configuration.md §3.4 「ProxyJump 限制」](./configuration.md#34-host-info-从哪里来)):

- `ProxyJump` 的值必须是已经定义的 `Host` 别名，**不接受**原始的 `user@host:port` 形式。
- 跳板仅支持 **publickey 认证**；`IdentityFile` 不能被 passphrase 加密(守护进程没法交互输入)。
- 跳板别名自己的 `ProxyJump` 不会递归生效；要多级跳板，把所有跳板按顺序写进**目标 host** 的 `ProxyJump`。

---

#### 3.6 Unix Socket 转发

本例在 Unix 客户端运行。先确认远端 80 端口和本机 3000 端口各有一个 HTTP 服务。如果只准备了一个服务，保留对应通道即可。反向通道需要服务器允许远端 streamlocal 转发。

在两台机器上分别准备监听目录。新建目录可用 `mkdir -m 700 "$HOME/private"`。选择未被占用的文件名。将下列配置保存为 `sockets.toml`，替换 `my-server` 和两端的路径。TOML 里要写完整的绝对路径，不能用 `~` 或环境变量代替家目录。

```toml
[[channels]]
name = "server-site"
hostname = "my-server"
direction = "local->remote"
local = "unix:/home/alice/private/site.sock"
remote = "127.0.0.1:80"

[[channels]]
name = "local-site"
hostname = "my-server"
direction = "remote->local"
local = "127.0.0.1:3000"
remote = "unix:/home/bob/private/web.sock"
```

在本机验证并启动。

```sh
ssh-channels-hub validate sockets.toml
ssh-channels-hub start -c sockets.toml
```

- 在本机另开终端运行 `curl --noproxy '*' --unix-socket /home/alice/private/site.sock http://localhost/`，应看到远端网站。
- 在远端运行 `curl --noproxy '*' --unix-socket /home/bob/private/web.sock http://localhost/`，应看到本机网站。

按 Ctrl+C 停止。Hub 会清理自己创建的本机监听文件。再次使用远端路径前，请在服务器上检查是否有残留。其他组合见[套接字示例](../examples/README-zh.md#unix-socket)。

#### 3.7 反向代理

需要由远端应用选择目标时，使用[内置 SOCKS5、HTTP 或混合代理](../examples/README-zh.md#4-让远端使用本机网络)，省略 `local`。本机已有代理时，直接固定转发其端口。只访问一个 HTTPS 站点时，参见[网关和透传](#访问固定的-httpswss-服务)。内置代理没有身份认证，请使用可信服务器并核对实际监听地址。

### 4. 多 channels 管理

v0.13.0 支持按 SSH 别名分组。将以下内容保存为新的 `project.toml`，确保 `my-server` 已在 SSH 配置中定义。

```toml
[hosts.my-server]
postgres = { L = "auto:5432" }
preview = { R = "18080:3000", enabled = false }
```

```sh
schub -c project.toml list --all
schub -c project.toml enable preview
schub -c project.toml config expand
schub -c project.toml disable preview
schub -c project.toml validate
```

配置修改在下次启动时生效。服务运行期间用相同的 `-c project.toml` 重启。展开结果不含认证覆盖配置，请勿用它覆盖原文件。以下为传统写法的独立示例。

```toml
# ~/.ssh/config 里已配好 server1 / server2

[[channels]]
name      = "db-tunnel"
hostname  = "server1"
direction = "local->remote"
local     = "3306"
remote    = "3306"

[[channels]]
name      = "web-tunnel"
hostname  = "server2"
direction = "local->remote"
local     = "8080"
remote    = "80"

[[channels]]
name      = "redis-tunnel"
hostname  = "server1"           # 多个 channel 可复用同一 alias
direction = "local->remote"
local     = "6379"
remote    = "6379"

# server2 是密码登录
[auth.server2]
password = "password2"

[reconnection]
max_retries = 0
initial_delay_secs = 1
max_delay_secs = 30
use_exponential_backoff = true
```

- 所有 channels 在 `start` 时按 SSH 路由分组
- 目标、SSH 端口、用户、认证和跳板链一致的兼容通道共享会话。冲突的非零远端 TCP 端口会拆分到不同会话。同一路由上的重复远端套接字监听会被拒绝。
- 不同 SSH 路由独立运行；握手全局串行，避免重连风暴
- `status` 可查看每条 channel 的实时健康度(下一节)

---

#### 4.1 由 A 中转，让 B 访问 C

在 A 上运行服务，分别登录 B（`my-server`）和 C（`other-server`）。在 A 上将以下配置保存为独立文件。

```toml
[hosts.my-server]
web = { R = "18080:8080", via_ssh = "other-server" }
```

在 B 上访问 `127.0.0.1:18080`，C 会连接自己的 `127.0.0.1:8080`。要让 C 连接另一台主机，可改用 `R = "18080:app.internal:8080"`。A 无需开放中间监听端口。详见[三机验证步骤](../examples/README-zh.md#ssh-中转)。

### 5. 实时监控隧道健康

`status` 会打印每条 channel 的当前健康状态，而不是简单的「manager 是否起来」:

| 状态 | 含义 |
|---|---|
| `Connected` | SSH 会话已认证、本地 listener 已 bind / `tcpip-forward` 已注册 —— 真正在转发流量 |
| `Connecting #n` | 第 n 次连接尝试还在进行(认证、建链) |
| `Reconnecting #n` | 上一次断了，正在 backoff 窗口里等待第 n 次重试；后面会附最近一次失败原因 |
| `Failed` | 认证、Host Key 或 channel 配置等永久错误；不会自动重试 |
| `Stopped` | 没启动或已停止 |

Connected 表示监听已就绪。目标应用仍需实际请求验证。同一会话的各通道会重复显示该会话的活跃连接数、RTT、协商算法和上次断线原因，统计时只计一次。RTT 缺失表示暂时没有样本。

#### 5.1 一次性查看

```sh
schub status
schub status --failed
schub status web-service-tunnel
schub status --verbose
schub status --json --require-all
```

上面的名称来自第 1 节，请替换为实际通道名。`--failed` 只显示失败、重连中或网关降级的通道。指定名称可查看单条通道详情，`--verbose` 展开全部通道。脚本请读取 JSON，筛选不会改变全局 `ready` 和 `--require-all`。

排查时先比较 `schub list` 的文件内容与运行中的 `schub status`。运行 `schub doctor --json` 查看失败检查项的 `advice.code`。例如出现 `PORT_IN_USE` 时，改用空闲端口或把本地监听设为 `0`，连接后用 `schub port web-service-tunnel` 查询端口。

#### 5.2 常驻监控

调试一条不稳定的隧道、或想观察重连恢复过程时:

```bash
ssh-channels-hub status --watch          # 每 2 秒刷新一次
ssh-channels-hub status -w -n 5          # 每 5 秒
ssh-channels-hub status -w -n 1          # 最快每秒
```

行为:

- 用 ANSI 清屏在原地重画，刷新感像 `watch(1)`。
- `Ctrl+C` 退出，终端恢复正常。
- 如果 daemon 还没起来，会一直显示「Service is not running」并持续轮询 —— 你可以在另一个终端 `start -D` 然后回这边看 `Stopped → Connecting → Connected` 的变化。

注意:Windows 上需要支持 ANSI 转义的终端(Windows Terminal / PowerShell 7+)，老的 `cmd.exe` 会看到追加输出而不是原地刷新。

---

### 6. 故障排查

常见连接、认证、`known_hosts`、端口和转发问题统一见
[故障排查](./troubleshooting.md#中文)。

---

### 相关文档

- [配置文档](./configuration.md#中文) - 详细字段说明与示例
- [故障排查](./troubleshooting.md#中文) - 常见问题及处置命令
- [连接测试](./testing.md#中文) - 验证 channel 是否正常工作
- [架构设计](./architecture.md#中文) - 系统整体设计
- [工作流程](./workflow.md#中文) - 启动 / 重连 / 关闭流程
