# Workflows / 工作流程文档

> English | [中文](#中文)

## English

### Short forms

In v0.13.0, use `host` as an alias for `hostname`. Bare port integers bind or connect on 127.0.0.1. Use `"auto"` on the listening side for port zero. TCP destination ports must be nonzero, including quoted ports. Ordinary TCP still requires an explicit direction unless you specify `L` or `R`.

```toml
[[channels]]
name = "database"
host = "my-server"
L = "auto:5432"
```

`L` listens locally and `R` remotely. The CLI flags `-L` and `-R` share the grammar. A single port uses the same port on both ends. Two ports give listener then destination. Longer forms use `[BIND:]PORT:HOST:PORT`, with brackets around IPv6. Keep explicit fields for Unix sockets. Do not combine a shortcut with another shortcut or with direction, local or remote.

For a reverse proxy, replace the L line with `socks5 = 1080`, `http = 8080` or `mixed = 7890`. These request loopback only. Check server GatewayPorts before use. With explicit fields, proxy and HTTP gateway modes imply reverse forwarding. An HTTP gateway also accepts `R = "8080:api.example.com:443"` with `mode = "http-gateway"`.

#### SSH relay

In an existing file on A, `schub add web --host my-server -R 18080:8080 --via-ssh other-server` creates a reverse TCP listener on B with C as the dialer. `wait` requires registration on B and an authenticated session to C. `port` reports B’s port once ready. `doctor` checks both credentials and first hops, skipping the target on C. `status --json` includes `relay.via_ssh` and `relay.target`. Test the application from B separately. If C disconnects, new requests fail until C reconnects. No local fallback occurs.

### 1. Process startup

```text
Parse CLI
  -> initialize tracing
  -> resolve config.toml and SSH config paths
  -> dispatch the selected command
```

`--debug` selects verbose logging. `--config` disables default config-file
discovery and uses the supplied path.

### 2. Command workflows

#### `completions`

Both executable names share one CLI. `schub completions bash` writes a script for
`schub` before logging or configuration lookup. Use `ssh-channels-hub completions bash`
for the full command name. Zsh, Fish and PowerShell are supported too.

#### `start`

```text
Load and resolve configuration
  -> create ServiceManager and check local TCP ports
  -> resolve aliases and reject duplicate reverse Unix paths
  -> group compatible channels by SSH route
  -> start one SshManager per group
  -> start the optional Web page, then IPC
  -> write runtime PID and port files
  -> wait for Ctrl+C or IPC stop
  -> cancel the service, stop managers and clean up runtime files
```

SSH setup runs asynchronously. Check `status` for each channel after startup. A Unix bind error can leave sibling routes running. The detached child signals readiness through a private stderr pipe after publishing the IPC port. Startup errors reach the parent. The startup handshake times out after 15 seconds. Use `start --debug` in the foreground for diagnostics.

#### `stop`

The client reads the instance port file next to the config and requests cancellation over loopback TCP. The client checks the acknowledgment and waits for runtime file cleanup and the instance lock to be released. Shutdown has a 15-second deadline. If a legacy service acknowledges shutdown without holding the instance lock, the command reports unconfirmed shutdown and skips automatic restart. Verify that the old process has exited before starting again. A refused connection permits stale file cleanup only when the instance lock is free.

#### `restart`

The client checks the config, SSH aliases, jump prerequisites and route conflicts before stopping the old service. It waits for shutdown before launching the replacement. Runtime failures such as occupied ports can still prevent startup. Each filename selects its own instance in the same directory. The default `config.toml` keeps `ssh-channels-hub.{lock,pid,port,web.port}`. Other names use `ssh-channels-hub-<SHA256 of filename>` as the prefix. Use the same filename and spelling for all commands. Symlink aliases have separate identities. The empty lock stays in place after shutdown. Stop custom-config daemons with the old binary before upgrading.

#### `status`

The command queries IPC for the service state and per-channel snapshots. It
prints one compact row per channel with the live listener when known. Remote
listener addresses reflect the requested host. Use `status NAME` for a unique
channel or `status --verbose` for full details. `--failed` selects failed and
reconnecting channels plus degraded gateways. The filters work with watch
and JSON, leaving readiness and the summary service-wide. Missing or duplicate
names fail a one-shot query and produce an error frame in watch mode.
In the detailed view, connected rows also show the shared relay count, RTT, negotiated algorithms
and previous disconnect reason.
`--watch` repeats the query at the configured interval.

Use `127.0.0.1:0` on the listening side (local for direct, remote for reverse). After connection, `ssh-channels-hub port NAME` prints the allocated TCP port. Missing, ambiguous, disconnected and Unix listeners return an error. Query again after reconnecting. The SSH server can override the requested bind address.

#### `validate`

The command parses TOML, resolves every SSH alias and auth method, validates
directions and endpoints, and performs jump-host key-file and `known_hosts`
preflight checks without starting listeners. It checks reverse Unix path conflicts during route grouping. Use `validate --strict` to treat warnings as errors.

Failed `validate`, `test` and `doctor` reports include `advice` (`code`, `field`, `hint`) and `help_url` in JSON. Failed `doctor` checks and status snapshot errors also include `advice`. Match `code` in scripts. Human hints may change.

#### `init`

Run `schub init -c project.toml` to select SSH aliases, name channels and choose local forwarding, reverse forwarding, an HTTP gateway or remote SOCKS5. Enter a port for loopback or `host:port`. Use `0` for an assigned listener port. Local TCP probes are snapshots. Remote binds are checked at startup. The wizard limits unauthenticated SOCKS5 to loopback. Check the server’s `GatewayPorts` policy too. Add more channels before saving. EOF before confirmation cancels creation. Existing files are never replaced.

Use `--ssh-config FILE` for a custom SSH file. The wizard saves its absolute path. It checks routing without attempting a login. If a target lacks `IdentityFile`, configure credentials manually before starting. Otherwise startup is optional and defaults to no.

#### Editing channels

Channels default to `enabled = true`. Run `schub disable NAME` to retain a definition while excluding it from SSH resolution, listener checks, diagnostics and readiness on the next start. Structural validation and name checks still apply to disabled entries. IPC avoids their fixed local TCP ports, and diagnostics still check for stale IPC metadata pointing to those ports. Use `schub list --all` to inspect both states. `schub enable NAME` validates the active configuration before saving. Neither command changes a live service. Restart with the same configuration path to apply changes. A service with no active channels is not ready.

Use `[hosts.prod]` and `db = { L = "auto:5432" }` or write `[hosts.prod.db]` with `L = "auto:5432"` on the next line. Quote keys containing dots, for example `[hosts."prod.example"."db.primary"]`. The keys supply the SSH alias and channel name. Do not repeat either inside the definition. Any `[hosts]` table, even an empty one, requires globally unique names across both formats. With only `[[channels]]`, `validate` warns about duplicate names and `validate --strict` rejects them. Editing a channel by name requires a unique match. Classic channels come first, then hosts and their channels in declaration order.

`schub config expand` prints normalized TOML with configuration defaults such as `enabled = true`. Runtime defaults such as the 300-second HTTP gateway response header timeout remain implicit when omitted. Use `--json` for scripts. This offline preview omits all `[auth]` overrides, so keep the original file. It does not check SSH aliases. Run `validate` separately. When a hosts table exists, `add` writes into the relevant group. The editor supports inline channel definitions and nested channel tables. Edit inline host containers manually.

```sh
schub list --json
schub add db --host prod -L 0:localhost:5432
schub add preview --host prod -R 8080:localhost:3000
schub remove preview
```

Pass `-c FILE` to select an existing file. List shows enabled definitions offline by default. Add validates SSH aliases and routes. Use `[BIND:]PORT:HOST:PORT` with bracketed IPv6. The default bind is loopback. The listener comes first for both directions. Remove immediately deletes a single exact match and leaves auth settings alone.

Edit commands require writable regular files with `[[channels]]` or host tables. Edit inline arrays manually. Changes replace the file atomically and take effect on the next start or restart. Symlinks are refused. On Unix you must own the file and its hard link count must be one. On Unix the replacement is private to the owner. On Windows the editor does not set an owner-only ACL.

#### `doctor`

Run `ssh-channels-hub doctor -c config.toml` before starting or while the service is running.
For automation use `ssh-channels-hub doctor --json --timeout 5`. The positive timeout
in seconds caps each network probe separately. Existing shorter IPC and listener limits still apply.
Only diagnose trusted configurations. These checks open connections to configured destinations.

- Validate the configuration and jump prerequisites. Check passwords for presence and decode local identity files, including jump keys. No SSH login is attempted and no host keys are added.
- Open one TCP connection per distinct first hop (the first jump when configured). This cannot verify the SSH protocol, later hops or whether the server accepts the credentials.
- With a live service, use the same matching, registration and listener checks as `test`. Without IPC metadata, briefly bind local TCP listeners and inspect Unix socket paths and private directories without creating files. Remote registration is skipped. Invalid or stale IPC metadata fails the report.
- Connect to fixed reverse destinations locally via TCP or Unix socket. For an HTTP gateway, verify the TLS handshake and certificate without sending an HTTP request. Remote destinations and client-selected proxy targets are skipped.

The JSON report includes `ok`, `warnings`, `errors` and `channels`. Each channel has
`name`, `ok` and `checks` with `check`, `status` (`pass`, `fail`, `skip`) and `message`.
Failures exit nonzero. Warnings and skips do not prove end-to-end application readiness.

#### `generate`, `hosts`, and `test`

- `generate` writes a commented template to a new file. Replacing a regular file requires `--force`.
- `hosts` reports which aliases are supported and why.
- `test` requires a live IPC snapshot. Each configured channel must match a connected row. Local listeners are probed without payload. Reverse channels report registration only.

### 3. SSH route startup

```text
SshManager::start
  -> mark channels Connecting
  -> acquire the global handshake permit
  -> connect and authenticate each ProxyJump hop
  -> connect to the target through the resulting stream
  -> verify the target host key
  -> authenticate the target
  -> register all channel services on the shared session
```

Host keys are checked against `~/.ssh/known_hosts`. Unknown or changed keys are
permanent failures, and the error includes a remediation command for the CLI
and Web page.

### 4. Forwarding workflows

#### `local->remote` (`ssh -L`)

```text
Bind local TcpListener or UnixListener
  -> mark channel Connected
  -> accept a local connection
  -> open direct-tcpip or direct-streamlocal to the remote endpoint
  -> copy bytes in both directions
  -> close the SSH channel when the stream ends
```

Direct opens run concurrently. Both directions share 1024 slots per SSH session.
Excess connections are rejected. A direct open times out after 15 seconds.
Late replies are drained for up to 45 more seconds before route recovery.

#### `remote->local` (`ssh -R`)

```text
Request tcpip-forward or streamlocal-forward on the server
  -> record the actual remote bind port or socket path
  -> mark channel Connected
  -> receive a forwarded-tcpip or forwarded-streamlocal callback
  -> connect to the configured local endpoint
  -> copy bytes in both directions
```

In `http-gateway` mode, the callback instead passes the SSH stream to the HTTP
gateway module, which makes streaming HTTP/1.1 requests to the fixed HTTPS
upstream and relays WebSocket bytes bidirectionally after a successful upgrade.
The first gateway connection or response header deadline to expire returns 504.
Neither applies to a streaming response body or upgraded WebSocket.

Remote forwards with conflicting nonzero bind ports are separated into
different sessions so callbacks can be routed unambiguously.

### 5. Reconnection

```text
Retryable connection/session failure
  -> mark channels Reconnecting
  -> wait using configured backoff plus jitter
  -> serialize the next SSH handshake
  -> rebuild the session and all channel services
```

`max_retries = 0` removes the count limit. The optional `max_total_delay_secs`
budget resets per cycle and includes jitter but excludes connection time. After a finite cycle
is exhausted, recovery continues with a second jittered exponential backoff
capped at 60 seconds before jitter. A successful session resets both levels.

Authentication, host-key, and permanent channel errors are marked `Failed`
instead of being retried.

### 6. Status delivery

Each `SshManager` updates shared per-channel health cells. `ServiceManager`
aggregates snapshots for two consumers:

- Only HTTP gateways report `channels[].activity.gateway`. Each completed upstream attempt through headers increments `requests`. Local rejections, cancellations before headers, body errors and subsequent WebSocket frames are excluded. Transport or protocol errors, timeouts and HTTP 5xx increment `failures` and set `health` to `degraded`. Other HTTP responses, including 4xx, set it to `healthy`. Before the first result it is `unknown`.
- `last_status` is the latest valid upstream HTTP code or null on gateway failure. `last_latency_ms` includes setup and upload through headers or failure. `last_observed_unix_secs` dates this observation. `last_error` retains the latest failure category or `http_503`-style code after recovery. These passive observations survive reconnects, reset on restart and do not affect readiness.
- Read `channels[].activity.sent_bytes` and `received_bytes` from the hub’s perspective. The last eight `events` appear oldest first, with `health` and `unix_secs` (seconds since the Unix epoch). Restarting clears activity.
- `status --json` reports state, ready, error and channels. Watch mode emits one object per line. For a single check use `status --require-all`. Readiness requires a running service and a nonempty set of connected channels with no failures or pending connections.
- `wait --timeout 30` polls until ready or exits nonzero on timeout. Add `--channel NAME` for one unambiguous channel. Readiness does not verify upstream applications.
- `validate --json` and `test --json` print ok, warnings, errors and channels. Check the exit code even when parsing JSON.
- IPC serializes status for `status` and `status --watch`.
- The loopback Web server renders the latest snapshot for each request.

### 7. Shutdown

```text
Ctrl+C or IPC stop
  -> cancel the service token
  -> stop each SshManager
  -> cancel listeners and forwarding tasks
  -> await local socket file cleanup and close SSH sessions
  -> mark channels Stopped
  -> remove PID, IPC-port, and Web-port files
```

### 8. Concurrency and error boundaries

- Route groups run independently in Tokio tasks.
- Compatible channels share one session; local connections use child tasks.
- SSH handshakes are globally limited to one at a time.
- Locks protect short state updates and are not held across network `.await`s.
- Configuration errors stop startup; a route failure does not stop unrelated
  route groups.

## 中文

### 配置简写

从 v0.13.0 起可用 `host` 代替 `hostname`。整数端口对应 127.0.0.1，监听侧可用 `"auto"` 动态分配端口。TCP 目标端口不能为 0，带引号的端口同样适用。普通 TCP 未使用 `L` 或 `R` 时仍需指定方向。

```toml
[[channels]]
name = "database"
host = "my-server"
L = "auto:5432"
```

`L` 在本地监听，`R` 在远端监听。命令行 `-L` 和 `-R` 采用相同规则。单端口表示两端相同，双端口依次指定监听端和目标端。完整格式为 `[绑定地址:]监听端口:目标主机:目标端口`，IPv6 地址加方括号。Unix 套接字使用完整字段。简写互斥，不可同时填写 direction、local 或 remote。

反向代理可将 L 行替换为 `socks5 = 1080`、`http = 8080` 或 `mixed = 7890`。这些简写只请求回环监听，请核对服务器 GatewayPorts。使用完整字段时，代理和 HTTP 网关模式可省略反向转发方向。网关也支持 `R = "8080:api.example.com:443"` 搭配 `mode = "http-gateway"`。

#### SSH 中转

在 A 上对已有配置执行 `schub add web --host my-server -R 18080:8080 --via-ssh other-server`，让 B 监听，由 C 发起 TCP 连接。`wait` 等待 B 注册成功且 C 完成认证，`port` 在就绪后返回 B 的端口。`doctor` 检查两端凭据和首跳，跳过 C 侧目标。`status --json` 包含 `relay.via_ssh` 和 `relay.target`。请在 B 上另行验证应用。C 断线期间拒绝新请求，不会改为从 A 连接目标。

### 1. 进程启动

```text
解析 CLI
  -> 初始化 tracing
  -> 确定 config.toml 和 SSH config 路径
  -> 分发所选命令
```

`--debug` 打开详细日志。指定 `--config` 后不再搜索默认配置路径。

### 2. 命令流程

#### `completions`

两个命令共用同一套 CLI。`schub completions bash` 在初始化日志和查找配置前输出
`schub` 的补全脚本。完整命令名对应 `ssh-channels-hub completions bash`。
也支持 Zsh、Fish 和 PowerShell。

#### `start`

```text
加载并解析配置
  -> 创建 ServiceManager 并检查本地 TCP 端口
  -> 解析 SSH 别名并拒绝重复的远端 Unix 监听路径
  -> 按 SSH 路由分组兼容 channels
  -> 每组启动一个 SshManager
  -> 按需启动 Web 状态页，然后启动 IPC
  -> 写入 PID 和端口运行时文件
  -> 等待 Ctrl+C 或 IPC stop
  -> 取消服务、停止 managers 并清理运行时文件
```

SSH 异步建连，启动后请用 `status` 查看每条通道。本机 Unix 监听失败时，其他通道仍可运行。后台进程写入 IPC 端口后通过专用标准错误管道向父进程报告就绪，启动失败时返回错误。父进程最多等待 15 秒。排查时请在前台运行 `start --debug`。

#### `stop`

客户端读取配置旁对应实例的端口文件，通过回环 TCP 发送停止请求。客户端核对回执，等待运行文件清理及实例锁释放，最多等待 15 秒。旧版实例未持有实例锁时，即使收到回执也会提示无法确认关闭，并跳过自动重启。请确认旧进程已退出后再启动。连接被拒且实例未锁定时才能清理残留文件。

#### `restart`

客户端先检查配置、SSH 别名、跳板环境及路由冲突。旧服务关闭后才启动新实例。端口被占用等运行时问题仍可能导致启动失败。同一目录下每个文件名对应独立实例。`config.toml` 沿用 `ssh-channels-hub.{lock,pid,port,web.port}`，其他配置使用 `ssh-channels-hub-<文件名的 SHA256>` 前缀。请始终使用相同的文件名和大小写，符号链接别名对应独立实例。空锁文件在退出后保留。升级前请用旧版程序停止使用自定义配置名的旧实例。

#### `status`

默认每条通道一行，通过 IPC 查询状态和实际监听端口，远端主机地址为请求值。
`status NAME` 查看唯一匹配的通道，`status --verbose` 查看全部详情。
`--failed` 筛选失败、重连中的通道和上游降级的网关。筛选可搭配 watch 和 JSON，
摘要和就绪判断仍针对全服务。名称不存在或重复时，单次查询失败，持续监控显示错误帧。
详情包含重试次数和最近错误。详情视图中已连接的行还会显示共享会话的活跃连接数、往返延迟、协商算法和上次断线原因。`--watch` 按指定间隔重复查询。

正向转发的 local 或反向转发的 remote 可填 `127.0.0.1:0`。连接后运行 `ssh-channels-hub port NAME` 查询分配的 TCP 端口，重连后请再次查询。名称不存在、重名、未连接或监听 Unix Socket 时返回错误。SSH 服务器可能改写请求的监听地址。

#### `validate`

解析 TOML，解析每个 SSH alias 和认证方式，校验 direction 与 endpoint，并在不启动
监听器的情况下检查跳板密钥文件和 `known_hosts`。路由分组时检查反向 Unix 路径冲突。`validate --strict` 将警告视为错误。

`validate`、`test` 和 `doctor` 的失败 JSON 报告附带 `advice`（`code`、`field`、`hint`）和 `help_url`。`doctor` 的失败检查项和 `status` 的错误快照也会附带 `advice`。脚本请匹配 `code`，提示文案可能调整。

#### `init`

运行 `schub init -c project.toml`，选择 SSH 别名、通道名和本地转发、反向转发、HTTP 网关或远端 SOCKS5。单独输入端口表示回环地址，也可输入 `host:port`。监听端口 `0` 表示动态分配。本地 TCP 检查只反映当时的占用情况，远端监听在启动后验证。向导将无认证的 SOCKS5 限制为回环监听，还需核对服务器的 `GatewayPorts` 策略。可连续添加多条通道，确认前输入结束会取消创建，不覆盖已有文件。

`--ssh-config FILE` 会记录自定义 SSH 配置的绝对路径。向导检查路由，不尝试登录。目标缺少 `IdentityFile` 时需手动补充认证信息，否则可选择立即启动，默认不启动。

#### 编辑通道

通道默认 `enabled = true`。执行 `schub disable NAME` 会保留定义，下次启动时跳过该通道的 SSH 解析、监听检查、诊断和就绪判断。配置结构及名称仍需合法。IPC 会避开禁用通道的固定本地 TCP 监听端口，诊断命令仍会检查过期的 IPC 端口文件是否指向这些端口。用 `schub list --all` 查看两种状态。`schub enable NAME` 在保存前检查启用后的配置。两个命令均不改变运行中的服务，请使用同一配置路径重启。没有启用通道时服务不会就绪。

在 `[hosts.prod]` 下写 `db = { L = "auto:5432" }`，或在 `[hosts.prod.db]` 下写 `L = "auto:5432"`。含点的键名需要加引号，例如 `[hosts."prod.example"."db.primary"]`。键名提供 SSH 别名与通道名，内部不可重复指定。只要存在 `[hosts]` 表，即使为空，两种格式的通道名也必须全局唯一。仅使用 `[[channels]]` 时，`validate` 对重名发出警告，`validate --strict` 则报错。按名称编辑时必须唯一匹配。先读取传统通道，再按声明顺序读取主机和各自的通道。

`schub config expand` 输出展开后的 TOML，包含 `enabled = true` 等配置默认值。未指定的运行时默认值（如 HTTP 网关的 300 秒响应头超时）不会写入输出。命令可加 `--json`。离线预览省略全部 `[auth]`，请保留原文件。检查 SSH 别名仍需运行 `validate`。已有 hosts 表时，`add` 会写入对应分组。支持内联通道和嵌套通道表，内联主机容器需手动修改。

```sh
schub list --json
schub add db --host prod -L 0:localhost:5432
schub add preview --host prod -R 8080:localhost:3000
schub remove preview
```

用 `-c FILE` 指定已有文件。默认离线列出已启用通道。添加时会检查 SSH 别名和路由。格式为 `[绑定地址:]监听端口:目标主机:目标端口`，IPv6 用方括号，默认监听回环地址。两个方向都先写监听端。删除立即生效于配置文件，要求名称完全匹配且唯一，保留认证配置。

编辑命令要求可写普通文件和 `[[channels]]` 或主机表，内联数组需手动修改。配置通过原子替换保存，不支持符号链接。Unix 下文件必须归当前用户所有，且硬链接数为 1。Unix 下替换后的文件仅当前用户可读写。Windows 下编辑器不会设置仅允许属主访问的 ACL。下次启动或重启后服务才会应用变更。

#### `doctor`

启动前和运行中均可执行 `ssh-channels-hub doctor -c config.toml`。
脚本可用 `ssh-channels-hub doctor --json --timeout 5`。超时按每次网络探测单独计算，单位为正整数秒。
IPC 和监听检查已有的更短时限仍然适用。诊断会连接配置中的目标，请仅使用可信配置。

- 复用配置校验和跳板预检，确认密码非空，解码本地私钥（包括跳板密钥）。不登录 SSH，不添加主机密钥。
- 每个不同的首跳只建立一次 TCP 连接。使用跳板时仅连接第一跳，无法确认 SSH 协议、后续跳板或服务器是否接受凭证。
- 服务运行时复用 `test` 的通道匹配、监听注册和连接检查。没有 IPC 端口记录时，短暂绑定本地 TCP 监听，检查 Unix Socket 路径和私有目录，不创建文件，跳过远端注册检查。IPC 记录无效或过期会导致诊断失败。
- 对反向转发的固定本地目标探测 TCP 或 Unix Socket。HTTP 网关会验证 TLS 握手和证书，不发送 HTTP 请求。跳过远端目标和由代理客户端选择的目标。

JSON 报告包含 `ok`、`warnings`、`errors` 和 `channels`。每条通道有 `name`、`ok` 和 `checks`，
检查项含 `check`、`status`（`pass`、`fail`、`skip`）和 `message`。失败时返回非零退出码。
警告和跳过项不导致失败，诊断通过也不能保证应用端到端可用。

#### `generate`、`hosts` 和 `test`

- `generate` 根据 SSH 别名生成注释模板。替换已有普通文件需加 `--force`。
- `hosts` 报告 alias 是否受支持及原因。
- `test` 通过 IPC 核对每条配置是否对应已连接通道。本地监听只连接、不写入数据，反向通道只检查注册状态。

### 3. SSH 路由启动

```text
SshManager::start
  -> 将 channels 标记为 Connecting
  -> 获取全局握手许可
  -> 依次连接并认证 ProxyJump 跳板
  -> 通过最终 stream 连接目标
  -> 校验目标主机密钥
  -> 认证目标
  -> 在共享 session 上注册所有 channel 服务
```

目标和跳板均严格校验 `~/.ssh/known_hosts`。未知或已变化的密钥属于永久失败，
错误中包含供 CLI 和 Web 页面展示的处置命令。

### 4. 转发流程

#### `local->remote`（`ssh -L`）

```text
绑定本地 TcpListener 或 UnixListener
  -> 将 channel 标记为 Connected
  -> 接受本地连接
  -> 向远端 endpoint 打开 direct-tcpip 或 direct-streamlocal
  -> 双向复制数据
  -> stream 结束时关闭 SSH channel
```

正向通道并行建立，双向共用每会话 1024 个名额，超额连接会被拒绝。正向建连超时为 15 秒，超时后再等待最多 45 秒处理迟到的响应，仍无响应则恢复该路由。

#### `remote->local`（`ssh -R`）

```text
向服务器请求 tcpip-forward 或 streamlocal-forward
  -> 记录实际远端绑定端口 或 套接字路径
  -> 将 channel 标记为 Connected
  -> 接收 forwarded-tcpip 或 forwarded-streamlocal 回调
  -> 连接配置的本地 endpoint
  -> 双向复制数据
```

`http-gateway` 模式下，回调会把 SSH stream 交给 HTTP gateway 模块，由其向固定
HTTPS 上游发起流式 HTTP/1.1 请求，并在成功升级后双向转发 WebSocket 字节。
网关的建连和响应头时限中，先到期的一项触发 504。两者都不限制响应体传输和升级后的 WebSocket。

使用相同非零远端端口的冲突转发会拆到不同 session，避免回调路由歧义。

### 5. 重连流程

```text
可重试的连接或 session 失败
  -> 将 channels 标记为 Reconnecting
  -> 按配置的 backoff 和 jitter 等待
  -> 串行执行下一次 SSH 握手
  -> 重建 session 和全部 channel 服务
```

`max_retries = 0` 表示不限次数。可选的 `max_total_delay_secs` 按轮重置，包含抖动，不含建连耗时。有限轮次耗尽后，使用基础延迟最高 60 秒的第二层
jitter 指数退避继续恢复；session 成功后两层状态都会重置。

认证、主机密钥和永久 channel 错误会标记为 `Failed`，不自动重试。

### 6. 状态传递

每个 `SshManager` 更新共享的 channel 健康状态，`ServiceManager` 汇总快照供两个
消费者使用：

- 仅 HTTP 网关提供 `channels[].activity.gateway`。每次上游请求收到响应头或失败后，`requests` 加一。本地拒绝、响应头前取消、响应体错误和后续 WebSocket 帧不计入。传输或协议错误、超时和 HTTP 5xx 使 `failures` 加一并将 `health` 设为 `degraded`。其他 HTTP 响应（包括 4xx）设为 `healthy`。初始为 `unknown`。
- `last_status` 为最近一次有效上游 HTTP 状态码，网关失败时为 null。`last_latency_ms` 记录到响应头或失败的耗时，包括建连和上传。`last_observed_unix_secs` 为观测时间。`last_error` 在恢复后保留最近的错误类别或 `http_503` 形式的状态码。重连后保留统计，重启时清零，不影响就绪判断。
- `channels[].activity.sent_bytes` 和 `received_bytes` 分别从本机视角统计发送和接收字节数。`events` 按从旧到新排列，最多八条，包含 `health` 和 Unix 时间戳 `unix_secs`（秒）。重启后清零。
- `status --json` 输出 state、ready、error、channels。持续监控时每行一个 JSON 对象。单次检查可用 `status --require-all`，要求服务运行、通道非空且全部已连接。
- `wait --timeout 30` 轮询至就绪，超时返回非零退出码。加 `--channel NAME` 只等待指定的唯一通道。就绪检查不验证上游应用。
- `validate --json` 和 `test --json` 输出 ok、warnings、errors、channels。解析 JSON 时也应检查退出码。
- IPC 为 `status` 和 `status --watch` 序列化状态。
- loopback Web 服务在每次请求时渲染最新快照。

### 7. 关闭流程

```text
Ctrl+C 或 IPC stop
  -> 取消 service token
  -> 停止每个 SshManager
  -> 取消 listener 和转发任务
  -> 等待本机套接字文件清理并关闭 SSH session
  -> 将 channels 标记为 Stopped
  -> 删除 PID、IPC 端口和 Web 端口文件
```

### 8. 并发与错误边界

- SSH 路由组在独立 Tokio 任务中运行。
- 兼容 channels 共享 session；本地连接使用子任务。
- SSH 握手全局限制为单并发。
- 锁只保护短暂状态更新，不跨网络 `.await`。
- 配置错误会阻止启动；单个路由失败不会停止无关路由组。
