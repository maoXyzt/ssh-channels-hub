# Testing Channel Connections / 测试 Channel 连接

> English | [中文](#中文)

## English

### Built-in test

After starting the service, test the local listeners for all `local->remote`
channels:

```bash
ssh-channels-hub test
ssh-channels-hub --config config.toml test
```

When running from source, put `--` before the application arguments:

```bash
cargo run -- test
cargo run -- --config config.toml test
```

Read the counts before interpreting success. A reverse-only configuration can pass with zero probes. The command reads the file on disk, so use the running instance’s configuration and restart after edits.

| Check | What it establishes |
|---|---|
| `validate` | Configuration and SSH alias resolution. No SSH login or application request. |
| `status` | The running process reports listener setup and SSH health. Without IPC, configured channels appear stopped. |
| `test` on local TCP | Connects, then tries a second connection and writes one `X` byte. A reset or broken pipe can expose failure. No application response is checked. |
| `test` on a local Unix socket | Only attempts to connect to the socket. |
| `remote->local` | Skipped. Run the application on the SSH server. |

Use a protocol client directly if sending an arbitrary byte is inappropriate.

### Manual verification

Choose one row matching your [example](../examples/README.md). Adjust aliases, ports and paths. Compare the response with the service directly on the destination machine.

| Example | Run on | Request and expected result |
|---|---|---|
| `local-forward` | Local | `psql -h 127.0.0.1 -p 15432 -U postgres -c 'SELECT 1'` returns 1 with valid credentials. |
| `remote-forward` | Server | `curl --noproxy '*' http://127.0.0.1:18080/` returns the local website. |
| `unix-local` | Local | `curl --noproxy '*' --unix-socket /home/alice/private/site.sock http://localhost/` returns the server website. |
| `unix-sockets` | Server | `curl --noproxy '*' --unix-socket /home/alice/private/web.sock http://localhost/` returns the local website. |
| `reverse-mixed` | Server | Try both `curl --noproxy '' -x http://127.0.0.1:7890 https://example.com` and `curl --noproxy '' -x socks5h://127.0.0.1:7890 https://example.com`. Both should fetch the page. |

With a dedicated test instance, stop it and repeat the same request. If the same page still loads, check for an unrelated listener, cached response or proxy before drawing conclusions.

### Domain-based remote forwards

For a channel that exposes an internal HTTPS service:

```toml
[[channels]]
name      = "internal-api"
hostname  = "edge-server"
direction = "remote->local"
remote    = "18443"
local     = "https://api.internal.example/v1"
```

First confirm that the daemon machine can access the service. Then check the
remote listener from the SSH server:

```bash
nc -zv 127.0.0.1 18443
```

Test HTTPS while preserving the original hostname for Host, SNI, and certificate
verification:

```bash
curl --noproxy '*' --connect-to 'api.internal.example:443:127.0.0.1:18443' \
  'https://api.internal.example/v1/models'
```

Replace `/v1/models` with a real endpoint and add any required authentication.
The `--connect-to` option only changes where curl connects; it does not change
the request URL. Do not use `http://` for an HTTPS destination in the default
TCP mode: the daemon passes TCP through unchanged and does not convert between
HTTP and HTTPS.

To try [HTTP gateway mode](../examples/http-gateway.toml), stop the previous instance. In the same channel set `mode = "http-gateway"` and `remote = "127.0.0.1:5443"`. Keep the HTTPS upstream in `local`. Validate and start the edited configuration on the hub machine. On the SSH server, use HTTP on port 5443. The hub handles the upstream Host, SNI and certificate verification.

```bash
curl --noproxy '*' -v 'http://127.0.0.1:5443/v1/models'
```

For a WebSocket endpoint, check the gateway handshake from the SSH server
(replace `/events` with the service's WebSocket path):

```bash
curl --noproxy '*' --http1.1 --include --no-buffer --max-time 5 \
  -H 'Connection: Upgrade' -H 'Upgrade: websocket' \
  -H 'Sec-WebSocket-Version: 13' \
  -H 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==' \
  'http://127.0.0.1:5443/events'
```

The WebSocket URL is `ws://127.0.0.1:5443/events`. Expect `101 Switching Protocols`
and `Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=`. Curl may time out after
five seconds because the upgraded connection stays open; this checks the handshake,
not WebSocket frame exchange. Add any authentication required by the service.

A `502` response means the daemon could not complete the upstream request;
check its logs for DNS, TCP, or TLS errors.

Check the service status or debug logs:

```bash
ssh-channels-hub status --watch
```

For foreground logs, stop the existing instance before running `ssh-channels-hub start --debug`. If a test fails, see [Troubleshooting](./troubleshooting.md#english).

## 中文

### 内置测试

服务启动后，测试所有 `local->remote` channel 的本地监听器：

```bash
ssh-channels-hub test
ssh-channels-hub --config config.toml test
```

从源码运行时，在参数前加 `--`：

```bash
cargo run -- test
cargo run -- --config config.toml test
```

先看计数再判断是否成功。配置只有反向通道时，命令可以在没有执行任何探测的情况下成功退出。命令读取磁盘上的配置，请指定运行实例所用的文件，编辑后重启服务。

| 检查 | 能确认什么 |
|---|---|
| `validate` | 解析配置和 SSH 别名。不会登录 SSH 或请求应用。 |
| `status` | 运行中的进程报告监听状态和 SSH 健康度。IPC 不可用时按配置显示已停止的通道。 |
| `test` 探测本机 TCP | 先连接，再尝试第二次连接并写入单字节 `X`。可发现部分连接重置、管道断开等问题，不检查应用响应。 |
| `test` 探测本机 Unix Socket | 只尝试连接套接字。 |
| `remote->local` | 跳过，请在 SSH 服务器上使用实际客户端。 |

如果协议不适合接收任意字节，请直接使用对应协议的客户端。

### 手动验证

根据[示例](../examples/README-zh.md)选择一行，替换端口、路径和用户名。将结果与直接在目标机器上访问服务的结果比较。

| 示例 | 执行位置 | 请求和预期结果 |
|---|---|---|
| `local-forward` | 本机 | 数据库认证通过后，`psql -h 127.0.0.1 -p 15432 -U postgres -c 'SELECT 1'` 返回 1。 |
| `remote-forward` | 远端 | `curl --noproxy '*' http://127.0.0.1:18080/` 返回本机网站。 |
| `unix-local` | 本机 | `curl --noproxy '*' --unix-socket /home/alice/private/site.sock http://localhost/` 返回远端网站。 |
| `unix-sockets` | 远端 | `curl --noproxy '*' --unix-socket /home/alice/private/web.sock http://localhost/` 返回本机网站。 |
| `reverse-mixed` | 远端 | 分别运行 `curl --noproxy '' -x http://127.0.0.1:7890 https://example.com` 和 `curl --noproxy '' -x socks5h://127.0.0.1:7890 https://example.com`，两者都应返回页面。 |

如果使用独立测试实例，可在停止后再次请求。若仍能看到相同页面，先检查其他监听器、缓存和代理设置。

### 基于域名的反向中转

假设通过以下 channel 暴露内网 HTTPS 服务：

```toml
[[channels]]
name      = "internal-api"
hostname  = "edge-server"
direction = "remote->local"
remote    = "18443"
local     = "https://api.internal.example/v1"
```

先确认运行 daemon 的本机可以访问该服务，然后在 SSH 服务器上检查远端监听：

```bash
nc -zv 127.0.0.1 18443
```

测试 HTTPS 时保留原始域名，以确保 Host、SNI 和证书校验正确：

```bash
curl --noproxy '*' --connect-to 'api.internal.example:443:127.0.0.1:18443' \
  'https://api.internal.example/v1/models'
```

把 `/v1/models` 换成真实接口，并按需添加认证信息。`--connect-to` 只改变
curl 实际连接的位置，不改变请求 URL。默认 TCP 模式下，目标是 HTTPS 服务时
不要使用 `http://`：daemon 只透传 TCP，不会在 HTTP 和 HTTPS 之间转换协议。

切换到 [HTTP 网关模式](../examples/http-gateway.toml)时，先停止原实例。将上述通道改为 `mode = "http-gateway"` 和 `remote = "127.0.0.1:5443"`，保留 `local` 的 HTTPS 上游。在本机重新验证并启动配置。随后在远端通过 HTTP 访问 5443 端口，Hub 负责上游 Host、SNI 和证书校验。

```bash
curl --noproxy '*' -v 'http://127.0.0.1:5443/v1/models'
```

WebSocket endpoint 应从 SSH 服务器使用下面的命令检查；将 `/events` 替换为实际路径，
并补充服务需要的认证。客户端 URL 为 `ws://127.0.0.1:5443/events`，成功握手返回
`101` 和 `Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=`。升级后连接保持打开，curl 五秒后超时属于预期；
此命令仅验证握手，不验证 WebSocket 帧收发。

```bash
curl --noproxy '*' --http1.1 --include --no-buffer --max-time 5 \
  -H 'Connection: Upgrade' -H 'Upgrade: websocket' \
  -H 'Sec-WebSocket-Version: 13' \
  -H 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==' \
  'http://127.0.0.1:5443/events'
```

`502` 表示 daemon 无法完成上游请求，应查看日志中的 DNS、TCP 或 TLS 错误。

查看运行状态或调试日志：

```bash
ssh-channels-hub status --watch
```

需要前台调试日志时，先停止已有实例，再运行 `ssh-channels-hub start --debug`。测试失败时见 [故障排查](./troubleshooting.md#中文)。
