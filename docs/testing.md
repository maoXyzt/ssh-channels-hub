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

Use the same config as the running service. The command exits nonzero for an empty configuration, unavailable IPC, a missing or ambiguous match, a channel outside Connected, or a failed local probe. Matching uses name, SSH alias, direction, mode and endpoints. Restart after edits. A status snapshot cannot establish that the destination application is reachable.

| Check | What it establishes |
|---|---|
| `validate` | Configuration and SSH alias resolution. No SSH login or application request. |
| `status` | The running process reports listener setup and SSH health. Without IPC, configured channels appear stopped. |
| `test` on local TCP | Checks live status and connects once without writing data. |
| `test` on a local Unix socket | Checks live status and connects without writing data. |
| `remote->local` | Checks the reported remote registration. Send a request from the SSH server to test traffic. |

Opening a local connection can still cause the service to open a connection to its target.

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

请使用运行实例的配置文件，编辑后重启服务。配置中无通道、IPC 不可用、无法唯一匹配、通道未连接或本机探测失败时，命令以非零状态退出。匹配依据为名称、SSH 别名、方向、模式和端点。状态快照无法证明目标应用可用。

| 检查 | 能确认什么 |
|---|---|
| `validate` | 解析配置和 SSH 别名。不会登录 SSH 或请求应用。 |
| `status` | 运行中的进程报告监听状态和 SSH 健康度。IPC 不可用时按配置显示已停止的通道。 |
| `test` 探测本机 TCP | 核对运行状态后只连接一次，不写入数据。 |
| `test` 探测本机 Unix Socket | 核对运行状态后连接套接字，不写入数据。 |
| `remote->local` | 检查服务报告的远端注册状态，请在 SSH 服务器上使用实际客户端验证。 |

即使不写入数据，建立本地连接也可能让服务向目标发起连接。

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
