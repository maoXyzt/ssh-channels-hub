# Module Design / 模块设计文档

> English | [中文](#中文)

## English

### 1. Module map

```text
src/
|- bin/           schub and ssh-channels-hub entry points
|- app/init.rs    Interactive creation and validation
|- app/channels.rs Offline listing and atomic edits
|- diagnostic.rs  Shared error codes and hints
|- app/daemon.rs  Readiness pipe, instance lock and shutdown wait
|- app.rs         CLI dispatch, IPC, runtime orchestration
|- lib.rs         public module exports
|- cli.rs         clap command definitions
|- config.rs      TOML models and runtime channel resolution
|- ssh_config.rs  OpenSSH config parsing and default paths
|- host_check.rs  SSH alias support analysis
|- http_gateway.rs HTTP/1.1 to fixed-HTTPS gateway proxy
|- proxy.rs       HTTP proxy and mixed protocol dispatch
|- socks5.rs      SOCKS5 negotiation and CONNECT
|- ssh/local.rs   TCP/Unix listeners, destinations and owned socket cleanup
|- ssh/metrics.rs SSH session diagnostics
|- ssh/retry.rs   retry cycles, jitter and delay budgets
|- ssh/jump_stream.rs stream adapter for jump channels
|- port_check.rs  TCP bind checks and probes
|- service.rs     service lifecycle and route grouping
|- ssh.rs         SSH sessions, forwarding, verification, reconnection
|- web.rs         loopback Web status page
|- ui.rs          terminal rendering
`- error.rs       shared application errors
```

### 2. Responsibilities

#### `app.rs`

Initializes logging, dispatches commands, manages foreground and daemon modes,
stores runtime files, serves IPC requests, and coordinates `ServiceManager` and
the Web status server.

#### `lib.rs`

Exports the modules used by integration tests and downstream Rust code.

#### `cli.rs`

Defines global options and the `start`, `stop`, `restart`, `status`, `validate`,
`init`, `list`, `add`, `remove`, `enable`, `disable`, `config expand`, `generate`, `hosts`, `wait`, `port`, `doctor`, `completions` and `test` subcommands with `clap`.

#### `app/doctor.rs`

Runs local authentication checks and bounded connectivity probes. Reuses validation, IPC and live listener checks without starting a service.

#### `config.rs`

Deserializes `config.toml`, validates endpoints and directions, applies auth
overrides, resolves SSH aliases and jump chains, groups runtime values into
`ChannelConfig`, and generates configuration scaffolds.

Key types include `AppConfig`, `ConnectionConfig`, `ChannelConfig`, `Endpoint`,
`Direction`, `AuthConfig`, `JumpHopConfig`, `WebConfig`, and
`ReconnectionConfig`.

Authentication resolution is deterministic:

1. `[auth.<alias>].password` overrides key authentication.
2. Otherwise, the SSH config `IdentityFile` is used with an optional passphrase.
3. If neither exists, configuration fails before startup.

#### `ssh_config.rs`

Parses the supported OpenSSH directives, applies `Host *` defaults, resolves
`ProxyJump` and the supported `ProxyCommand` form, expands key paths, and
provides default SSH config, identity-file, and `known_hosts` paths.

#### `host_check.rs`

Analyzes SSH aliases for the `hosts` command and reports supported,
unsupported, and warning states without starting a connection.

#### `port_check.rs`

Checks TCP bind availability and probes local TCP listeners. The `test` command handles local Unix connections in `app.rs`.

#### `service.rs`

Groups compatible channels by SSH route, owns their `SshManager` instances,
handles start and stop transitions, and aggregates `ChannelStatus` snapshots.
Channels share a session only when target host, SSH port, user, authentication,
jump chain, and remote-forward routing are compatible.

#### `ssh.rs`

Connects through jump chains, verifies all host keys, authenticates targets,
handles direct and forwarded TCP/IP and streamlocal channels, maps failures to retry decisions,
tracks per-channel health, and reconnects route groups with backoff and jitter.

`SshManager` is the main boundary. `ClientHandler` handles the target SSH session
and remote-forward callbacks; `JumpClientHandler` handles verified jump-host
sessions.

#### `ssh/local.rs`, `proxy.rs` and `socks5.rs`

A `via_ssh` relay links a registered `forwarded-tcpip` listener to a `direct-tcpip` channel on the exit session. The manager groups exit dependencies by the same SSH route rules as ordinary channels. Each relay has one status row. The entry owns the listener and session diagnostics. Readiness also depends on exit health. Losing the exit cancels its streams while the entry listener stays registered.

Fixed forwards use TCP or Unix streams. `SocketFiles` tracks local listener files created by the session. Binding and cleanup of socket files run on blocking threads. Reconnect and graceful stop wait for cleanup. Reverse dynamic proxies negotiate HTTP, SOCKS5 or mixed traffic and dial client-selected destinations locally.

#### `http_gateway.rs`

Accepts HTTP/1.1 on a forwarded SSH stream and proxies requests to one fixed
HTTPS gateway. It owns upstream DNS, TLS verification, SNI and Host selection,
hop-by-hop header removal, connection pooling, and streaming request/response
bodies, plus bidirectional WebSocket byte relaying after an HTTP/1.1 upgrade.
Its interface is one connection handler; SSH transport remains in `ssh.rs`.

#### `web.rs`

Binds the loopback status server, renders service and channel state, builds
local endpoint links, escapes dynamic HTML, and displays host-key remediation
commands from channel errors.

#### `ui.rs`

Centralizes terminal styles, badges, tables, status output, and color disabling.

#### `error.rs`

Defines `AppError` and the shared `Result<T>` alias. Structured variants separate
configuration, connection, authentication, channel, I/O, and service failures.

### 3. Dependencies

```text
main
|- cli
|- config --> ssh_config
|- host_check --> ssh_config
|- port_check
|- service --> ssh --> config
|             |-----> local, metrics, retry, jump_stream
|             |-----> proxy, socks5
|             `-----> http_gateway
|- web --> service
|- ui --> service
`- error (shared by runtime modules)
```

### 4. Design rules

- Keep parsing, orchestration, SSH transport, and presentation in separate
  modules.
- Resolve configuration before starting network tasks.
- Expose the smallest public API needed across module boundaries.
- Keep I/O asynchronous and avoid holding locks across `.await`.
- Use structured errors to classify permanent and retryable failures.

### 5. Extension points

- Channel types: extend configuration parameters and the forwarding branch in
  `ssh.rs`.
- Authentication: add an `AuthConfig` variant and terminal authentication path.
- Reconnection: extend `ReconnectionConfig` and the route-group retry loop.
- Metrics: consume `ServiceStatus` snapshots or add a dedicated exporter.

### 6. Testing

- Unit-test parsers, endpoint validation, route grouping, error mapping, HTML
  escaping, and remediation command formatting.
- Test async lifecycle and reconnection with deterministic time where possible.
- Keep live SSH-server tests as integration tests because they require external
  infrastructure.

## 中文

### 1. 模块概览

```text
src/
|- bin/           schub 和 ssh-channels-hub 命令入口
|- app/init.rs    交互创建与验证
|- app/channels.rs 离线查看与原子编辑
|- diagnostic.rs  共享错误码与提示
|- app/daemon.rs  就绪通知、实例锁和关闭等待
|- app.rs         CLI 分发、IPC 和运行时编排
|- lib.rs         公共模块导出
|- cli.rs         clap 命令定义
|- config.rs      TOML 模型和运行时 channel 解析
|- ssh_config.rs  OpenSSH config 解析和默认路径
|- host_check.rs  SSH alias 支持状态分析
|- http_gateway.rs HTTP/1.1 到固定 HTTPS gateway 的代理
|- proxy.rs       HTTP 代理和混合协议分流
|- socks5.rs      SOCKS5 协商和 CONNECT
|- ssh/local.rs   TCP 与 Unix 监听、目标连接和套接字清理
|- ssh/metrics.rs SSH 会话诊断
|- ssh/retry.rs   重试周期、抖动和等待预算
|- ssh/jump_stream.rs 跳板通道的流适配器
|- port_check.rs  TCP 绑定检查和探测
|- service.rs     服务生命周期和路由分组
|- ssh.rs         SSH session、转发、校验和重连
|- web.rs         loopback Web 状态页
|- ui.rs          终端渲染
`- error.rs       共享应用错误
```

### 2. 模块职责

#### `app.rs`

初始化日志、分发命令、管理前台和 daemon 模式、维护运行时文件、处理 IPC，并协调
`ServiceManager` 与 Web 状态服务。

#### `lib.rs`

导出集成测试和下游 Rust 代码使用的模块。

#### `cli.rs`

使用 `clap` 定义全局选项以及 `start`、`stop`、`restart`、`status`、`validate`、
`init`、`list`、`add`、`remove`、`enable`、`disable`、`config expand`、`generate`、`hosts`、`wait`、`port`、`doctor`、`completions` 和 `test` 子命令。

#### `app/doctor.rs`

检查本地认证材料并执行带时限的连通性探测。复用配置校验、IPC 和在线监听检查，不启动服务。

#### `config.rs`

反序列化 `config.toml`，校验 endpoint 和 direction，应用认证覆盖，解析 SSH alias
与跳板链，生成运行时 `ChannelConfig`，并生成配置脚手架。

主要类型包括 `AppConfig`、`ConnectionConfig`、`ChannelConfig`、`Endpoint`、
`Direction`、`AuthConfig`、`JumpHopConfig`、`WebConfig` 和
`ReconnectionConfig`。

认证解析顺序固定：

1. `[auth.<alias>].password` 覆盖密钥认证。
2. 否则使用 SSH config 的 `IdentityFile`，可附加 passphrase。
3. 两者都没有时，在启动前返回配置错误。

#### `ssh_config.rs`

解析受支持的 OpenSSH directive，应用 `Host *` 默认值，解析 `ProxyJump` 和兼容的
`ProxyCommand` 写法，展开密钥路径，并提供 SSH config、默认密钥和
`known_hosts` 路径。

#### `host_check.rs`

为 `hosts` 命令分析 SSH alias，在不建立连接的情况下报告支持、不支持和警告状态。

#### `port_check.rs`

检查 TCP 监听地址是否可用，探测本地 TCP 监听器。`test` 对 Unix Socket 的连接探测由 `app.rs` 处理。

#### `service.rs`

按 SSH 路由分组兼容的 channels，持有对应的 `SshManager`，管理启动和停止状态，
并汇总 `ChannelStatus` 快照。只有目标 host、SSH 端口、用户、认证、跳板链和远程
转发路由兼容时，channels 才会共享 session。

#### `ssh.rs`

连接跳板链、校验所有主机密钥、认证目标、处理 TCP/IP 和 streamlocal 的正向与反向通道、
将错误映射为重试决策、记录每条 channel 的健康状态，并使用 backoff 和 jitter
重连路由组。

`SshManager` 是主要边界。`ClientHandler` 处理目标 SSH session 和远程转发回调，
`JumpClientHandler` 处理已校验的跳板 session。

#### `ssh/local.rs`、`proxy.rs` 和 `socks5.rs`

`via_ssh` 中转把入口端的 `forwarded-tcpip` 连接桥接到出口会话的 `direct-tcpip` 通道。出口依赖沿用普通通道的 SSH 路由分组规则。每条中转仅占一行状态，监听和会话诊断来自入口，就绪判断还会检查出口健康状态。出口断线时终止关联数据流，保留入口监听。

固定转发使用 TCP 或 Unix 流。`SocketFiles` 跟踪本机会话创建的监听文件。绑定和清理在阻塞线程执行，重连和正常停止会等待清理完成。反向动态代理按配置选择 HTTP、SOCKS5 或混合协议，由本机根据客户端请求连接目标。

#### `http_gateway.rs`

在转发后的 SSH stream 上接收 HTTP/1.1，并向固定 HTTPS gateway 代理请求。
模块内部负责上游 DNS、TLS 校验、SNI/Host、逐跳 header 清理、连接池和流式
请求/响应 body，以及 HTTP/1.1 升级后的 WebSocket 双向字节转发；
接口只有一个连接处理函数，SSH 传输仍由 `ssh.rs` 负责。

#### `web.rs`

绑定 loopback 状态服务、渲染服务和 channel 状态、生成本地 endpoint 链接、转义
动态 HTML，并展示 channel 错误中的主机密钥处置命令。

#### `ui.rs`

集中管理终端样式、badge、表格、状态输出和颜色开关。

#### `error.rs`

定义 `AppError` 和共享的 `Result<T>` 别名，通过结构化 variant 区分配置、连接、
认证、channel、I/O 和服务错误。

### 3. 模块依赖

```text
main
|- cli
|- config --> ssh_config
|- host_check --> ssh_config
|- port_check
|- service --> ssh --> config
|             |-----> local, metrics, retry, jump_stream
|             |-----> proxy, socks5
|             `-----> http_gateway
|- web --> service
|- ui --> service
`- error（运行时模块共享）
```

### 4. 设计原则

- 将解析、编排、SSH 传输和展示拆分到不同模块。
- 在启动网络任务前完成配置解析。
- 模块间只暴露必要的最小公共 API。
- I/O 保持异步，不跨 `.await` 持锁。
- 使用结构化错误区分永久失败和可重试失败。

### 5. 扩展点

- Channel 类型：扩展配置参数和 `ssh.rs` 中的转发分支。
- 认证方式：增加 `AuthConfig` variant 和终点认证路径。
- 重连策略：扩展 `ReconnectionConfig` 和路由组重试循环。
- 指标：消费 `ServiceStatus` 快照或增加独立 exporter。

### 6. 测试策略

- 单元测试 parser、endpoint 校验、路由分组、错误映射、HTML 转义和处置命令格式。
- 对异步生命周期和重连尽量使用可控时间测试。
- 真实 SSH server 测试保留为集成测试，因为它依赖外部基础设施。
