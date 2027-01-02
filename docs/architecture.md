# Architecture / 架构设计

> English | [中文](#中文)

## English

### 1. Scope

Disabled definitions stay in the file and expansion output. Only active definitions enter listener checks, SSH grouping and health probes. Host groups preserve source order and flatten into the same channel array as classic definitions. The offline expansion command serializes only explicitly allowed fields.

Channel shorthand normalizes to explicit ConnectionConfig fields before SSH resolution. CLI add uses the same forwarding parser. Runtime grouping and recovery use the normalized routes.

SSH Channels Hub is a Tokio-based CLI service that maintains configured SSH
port forwards. Compatible channels share an SSH session; independent SSH routes
run separately and reconnect without stopping the whole service.

### 2. System context

```text
CLI commands
    |
    v
main runtime ---------> IPC status/stop
    |                   Web status page
    v
configuration pipeline (config.toml + SSH config + preflight checks)
    |
    v
ServiceManager
    |
    +-- SshManager (route group 1) -- russh session -- channel tasks
    +-- SshManager (route group N) -- russh session -- channel tasks
```

The main runtime owns process-level concerns: command dispatch, foreground and
daemon modes, runtime files, IPC, Web status, logging, and shutdown.

### 3. Core components

#### Interfaces

- `cli.rs` defines commands and global options with `clap`.
- `ui.rs` renders terminal output and per-channel health.
- `web.rs` serves the loopback status page and remediation commands.
- `app/daemon.rs` owns startup notification and a per-config lock spanning runtime teardown.

- `app.rs` implements local IPC for `status`, `stop`, and `restart`. The `port`, `doctor`, `test` and `wait` commands reuse status requests. Each poll has a three-second limit within the overall wait deadline.

#### Configuration pipeline

- `config.rs` parses TOML and builds runtime channel configuration.
- `ssh_config.rs` resolves OpenSSH aliases, defaults, keys, and jump chains.
- `host_check.rs` evaluates aliases for the `hosts` command.
- `port_check.rs` checks TCP bind availability and makes connect-only probes after the CLI verifies live channel status.

Configuration is fully resolved before network tasks start. This keeps invalid
aliases, endpoints, authentication, and jump-host setup out of the runtime
connection loop.

#### Service lifecycle

`service.rs` groups channels by SSH route, owns their `SshManager` instances,
and aggregates `ChannelStatus` snapshots. Target, port, user, authentication,
and `ProxyJump` chain must match before channels can share a session. Conflicting
nonzero remote-forward ports are kept in separate sessions. Duplicate reverse
Unix paths for the same target host, port, user and jump chain are rejected
before any group starts, even when target credentials differ.

#### SSH transport

`ssh.rs` connects through jump hosts, verifies host keys, authenticates the
target, registers local and remote forwards, tracks health, and reconnects route
groups. `russh` supplies the SSH protocol implementation.

See [Module design](./modules.md) for file-level responsibilities.

### 4. Data flow

#### Startup

```text
Load config.toml
  -> resolve SSH aliases and authentication
  -> validate endpoints and resolve jump-host configuration
  -> group compatible channels
  -> connect and authenticate each route
  -> start local listeners or register remote forwards
  -> publish health through IPC and Web status
```

#### Forwarding

| Direction | Local operation | Remote TCP | Remote Unix socket |
|---|---|---|---|
| `local->remote` | Accept TCP or Unix connections | `direct-tcpip` | `direct-streamlocal@openssh.com` |
| `remote->local` | Dial the fixed target or handle a proxy request | `tcpip-forward` → `forwarded-tcpip` | `streamlocal-forward@openssh.com` → `forwarded-streamlocal@openssh.com` |

A `via_ssh` relay links a registered `forwarded-tcpip` listener to a `direct-tcpip` channel on the exit session. The manager groups exit dependencies by the same SSH route rules as ordinary channels. Each relay has one status row. The entry owns the listener and session diagnostics. Readiness also depends on exit health. Losing the exit cancels its streams while the entry listener stays registered. The exit owns pending opens through late confirmation even if the entry disconnects. Each participating session reserves capacity before accepting a request.

The channel snapshot pairs health and the live listener under one lock. Losing the channel clears the listener. IPC preserves the configured endpoints separately. Its loopback port excludes fixed local TCP listener ports, even for disabled channels, so diagnostic clients can keep checking for stale port files. Custom filenames scope both runtime files and IPC commands. A sibling rejects mismatched commands if a stale port is reused. This check does not authenticate local users.

Reverse dispatch keys are TCP ports or exact socket paths. The session publishes the routing table after all registrations finish. If the server assigns the same port more than once, every route using that port fails closed. A denied Unix registration marks that channel failed for the current session without triggering recovery, including during reconnect. A new session attempts registration again. A TCP registration denied after a previous success can trigger session recovery. Only fixed forwards accept Unix endpoints.

Both directions copy data asynchronously in both directions in the default TCP
mode. A reverse forward in `http-gateway` mode instead passes the SSH stream to
`http_gateway.rs`, which proxies HTTP/1.1 requests to one fixed HTTPS upstream and relays
WebSocket bytes bidirectionally after a successful upgrade.
The first gateway in each SSH session loads native TLS roots on a blocking thread.
Gateways share the resulting HTTPS connector or load error until reconnect.
Each route keeps its own connection pool and applies its connection and response header deadlines independently.

### 5. Concurrency and state

Each gateway writes a bounded summary to its channel runtime under a short synchronous lock after awaiting headers. The summary survives SSH reconnects, stores no URLs or credentials and never triggers retries.

Per-channel atomic counters track bytes read from and written to SSH streams, including proxy negotiation and HTTP headers. SSH framing and encryption overhead are excluded. The runtime keeps a bounded history of eight distinct consecutive health transitions, without error payloads. Both counters and history outlive individual SSH sessions.

Each terminal session probes SSH RTT after setup and 30 seconds after the previous probe completes. A five-second timeout clears the sample without triggering recovery. Only one ping can be outstanding. Relay guards count live forwards only. The key exchange callback records algorithm names and ignores the secret.

- Each SSH route group runs in its own Tokio task.
- Compatible channels share one SSH session; accepted TCP and Unix connections use child
  tasks. Disconnect notifications replace session polling. Each session admits
  up to 1024 concurrent relays across both directions. Direct opens run in
  parallel. After 15 seconds the local socket closes, but an unanswered open
  keeps its slot for up to 45 more seconds to close late confirmations.
  A peer that still fails to finish the request triggers route recovery.
- A global permit serializes SSH handshakes to avoid reconnection storms.
- `CancellationToken` coordinates process, IPC, Web, manager, and listener
  shutdown.
- Mutexes protect short service and health updates and are not held across
  network `.await`s.

Channel health moves through `Stopped`, `Connecting`, `Connected`,
`Reconnecting`, and `Failed`. `ServiceManager` exposes snapshots rather than
transport internals.

### 6. Failure and reconnection

- Configuration errors fail before startup.
- Retryable transport or session errors rebuild the affected route group using
  the configured backoff plus jitter.
- Authentication and host-key failures are permanent until configuration or
  trust data changes.
- A permanent channel-specific failure disables that channel while compatible
  channels continue when possible.
- A retryable channel failure may rebuild the shared session and all channels in
  that route group.

When the retry count or per-cycle sleep budget is exhausted, recovery continues with a second
jittered exponential backoff capped at 60 seconds before jitter. A successful session resets
both retry levels.

### 7. Security boundaries

- Targets and jump hosts are strictly verified against `~/.ssh/known_hosts`.
- Unknown and changed keys are rejected; CLI and Web errors provide remediation
  commands but never trust keys automatically.
- Jump hosts support public-key authentication only and require unencrypted
  keys.
- Passwords and passphrases in `config.toml` are plaintext; key authentication
  is preferred and file permissions should restrict access.
- IPC and the Web status page listen only on loopback.
- Available SSH algorithms are those enabled by the current `russh`
  configuration.

### 8. Observability

Structured `tracing` events include route, channel, host, retry, and error
context. The CLI and Web page consume the same per-channel health snapshots, so
their status semantics remain aligned.

For detailed execution sequences, see [Workflows](./workflow.md).

## 中文

### 1. 范围

禁用的定义保留在文件和展开结果中，仅启用的通道参与监听检查、SSH 分组和健康探测。主机分组保留声明顺序，展开到与传统写法相同的通道数组。离线展开命令仅序列化明确允许的字段。

配置简写在解析 SSH 别名前展开为 ConnectionConfig 字段。CLI 添加命令共用端口映射解析器，会话分组与重连使用展开后的路由。

SSH Channels Hub 是一个基于 Tokio 的 CLI 服务，用于维护配置的 SSH 端口转发。
兼容的 channels 共享 SSH session；不同 SSH 路由独立运行和重连，不会停止整个
服务。

### 2. 系统上下文

```text
CLI 命令
    |
    v
main 运行时 ---------> IPC 状态/停止
    |                  Web 状态页
    v
配置流水线（config.toml + SSH config + 前置检查）
    |
    v
ServiceManager
    |
    +-- SshManager（路由组 1）-- russh session -- channel 任务
    +-- SshManager（路由组 N）-- russh session -- channel 任务
```

main 运行时负责进程级能力：命令分发、前台和 daemon 模式、运行时文件、IPC、
Web 状态、日志和关闭流程。

### 3. 核心组件

#### 接口层

- `cli.rs` 使用 `clap` 定义命令和全局选项。
- `ui.rs` 渲染终端输出和每条 channel 的健康状态。
- `web.rs` 提供 loopback 状态页和处置命令。
- `app/daemon.rs` 负责启动通知，并持有各配置独立的锁直至运行时关闭。

- `app.rs` 实现供 `status`、`stop` 和 `restart` 使用的本地 IPC。`port`、`doctor`、`test` 和 `wait` 复用状态请求。`wait` 每次轮询最多三秒，同时受总超时限制。

#### 配置流水线

- `config.rs` 解析 TOML 并生成运行时 channel 配置。
- `ssh_config.rs` 解析 OpenSSH alias、默认值、密钥和跳板链。
- `host_check.rs` 为 `hosts` 命令分析 alias 支持状态。
- `port_check.rs` 检查 TCP 监听地址是否可用，CLI 核对运行状态后只建立连接，不发送应用数据。

所有配置都在网络任务启动前完成解析，避免无效 alias、endpoint、认证或跳板环境
进入运行时连接循环。

#### 服务生命周期

`service.rs` 按 SSH 路由分组 channels，持有对应的 `SshManager`，并汇总
`ChannelStatus` 快照。只有目标、端口、用户、认证和 `ProxyJump` 链相同的
channels 才能共享 session；使用相同非零远端端口的远程转发会拆到不同 session。目标主机、端口、用户和跳板链一致时，重复监听同一远端 Unix 路径会在启动各组前被拒绝，即使目标认证凭证不同。

#### SSH 传输

`ssh.rs` 连接跳板、校验主机密钥、认证目标、注册本地和远程转发、记录健康状态，
并重连路由组。SSH 协议实现由 `russh` 提供。

文件级职责见[模块设计](./modules.md)。

### 4. 数据流

#### 启动

```text
加载 config.toml
  -> 解析 SSH alias 和认证
  -> 校验 endpoint 并解析跳板配置
  -> 分组兼容 channels
  -> 连接并认证每条路由
  -> 启动本地 listener 或注册远程转发
  -> 通过 IPC 和 Web 发布健康状态
```

#### 转发

| 方向 | 本机操作 | 远端 TCP | 远端 Unix Socket |
|---|---|---|---|
| `local->remote` | 接受 TCP 或 Unix 连接 | `direct-tcpip` | `direct-streamlocal@openssh.com` |
| `remote->local` | 连接固定目标或处理代理请求 | `tcpip-forward` → `forwarded-tcpip` | `streamlocal-forward@openssh.com` → `forwarded-streamlocal@openssh.com` |

`via_ssh` 中转把入口端的 `forwarded-tcpip` 连接桥接到出口会话的 `direct-tcpip` 通道。出口依赖沿用普通通道的 SSH 路由分组规则。每条中转仅占一行状态，监听和会话诊断来自入口，就绪判断还会检查出口健康状态。出口断线时终止关联数据流，保留入口监听。即使入口断线，出口仍负责处理尚未完成的连接和迟到的确认。接受请求前，每个参与会话都会预留并发名额。

通道快照在同一个锁内更新健康状态和监听地址，断开时清除实际监听地址。IPC 另行保留配置的端点。选择回环端口时会避开所有已配置的固定本地 TCP 监听端口，包括禁用通道的端口，以保留诊断客户端对过期端口文件的检查。自定义文件名同时区分运行文件和 IPC 命令，避免端口被复用时误操作同目录的其他实例。此检查不提供本地身份认证。

反向路由按 TCP 端口或精确套接字路径分流。Unix 监听注册被拒时，该通道在当前会话中标为失败，即使在重连期间也不会因此触发会话恢复。下次建立新会话时会重新尝试注册。此前成功的 TCP 监听再次注册被拒时可能触发会话恢复。只有固定转发支持 Unix 端点。

默认 TCP 模式下，两种方向都以异步方式双向复制数据。`http-gateway` 模式的
反向转发会把 SSH stream 交给 `http_gateway.rs`，由其向固定 HTTPS 上游代理
HTTP/1.1 请求，并在成功升级后双向转发 WebSocket 字节。
每个 SSH 会话的首条网关通道在阻塞线程上加载系统 TLS 根证书。同一会话内的
网关复用 HTTPS 连接器或加载错误，重连后重新加载。每条通道保留独立的连接池，分别应用各自的连接和响应头超时。

### 5. 并发与状态

网关在等待响应头结束后短暂持有同步锁，更新通道运行时内固定大小的摘要。摘要跨 SSH 重连保留，不保存 URL 或凭证，不触发重试。

各通道通过原子计数器统计 SSH 通道流的读写字节，包含代理协商和 HTTP 头，排除 SSH 帧和加密开销。每条通道保留最近八次状态变化，相邻相同状态去重，不保存错误内容。重建 SSH 会话时保留统计和事件。

目标 SSH 会话就绪后探测一次往返延迟，每次响应后间隔 30 秒再次探测，同时最多保留一个请求。等待 5 秒仍无响应时清空样本，不触发重连。计数只包含正在转发的连接。密钥交换回调只记录算法名称，忽略共享密钥。

- 每个 SSH 路由组在独立 Tokio 任务中运行。
- 兼容 channels 共享一个 SSH session；接受的 TCP 或 Unix 连接使用子任务。
  通过断线通知触发恢复。每个 session 的双向转发合计最多 1024 条并发连接。
  正向通道并行建立，等待 15 秒后关闭本地连接，未获响应的请求再保留名额最多 45 秒，以关闭迟到的通道。若仍无法完成请求，则恢复该路由。
- 全局 permit 串行执行 SSH 握手，避免重连风暴。
- `CancellationToken` 协调进程、IPC、Web、manager 和 listener 的关闭。
- Mutex 只保护短暂的服务和健康状态更新，不跨网络 `.await` 持有。

Channel 健康状态依次表现为 `Stopped`、`Connecting`、`Connected`、
`Reconnecting` 和 `Failed`。`ServiceManager` 对外提供快照，不暴露传输层内部状态。

### 6. 失败与重连

- 配置错误在启动前失败。
- 可重试的传输或 session 错误使用配置的 backoff 和 jitter 重建受影响的路由组。
- 认证和主机密钥失败属于永久错误，直到配置或信任记录发生变化。
- 永久的 channel 级错误会禁用该 channel；条件允许时，兼容 channels 继续运行。
- 可重试的 channel 错误可能重建共享 session 及该路由组的全部 channels。

重试次数或单轮等待预算耗尽后，使用基础延迟最高 60 秒的第二层 jitter 指数退避继续恢复；session
成功后两层重试状态都会重置。

### 7. 安全边界

- 目标和跳板都严格校验 `~/.ssh/known_hosts`。
- 未知或已变化的密钥会被拒绝；CLI 和 Web 错误提供处置命令，但不会自动信任。
- 跳板仅支持 public-key 认证，并要求未加密密钥。
- `config.toml` 中的密码和 passphrase 为明文；建议使用密钥认证并限制文件权限。
- IPC 和 Web 状态页仅监听 loopback。
- 可用 SSH 算法以当前 `russh` 配置启用的算法为准。

### 8. 可观测性

结构化 `tracing` 事件包含路由、channel、host、重试和错误上下文。CLI 和 Web 页面
消费相同的 channel 健康状态快照，因此状态语义保持一致。

完整执行时序见[工作流程](./workflow.md)。
