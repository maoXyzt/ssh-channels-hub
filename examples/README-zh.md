# 配置示例

[English](README.md) · [配置参考](../docs/configuration.md#中文) · [故障排查](../docs/troubleshooting.md#中文)

**本机**运行 SSH Channels Hub，**远端**是 SSH 服务器。箭头从发起连接的应用指向目标。每份 TOML 可独立使用，文件头列有验证命令，有等效 OpenSSH 命令时也会列出。

短命令 `schub` 从 v0.12.0 起可用。分组与启停命令需 v0.13.0。用 `schub -c 文件名 list` 检查任意示例，无需 SSH 登录。

## 1. 快速选择

| 需求 | 配置文件 | 在哪里验证 |
|---|---|---|
| 本机连接远端 PostgreSQL | [local-forward.toml](local-forward.toml) | 本机 |
| 远端 Unix Socket 正向和反向转发 | [unix-sockets.toml](unix-sockets.toml) | 本机和远端 |
| 本机 Unix Socket 连接远端 TCP 或 Unix Socket | [unix-local.toml](unix-local.toml) | 本机（Unix） |
| 远端访问本机开发站点 | [remote-forward.toml](remote-forward.toml) | 远端 |
| 远端通过本机网络访问多个目标，无需额外代理 | [reverse-socks5.toml](reverse-socks5.toml) · [reverse-http.toml](reverse-http.toml) · [reverse-mixed.toml](reverse-mixed.toml) | 远端 |
| 远端复用本机已有的 HTTP 代理 | [forward-existing-proxy.toml](forward-existing-proxy.toml) | 远端 |
| 远端应用直接使用 HTTPS/WSS | [https-passthrough.toml](https-passthrough.toml) | 远端 |
| 远端应用用 HTTP/WS 访问 HTTPS/WSS 服务 | [http-gateway.toml](http-gateway.toml) | 远端 |
| 经跳板机访问内网网站 | [proxy-jump.toml](proxy-jump.toml) | 本机 |
| 由 A 中转，让 B 访问 C | [ssh-relay.toml](ssh-relay.toml) | B |
| 与可信设备共享隧道 | [lan-sharing.toml](lan-sharing.toml) | 局域网设备 |
| 在两台服务器上管理三条隧道 | [multiple-channels.toml](multiple-channels.toml) | 本机和远端 |
| 调整断线后的重试间隔 | [reconnection.toml](reconnection.toml) | 本机 |

### 分组与启停

将 [grouped.toml](grouped.toml) 复制为 `project.toml`。默认只有数据库通道启用。启动本地 3000 端口的测试站点后执行以下命令。

```sh
schub -c project.toml list --all
schub -c project.toml enable preview
schub -c project.toml validate
schub -c project.toml config expand
schub -c project.toml disable preview
```

## 2. 第一次运行

以下演示让远端读取本机的一条测试消息。先[安装工具](../README-zh.md#快速开始)，下载示例或在仓库根目录操作。下面的命令使用 POSIX shell。

**准备 SSH。** 在本机 `~/.ssh/config` 配置可用的别名。替换以下占位值，核对服务器指纹并确认主机密钥已记录在 `known_hosts` 中。

```sshconfig
Host my-server
    HostName ssh.example.com
    User alice
    IdentityFile ~/.ssh/id_ed25519
```

**本机终端 A。** 如果已有网站在 `127.0.0.1:3000` 运行，可直接使用它。否则用 Python 3 创建只含测试消息的临时站点，保持运行。

```sh
site=$(mktemp -d)
printf 'Tunnel OK\n' > "$site/index.html"
python3 -m http.server 3000 --bind 127.0.0.1 --directory "$site"
```

**本机终端 B。** 根据文件位置选择一条复制命令。请先确认当前目录没有同名的 `my-tunnel.toml`。

- 在仓库根目录运行 `cp examples/remote-forward.toml my-tunnel.toml`
- 若已单独下载示例到当前目录，运行 `cp remote-forward.toml my-tunnel.toml`

按实际情况修改副本中的主机别名和端口，再校验并启动。保持前台进程运行。

```sh
schub -c my-tunnel.toml list
schub -c my-tunnel.toml validate
schub -c my-tunnel.toml doctor
schub -c my-tunnel.toml start
```

**远端终端。** 在 `my-server` 上执行以下命令。看到 `Tunnel OK` 或已有站点的内容，说明请求已到达本机。

```sh
curl --noproxy '*' http://127.0.0.1:18080/
```

**验证后停止。** 在终端 B 按 Ctrl+C，再停止终端 A 的临时站点。试用其他示例时，换掉复制命令中的文件名，按下文选择验证位置和命令。

**后台运行。** 先停止前台实例。测试实际请求时，保留或重新启动本地站点。同目录下不同配置文件可同时运行，注意避免监听地址冲突。用同一份配置管理后台进程。

```sh
schub -c my-tunnel.toml start -D
schub -c my-tunnel.toml wait --channel dev-site
schub -c my-tunnel.toml status dev-site
schub -c my-tunnel.toml stop
```

## 3. 基础端口转发

### 本机访问远端数据库

`psql → 127.0.0.1:15432 → SSH → my-server:5432`

`local-forward.toml` 假设 PostgreSQL 在远端回环地址监听。替换数据库用户名，在本机执行 `psql -h 127.0.0.1 -p 15432 -U postgres`。数据库认证仍由 PostgreSQL 负责。

### 远端访问本机网站

`my-server:18080 → SSH → 127.0.0.1:3000`

第 2 节使用的 `remote-forward.toml` 只暴露一个站点。若开发服务器监听其他端口，修改 `local`。远端访问的端口由 `remote` 决定。

### Unix Socket

先复制一份示例，保留需要的通道。将 `my-server`、用户名、绝对路径和端口替换为实际值。目标服务必须已经运行。监听路径必须空闲。创建本机监听目录时，在本机执行 `mkdir -m 700 "$HOME/private"`（假设目录尚不存在）。在 TOML 中写展开后的路径。

| 入口 → 目标 | 在哪里验证 | 命令 |
|---|---|---|
| 本机 TCP → 远端 PostgreSQL 套接字 | 本机 | `psql -h 127.0.0.1 -p 15432 -U postgres -c 'SELECT 1'` |
| 远端套接字 → 本机 Web 服务 | 远端 | `curl --noproxy '*' --unix-socket /home/alice/private/web.sock http://localhost/` |
| 本机套接字 → 远端 TCP | 本机 | `curl --noproxy '*' --unix-socket /home/alice/private/site.sock http://localhost/` |
| 本机套接字 → 远端套接字 | 本机 | `curl --noproxy '*' --unix-socket /home/alice/private/app.sock http://localhost/` |

前两行对应 `unix-sockets.toml`，后两行对应 `unix-local.toml`。反向监听目录要在远端准备。详见[双向操作教程](../docs/HowToUse.md#36-unix-socket-转发)。

## 4. 让远端使用本机网络

使用可信服务器，保留回环监听。能连接代理端口的远端用户也可能访问本机可达的内网资源。确认 sshd 没有通过 `GatewayPorts yes` 强制监听所有网卡。

### HTTP / Mixed

只需要 HTTP 代理时，在本机启动 `reverse-http.toml`。将 `my-server` 改为你的 SSH 别名。

```sh
ssh-channels-hub start -c examples/reverse-http.toml
```

在远端分别测试 HTTP 和 HTTPS。两条命令的代理地址都使用 `http://`。访问 HTTPS 时，客户端通过 CONNECT 建立隧道并验证目标证书，Hub 不解密 TLS 流量。

```sh
curl --noproxy '' -x http://127.0.0.1:8080 http://example.com
curl --noproxy '' -x http://127.0.0.1:8080 https://example.com
```

若同一端口还要支持 SOCKS5，在本机改用 `ssh-channels-hub start -c examples/reverse-mixed.toml`。该示例监听 7890。在远端用子 shell 临时设置代理，退出后原有环境不变。

```sh
(
  export http_proxy=http://127.0.0.1:7890
  export https_proxy="$http_proxy"
  export ALL_PROXY=socks5h://127.0.0.1:7890
  unset no_proxy
  export NO_PROXY=localhost,127.0.0.1,::1
  curl https://example.com
  curl --noproxy '' -x "$ALL_PROXY" https://example.com
)
```

上面的变量适用于支持它们的客户端。`ALL_PROXY` 需要 SOCKS5 支持，使用纯 HTTP 示例时请省略这一行，并把 HTTP 代理端口改为 8080。以下命令在远端为单次操作指定 HTTP 代理，不修改工具的永久配置。

```sh
git -c http.proxy=http://127.0.0.1:8080 ls-remote https://github.com/rust-lang/rust.git HEAD
python -m pip --proxy http://127.0.0.1:8080 index versions requests
npm --https-proxy=http://127.0.0.1:8080 view react version
```

### 内置 SOCKS5

`my-server:1080 → SSH → SSH Channels Hub → example.com:443`

`reverse-socks5.toml` 使用 `mode = "socks5"`，无需另装代理。仅支持无认证的 TCP CONNECT。在远端执行以下命令。`socks5h` 将域名交给本机解析，`socks5` 让 curl 在远端解析。

```sh
curl --noproxy '' --proxy socks5h://127.0.0.1:1080 https://example.com
git -c http.proxy=socks5h://127.0.0.1:1080 ls-remote https://github.com/rust-lang/rust.git HEAD
```

对支持 `ALL_PROXY` 的远端应用，也可以在子 shell 中临时启用代理。

```sh
(
  unset http_proxy HTTP_PROXY https_proxy HTTPS_PROXY all_proxy no_proxy NO_PROXY
  export ALL_PROXY=socks5h://127.0.0.1:1080
  curl https://example.com
)
```

### 复用已有 HTTP 代理

`my-server:17890 → SSH → 127.0.0.1:7890 → example.com:443`

若希望沿用本机代理的分流规则，选择 `forward-existing-proxy.toml`。先将 `local` 改为代理实际的 HTTP 或混合端口。在远端执行 `curl --noproxy '' -x http://127.0.0.1:17890 https://example.com`。

## 5. 访问固定 HTTPS 服务

两个示例都由本机解析 `api.internal.example`。请把配置和命令里的域名换成实际服务，并使用有效的请求路径。选择哪一个取决于谁处理 TLS。

### HTTPS 透传

`my-server:18443 → SSH → api.internal.example:443`

使用 `https-passthrough.toml` 时，远端客户端验证证书。适合需要 mTLS、HTTP/2 或端到端 TLS 的场景。在远端用 `--connect-to` 改变连接地址，保留原域名供 TLS SNI 和 HTTP Host 使用。

```sh
curl --noproxy '*' --connect-to api.internal.example:443:127.0.0.1:18443 https://api.internal.example/health
```

### HTTP Gateway

`my-server:5443 (HTTP/WS) → SSH → SSH Channels Hub → api.internal.example:443 (HTTPS/WSS)`

`http-gateway.toml` 显式启用 `mode = "http-gateway"`。本机验证上游证书并处理 Host 和 SNI。远端应用到回环端口这一段是明文，必须使用可信服务器和 `GatewayPorts no` 或 `clientspecified`。在远端执行 `curl --noproxy '*' http://127.0.0.1:5443/health`。

## 6. 跳板机与局域网

### SSH 中转

在 A 上运行支持 `via_ssh` 的版本（v0.13.0 尚未支持）。A 需要能登录两个 SSH 别名，请先核实两端主机密钥。B（`my-server`）要允许远程转发并保留回环绑定，C（`other-server`）要允许直接 TCP 转发。B 上的其他用户也可能访问该端口，请检查 B 的 `GatewayPorts` 策略和目标服务的认证设置。

在 C 上选择只含公开测试文件的目录，运行 `python3 -m http.server 8080 --bind 127.0.0.1`。在 A 的仓库根目录运行以下命令。

```sh
schub -c examples/ssh-relay.toml validate
schub -c examples/ssh-relay.toml start -D
schub -c examples/ssh-relay.toml wait --channel web --timeout 30
```

在 B 上运行 `curl --noproxy '*' http://127.0.0.1:18080/`，预期看到 C 的目录列表。最后在 A 上执行 `schub -c examples/ssh-relay.toml stop`，再停止 C 上的测试站点。

### ProxyJump

`127.0.0.1:18080 → bastion → private-server:80`

使用 `proxy-jump.toml` 时，在本机 `~/.ssh/config` 配置两个别名。跳板机需要无口令私钥，提前核对两台主机的密钥。启动后在本机运行 `curl --noproxy '*' http://127.0.0.1:18080`。

```sshconfig
Host bastion
    HostName bastion.example.com
    User alice
    IdentityFile ~/.ssh/id_ed25519

Host private-server
    HostName web.internal.example
    User alice
    IdentityFile ~/.ssh/id_ed25519
    ProxyJump bastion
```

### 局域网共享

`LAN → 192.168.1.10:18080 → SSH → my-server:80`

在 `lan-sharing.toml` 和验证命令中替换本机局域网 IP。先用防火墙限制来源，再从可信设备执行 `curl --noproxy '*' http://192.168.1.10:18080`。局域网设备到本机这一段 HTTP 流量没有 SSH 加密。

## 7. 管理多个隧道

### 多主机与多通道

`multiple-channels.toml` 的前两条通道共用到 `my-server` 的 SSH 会话。第三条单独连接 `other-server`。先配置两个别名，并在本机启动第 2 节的测试站点。

| 流量方向 | 验证位置 | 命令 |
|---|---|---|
| `18080 → my-server:80` | 本机 | `curl --noproxy '*' http://127.0.0.1:18080` |
| `my-server:13000 → 3000` | 远端 `my-server` | `curl --noproxy '*' http://127.0.0.1:13000` |
| `16379 → other-server:6379` | 本机 | `redis-cli -p 16379 PING` |

### 自动重连

`127.0.0.1:18080 → SSH → my-server:80`

`reconnection.toml` 设置初始延迟 2 秒、基础退避上限 20 秒（另加抖动）。达到五次重试或下一次等待会使累计等待超过 55 秒时，进入外层恢复循环。将它复制为 `my-tunnel.toml` 并启动后，在另一个本机终端运行 `ssh-channels-hub status -c my-tunnel.toml --watch`。网络恢复后，再用 `curl --noproxy '*' http://127.0.0.1:18080` 验证。

组合示例时，将各个 `[[channels]]` 段放入同一文件，保持名称唯一并避免监听冲突。全局 `[reconnection]` 和 `[web]` 各保留一份，放在所有通道前面，适用于整个进程。

## 8. 安全与排查

- 远端端口只供可信用户使用。确认 sshd 允许远程转发，并检查实际监听地址，尤其是共享服务器上的无认证代理。
- `validate` 检查配置。`validate --strict my-tunnel.toml` 遇到警告也会返回失败。启动后用 `ssh-channels-hub status -c my-tunnel.toml` 查看连接状态。若端口已被占用，修改监听端口及对应的验证命令。
- `test` 检查运行状态、本机监听和反向注册。反向转发需要登录远端执行示例中的验证命令。若隧道已连接但请求失败，先在负责连接目标的机器上检查 DNS 和目标服务。
