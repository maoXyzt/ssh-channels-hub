# SSH Channels Hub

> [English](./README.md) | 中文 | [更新日志](./CHANGELOG.md)

声明式 SSH 隧道工具，自带自动重连。
把所有端口转发一次性写进 TOML，启动一个服务，所有隧道一起上线——链路断开后会自动重连。

跨平台（Linux、macOS、Windows）。基于 [russh](https://docs.rs/russh) 用 Rust 编写。

## 适用场景

适合下面这种情况：`ssh -L 3306:127.0.0.1:3306 db.example.com` 已经增长到了
*「我现在有五个这种命令，笔记本会休眠，Wi-Fi 又时不时掉线，我想合上盖子再打开时它们全都自动恢复」*。

- **声明式**：隧道写在 `config.toml`，不再散落在 shell 历史或终端窗口里。
- **不重复配置 host 信息**：`HostName` / `User` / `Port` / `IdentityFile`
  直接从 `~/.ssh/config` 读取，这里只引用 alias。
- **支持 ProxyJump**：使用 `~/.ssh/config` 里定义好的跳板别名，只接受别名形式，使用公钥认证，并严格校验目标和跳板的 `known_hosts`。详见
  [docs/configuration.md §3.4](docs/configuration.md#34-host-info-从哪里来)。
- **自动重连**：兼容的隧道共用 SSH session；某条 SSH 路由断开时使用带 jitter 的退避策略重连，不影响其他路由。
- **两个方向共用一套 schema**：`local->remote`（`ssh -L`）和 `remote->local`（`ssh -R`）。
- **前台或 daemon**：`start` 在终端运行，`start -D` 在后台运行；`stop` / `restart` / `status` 通过 IPC 与运行中的进程通信。

## 快速开始

**1. 直接运行或安装**

推荐用 `uvx` 直接运行，无需安装：

```bash
uvx ssh-channels-hub --help
```

短命令 `schub` 从 v0.12.0 开始提供。免安装运行可用 `uvx --from ssh-channels-hub schub --help`。`uvx schub` 会查找另一个包名。

也可以在已激活的 Python 虚拟环境中用 `pip` 安装：

```bash
pip install ssh-channels-hub
ssh-channels-hub --help
```

v0.12.0 的 Wheel 在 Linux x86_64、macOS ARM64 和 Windows x86_64 上安装 `ssh-channels-hub` 和 `schub` 两个原生命令。

如果已经有 Rust/Cargo 工具链，也可以使用以下方式安装：

```bash
cargo binstall ssh-channels-hub          # 需先安装 cargo-binstall；安装预编译二进制
cargo install ssh-channels-hub --locked # 从源码编译并安装
```

开发时可下载源码构建：

```bash
git clone https://github.com/maoXyzt/ssh-channels-hub.git
cd ssh-channels-hub
cargo build --release --locked           # 二进制位于 target/release/ssh-channels-hub（Windows 为 .exe）
```

源码构建后，将 `target/release` 的绝对路径加入 PATH，在接下来使用的终端运行 `schub --version` 确认。

**2. 确保 `~/.ssh/config` 里有目标 host**

```
Host my-db
  HostName db.example.com
  User myuser
  IdentityFile ~/.ssh/id_rsa
```

首次连接前，运行 `ssh my-db`，通过可信渠道核对主机指纹后再接受密钥。Hub 会拒绝未知或发生变化的主机密钥。

**3. 创建第一条通道**

在新目录执行 `schub init -c config.toml`。选择 `my-db`，命名为 `db`，选择本地转发（1），监听端和目标端都输入 `3306`。后续两次询问都选否。用 `schub list` 核对方向和端口。

也可以手动创建等效的 `config.toml`。

```toml
[[channels]]
name      = "db"
hostname  = "my-db"             # 对应 ~/.ssh/config 里的 alias
direction = "local->remote"     # 等价于 ssh -L
local     = "3306"              # 本机监听 127.0.0.1:3306
remote    = "3306"              # 服务器连接其本网络里的 127.0.0.1:3306
```

**4. 验证配置并启动**

下列命令使用已安装的 CLI。使用 uvx 时，用 `uvx ssh-channels-hub` 或 `uvx --from ssh-channels-hub schub`。从源码构建时，改用 `./target/release/ssh-channels-hub`（Windows 为 `.\target\release\ssh-channels-hub.exe`）。

```bash
ssh-channels-hub validate config.toml
ssh-channels-hub doctor -c config.toml
ssh-channels-hub start -c config.toml
```

保持前台运行，在本机另一终端执行 `ssh-channels-hub status -c config.toml`，再用 `mysql -h 127.0.0.1 -P 3306` 验证数据库连接。按 Ctrl+C 停止。如果本机已有 MySQL 占用 3306，只把 `local` 和客户端的 `-P` 改为 13306。

> 从 SSH 别名生成模板可用 `ssh-channels-hub generate -o draft.toml`。默认保护已有文件。也可参考 [带注释的配置](./config.example.toml)。

## 按场景选择配置

[示例指南](examples/README-zh.md) 用一个本机 HTTP 服务演示从启动到验证的完整过程。也可以直接选择下面的 TOML 文件，替换 SSH 主机别名和端口。

| 我想做什么 | 配置示例 |
|---|---|
| 在一端访问另一端的固定端口 | [本机访问数据库](examples/local-forward.toml) · [远端访问本机网站](examples/remote-forward.toml) |
| 转发 Unix Socket | [正向和反向示例](examples/unix-sockets.toml) · [本机监听与双端套接字](examples/unix-local.toml) |
| 让远端通过本机网络访问多个目标 | [内置 SOCKS5](examples/reverse-socks5.toml) · [HTTP](examples/reverse-http.toml) · [Mixed](examples/reverse-mixed.toml) · [复用已有 HTTP 代理](examples/forward-existing-proxy.toml) |
| 让远端访问固定的 HTTPS 服务 | [客户端处理 TLS](examples/https-passthrough.toml) · [本机网关处理 TLS](examples/http-gateway.toml) |
| 在 A 上运行服务，让 B 经 SSH 访问 C | [SSH 中转](examples/ssh-relay.toml) · `R = "18080:8080", via_ssh = "other-server"` |
| 经跳板机连接或与其他设备共享 | [ProxyJump](examples/proxy-jump.toml) · [局域网共享](examples/lan-sharing.toml) |
| 长期管理隧道 | [多通道](examples/multiple-channels.toml) · [重连策略](examples/reconnection.toml) |

## 配置

v0.13.0 支持按 SSH 别名分组。使用 `schub config expand` 或 `schub config expand --json` 离线查看完整字段，输出省略认证覆盖配置。

```toml
[hosts.my-server]
db = { L = "auto:5432" }
preview = { R = "8080:3000", enabled = false }
```

从 v0.13.0 起，`[[channels]]` 可以用 `host = "my-server"` 和 `L = "auto:5432"` 创建动态本地监听。反向转发可用 `R = "8080:3000"`。详见[配置简写](docs/workflow.md#配置简写)。

`config.toml` 的默认查找顺序如下（第一个存在的文件生效）：

| 平台 | 路径 |
|---|---|
| 当前目录（始终优先） | `./config.toml` |
| Linux / macOS | `$XDG_CONFIG_HOME/ssh-channels-hub/config.toml`，变量未设置或非绝对路径时回退到 `~/.config/ssh-channels-hub/config.toml` |
| Windows | `%APPDATA%\ssh-channels-hub\config.toml` |

也可以用 `--config /path/to/file` 显式指定。

### 通道字段

```text
[[channels]]
name      = "string"                            # 必填，唯一标识
hostname  = "ssh-config-alias"                  # 必填，来自 ~/.ssh/config 的 alias
direction = "local->remote" | "remote->local"   # 必填
local     = "port" | "host:port" | "URL" | "unix:/path"  # tcp 和 http-gateway 必填
remote    = "port" | "host:port" | "URL" | "unix:/path"        # 必填，远端这一侧的地址
mode      = "tcp" | "http-gateway" | "socks5" | "http" | "mixed"  # 可选，默认 tcp
```

`local` 和 `remote` 始终代表对应一侧的地址，与 `direction` 无关。`direction` 决定**谁监听**：

- **`local->remote`**（≈ `ssh -L`）：本机监听 `local`，新连接由服务器转发到 `remote`。
- **`remote->local`**（≈ `ssh -R`）：服务器监听 `remote`，本机连接固定的 `local` 地址或代理客户端指定的目标。

默认 `tcp` 模式下，两端都可以使用 `unix:/绝对路径`，也可以一端用 TCP、另一端用 Unix Socket。本机 Unix Socket 需要 Unix 系统。本机监听请使用权限为 `0700` 的私有目录。远端路径需要 SSH 服务器允许 streamlocal 转发，远端监听文件由服务器管理。

每个共享 SSH 会话双向合计最多同时转发 1024 条连接。正向转发时，本地客户端等待通道建立的时间上限为 15 秒。

在 `remote->local` 下使用内置代理时，省略 `local`，将 `mode` 设为 `socks5`（TCP CONNECT）、`http`（HTTP/1.1 和 HTTPS CONNECT）或 `mixed`（同一端口支持两种协议）。旧配置请将 `local = "socks5"` 替换为 `mode = "socks5"`。代理无认证，请在可信服务器上使用回环监听。参见[远端环境变量及 Git、pip、npm 用法](examples/README-zh.md#http--mixed)。

Endpoint 接受以下写法：

- `"3306"` → `127.0.0.1:3306`（裸端口，host 默认为 loopback）
- `"127.0.0.1:3306"` → 显式写法
- `"0.0.0.0:8080"` → 监听所有网卡
- `"db.internal:5432"` → 域名和端口
- `"[::1]:3306"` → IPv6
- `"https://api.internal/v1"` → `api.internal:443`（HTTP 默认端口为 80）

对于 `remote->local`，本机会在每次收到远端连接时解析并连接 `local` 域名。URL 路径不属于 TCP 连接目标。默认 `tcp` 模式下，HTTPS 保持端到端传输：daemon 不终止 TLS，也不改写 Host、SNI 或请求路径。

#### 选择转发模式

| 需求 | 模式 |
| --- | --- |
| 转发 TCP，由客户端处理 TLS，包括 HTTPS/WSS、mTLS 或 HTTP/2 | 默认 `tcp`，省略 `mode` |
| 由 daemon 为固定 HTTPS/WSS 服务处理 TLS 和上游 Host/SNI | `http-gateway`，客户端使用 HTTP/WS |

TCP 模式端到端承载 HTTPS/WSS；gateway 模式接收 HTTP/WS，并使用 HTTPS/WSS 连接上游。仅写 `https://` endpoint 不会启用 gateway；
在 TCP 模式下，它只提供目标域名和端口。

Gateway 必须监听 loopback，SSH 服务器须使用 `GatewayPorts no` 或
`clientspecified`。客户端到 loopback 监听的连接是明文，服务器与 daemon 之间由 SSH 加密。

每条网关通道可选配 `gateway_timeouts = { connect_secs = 10, response_header_secs = 60 }`，分别限制新建连接和等待响应头的总时间。
HTTP 网关告警会标明失败类别，详见[上游故障排查](docs/troubleshooting.md#502-http-gateway-upstream-request-failed-1)。

完整操作见[使用示例](docs/HowToUse.md#访问固定的-httpswss-服务)，
配置语义与限制见[配置参考](docs/configuration.md#转发模式)。

### Web 状态页

HTTP 网关的 `status --verbose` 和 Web 状态会显示最近的上游结果、请求数、失败数、收到响应头前的耗时和最近的错误类别。`status --json` 在 `channels[].activity.gateway` 中提供这些数据。统计来自实际请求，不影响 SSH 就绪判断。

每条通道独立统计发往 SSH 和从 SSH 收到的字节数，保留最近八次状态变化。重连后继续累计，重启服务时清零。`status --json` 的 `channels[].activity.events` 包含时间戳。

`status --verbose` 和 Web 页面显示共享会话的活跃转发连接数、SSH 往返延迟、协商算法和最近一次断线原因。共用会话的各通道显示同一组数据，不应累加。延迟显示为横线表示暂无样本。认证失败时会区分凭证被拒绝和需要额外认证，并列出服务器提供的后续认证方式。

Web 状态页默认开启，启动时会打印 loopback URL。页面展示 channel 端点、健康
状态、重试次数、最近错误和主机密钥处置命令。HTTP Gateway 会显示模式标识、
远端 HTTP 监听地址和本地 HTTPS 上游，**Open upstream** 使用 HTTPS 打开上游。
页面中的健康状态表示 SSH 通道状态，不代表上游 HTTP 服务的可用性。

**Open local** 会为本机 TCP 地址生成 HTTP 链接。Unix Socket 和动态代理没有浏览器链接。设置 `[web].enabled = false` 可关闭
状态页；其他选项见[配置参考](docs/configuration.md#中文)。

### 凭证

`~/.ssh/config` 无法保存密码或 key passphrase。
仅靠 SSH config 无法完成认证时，添加 `[auth.<alias>]` 块（以 SSH config 中的 alias 作为 key）：

```toml
[auth.my-db]
# 只取消注释需要的一行。凭证以明文保存，请限制文件访问权限并避免提交到版本库。
# password = "SSH 登录密码"
# passphrase = "目标主机私钥口令"
```

`password` 的优先级高于 `IdentityFile`。配置后将使用密码认证；仅靠 SSH config 即可完成认证的 host 不需要 `[auth.*]` 块。

### 重连（全局）

```toml
[reconnection]
# max_retries             = 0     # default: 0 = 不限次数
# max_total_delay_secs    = 120   # 可选，默认不限制
# initial_delay_secs      = 1     # default: 1 秒
# max_delay_secs          = 30    # default: 30 秒
# use_exponential_backoff = true  # default: true
```

全部使用默认值时，可省略本节。

可选的 `max_total_delay_secs` 限制每轮累计重试等待时间，包含抖动，不含建连时间和外层退避。省略时不限制时间，设为 0 时每轮只尝试初次连接。即使 `max_retries = 0`，下一次等待将超出预算时也会进入外层退避。

每次重试都会加入 jitter。
有限重试轮次耗尽后仍会自动恢复，但会改用基础延迟最高 60 秒的第二层指数退避；session 成功建立后，两层计数都会重置。进程内 SSH 握手串行执行，以避免重连风暴。

## 命令

`schub` 和 `ssh-channels-hub` 共用配置和后台服务。用你常用的命令名生成补全脚本。在当前会话中执行对应 Shell 的一行即可。

```sh
# Bash
source <(schub completions bash)
# Zsh
autoload -Uz compinit && compinit && source <(schub completions zsh)
# Fish
schub completions fish | source
# PowerShell
schub completions powershell | Out-String | Invoke-Expression
```

| 命令 | 作用 |
|---|---|
| `start` | 前台运行（按 Ctrl+C 停止）。 |
| `start -D` / `--daemon` | 在后台以 daemon 模式运行，与终端分离。 |
| `stop` | 通过 IPC 通知运行中的进程优雅退出。 |
| `restart` | 停止当前服务，再以 daemon 模式重新启动。 |
| `status` | 显示服务状态、每条 channel 的实时健康状态（Connecting / Connected / Reconnecting / Failed / Stopped）、PID 和端点信息。添加 `--watch / -w` 可持续刷新，刷新间隔由 `--interval / -n` 控制（单位为秒，默认为 2）。 |
| `wait --timeout 30` | 等待服务运行且至少有一条通道并全部连接。加 `--channel NAME` 只等待指定的唯一通道。 |
| `status NAME` / `-v` / `--failed` | `status NAME` 查看唯一同名通道的详情，`status --verbose` 查看全部详情。`status --failed` 筛选失败、重连中的通道和上游降级的网关。筛选不改变全局 `ready` 和 `--require-all` 判断。 |
| `status --require-all` | 未全部就绪时返回非零退出码。脚本可对 `status`、`validate`、`test` 使用 `--json`。 |
| `port NAME` | 输出当前 TCP 监听端口。监听端写 `127.0.0.1:0` 可自动分配，重连后请重新查询。 |
| `test` | 通过 IPC 核对运行状态，检查本地监听和反向注册。用实际客户端验证端到端请求，详见[连接测试](docs/testing.md#中文)。 |
| 诊断帮助 | 查看[错误码与处理方法](docs/troubleshooting.md#诊断码)。 |
| `init [--ssh-config FILE]` | 交互创建配置，用 `-c FILE` 指定输出路径。 |
| `enable NAME`、`disable NAME` | 修改配置，下次启动或重启生效。`list --all` 同时列出已禁用通道。[分组示例](examples/grouped.toml) |
| `config expand [--json]` | 离线展开配置，保留禁用通道，省略认证覆盖配置。 |
| `list [--all] [--json]`、`add`、`remove` | [查看与编辑](docs/workflow.md#编辑通道)已有配置中的通道。编辑不支持符号链接，Unix 下文件须归当前用户所有且硬链接数为 1。 |
| `doctor [--json] [--timeout 5]` | 检查配置、本地认证材料、首跳 TCP 连通性、监听和固定本地上游。[探测范围](docs/workflow.md#doctor-1) |
| `validate` | 解析通道并列出配置问题。加 `--strict` 可在有警告时返回失败。 |
| `generate -o draft.toml` | 根据 SSH 别名生成注释模板。加 `--force` 可替换已有普通文件。 |
| `hosts` | 扫描 SSH config alias，显示本工具是否支持每个 host。脚本使用时可添加 `--format json`。 |

`start -D` 等待服务就绪，SSH 连接状态请另用 `status` 查看。`restart` 先检查配置再停止旧实例。`stop` 等待关闭完成。退出后实例锁文件会保留。

管理自定义配置时，启动、查看和停止都使用同一个 `-c FILE`。同一目录下不同文件名的配置各自管理运行文件。并行运行时请避免监听地址冲突。升级前请用旧版程序停止使用自定义文件名的旧实例。`hosts` 和 `generate` 用 `--ssh-config FILE` 指定 SSH 配置。

## 延伸阅读

- [故障排查](docs/troubleshooting.md#中文)——常见连接、主机密钥和端口问题。
- [配置参考](docs/configuration.md#中文)——每个字段和边界情况。
- [使用教程](docs/HowToUse.md#中文)——按任务组织的实际场景。
- [连接测试](docs/testing.md#中文)——验证配置的 channel。
- [架构](docs/architecture.md#中文)——channel、session 与重连之间如何协作。

## 许可证

MIT——见 [LICENSE](LICENSE)。
