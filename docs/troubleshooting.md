# Troubleshooting / 故障排查

> English | [中文](#中文)

## English

### Diagnostic codes

- `CONFIG_INVALID` Validate the selected file and SSH aliases.
- `AUTH_MATERIAL` Check for an empty password or an unreadable key and verify the passphrase.
- `SSH_UNREACHABLE` Check the first hop and firewall.
- `PORT_IN_USE` Free the local port or use port zero.
- `LISTENER_BIND` Check address and socket directory permissions.
- `LISTENER_UNAVAILABLE` Compare the live listener with the file.
- `UPSTREAM_UNAVAILABLE` Check the local destination and TLS trust.
- `PROBE_TIMEOUT` Check latency before raising --timeout.
- `SERVICE_STATUS` Check daemon metadata for this file.
- `CHANNEL_CHECKS` Inspect each failed doctor check.
- `TEST_FAILED` Check daemon state and run doctor.
- `CHANNEL_SELECTION` Choose a unique channel name.

### Host key / `known_hosts`

#### Missing host key

Use the SSH alias from the channel. For example, run `ssh bastion`, log out, then run `ssh inner-db` for the target behind it. Confirm **each** displayed fingerprint through a trusted channel before accepting it. The hub reads `~/.ssh/known_hosts`. If the aliases live in a custom SSH config, pass the same file to [OpenSSH](https://man.openbsd.org/ssh.1#F) with `ssh -F FILE bastion` and `ssh -F FILE inner-db`. Replace `FILE` with the path from `ssh_config`. If OpenSSH stores keys elsewhere, make sure the verified entries also exist in the hub’s file.

A scan only collects keys. Verify the exact keys before installing them. See the [OpenSSH keyscan manual](https://man.openbsd.org/ssh-keyscan.1). Recheck the affected route after restarting the service.

#### Changed host key

The key presented by the server no longer matches the existing
`known_hosts` entry. Treat this as a possible man-in-the-middle attack until
the change is confirmed by the server administrator. After verification,
remove the stale entry (for example with `ssh-keygen -R`) and connect once to
record the new key.

### SSH config alias not found

`Channel '...' references host alias '...', but no Host ... block exists` means
`hostname` is misspelled or the alias is missing from `~/.ssh/config`.

### Local port already in use

`Address(es) already in use` means another process owns the configured `local`
address. Change the port or stop that process. Find it with
`lsof -i :PORT` (Linux/macOS) or `netstat -ano | findstr :PORT` (Windows).

### Privileged local port

If the OS denies a bind, try an unused high port such as `18080`. Check local access policy before changing privileges.

### SSH connection or authentication fails

Run `ssh <alias>` manually first to isolate SSH config, network, or key
permission problems.

### Encrypted private key

Set `[auth.<alias>] passphrase = "..."` for an encrypted target key.

### Channel forwarding fails

Check the destination from the machine that dials it. For `local->remote` this is the server. For `remote->local` this is the hub machine. Test the listener from the opposite side. See the [verification matrix](testing.md#manual-verification).

| Symptom | Next check |
|---|---|
| `Connected` but the request fails | Confirm the application protocol, port and hostname. Try the same request directly at the destination. Check the server’s forwarding policy. |
| `status` shows a different service | Check `-c FILE`. Use the exact filename used at startup, including case and symlink spelling. |
| Proxy client bypasses the tunnel | Check `NO_PROXY` and `no_proxy`. Use the explicit proxy commands in the [examples](../examples/README.md#http--mixed). |
| Routes recover together | Compatible channels share an SSH session. Compare the previous disconnect reason and retry state in `status -w`. |

### Unix socket failures

- For a **local listener**, check the parent with `ls -ld /home/alice/private`. Use a private directory owned by the hub user (mode `0700`) and a free filename. Use a short absolute path. Outside macOS, check that `/proc/self/fd` is accessible.
- For a **remote socket**, check [AllowStreamLocalForwarding](https://man.openbsd.org/sshd_config.5#AllowStreamLocalForwarding) and the SSH account's access. A forward to a server socket needs `local` or `yes`. A server socket listener needs `remote` or `yes`.
- For **address in use**, check the listener owner and any running services before removing a confirmed stale socket. The hub never removes remote files. A denied socket registration fails the channel for this session without triggering a reconnect. The next session retries it. After fixing the cause, restart to retry immediately.

### `400 The plain HTTP request was sent to HTTPS port`

The tunnel is working: this response comes from the destination HTTP server.
The client used `http://` to contact a destination that requires HTTPS. Use an
`https://` request URL. For a domain-based `remote->local` channel, curl can
preserve the original Host, SNI, and certificate name while connecting through
the forwarded port:

```bash
curl --noproxy '*' --connect-to 'api.internal.example:443:127.0.0.1:18443' \
  'https://api.internal.example/v1/models'
```

In the default TCP mode, the URL scheme in `local` selects the default
destination port; it does not make the daemon terminate TLS or convert HTTP to
HTTPS. See [Testing Channel Connections](./testing.md#domain-based-remote-forwards).

### `502 HTTP gateway upstream request failed`

In `http-gateway` mode, the daemon could not complete the request to the
configured HTTPS gateway. Run with `start --debug` and check the logged DNS,
connection, or TLS error. The daemon machine must be able to resolve and reach
the gateway and trust its certificate. Use `http://127.0.0.1:<port>/...` on the
remote client, not an HTTPS loopback URL.

Use the warning’s `failure` field to choose the next check on the daemon host.
Check name resolution for `dns`, the listener and firewall for `tcp`, and
the certificate chain, hostname and handshake for `tls`. For `http`, check
the request stream and upstream HTTP/1.1 exchange. A local `504` with
`response_timeout` means the request did not receive response headers within
the header deadline (default 300 seconds), including connection setup and upload time.
For `connect_timeout`, check DNS, TCP and TLS against `gateway_timeouts.connect_secs`. A status returned
by the upstream itself passes through without this warning.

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

### Debug logs

`ssh-channels-hub start --debug` logs each channel's SSH handshake, channel
open, and reconnection attempts.

Detailed validation messages are listed in the
[configuration error reference](./configuration.md#6-configuration-error-reference).

## 中文

### 诊断码

- `CONFIG_INVALID` 检查配置路径、TOML 和 SSH 别名。
- `AUTH_MATERIAL` 检查密码是否为空，或核对本地密钥文件及口令。
- `SSH_UNREACHABLE` 检查首跳地址、端口和防火墙。
- `PORT_IN_USE` 释放本地端口或使用动态端口 0。
- `LISTENER_BIND` 检查监听地址和套接字目录权限。
- `LISTENER_UNAVAILABLE` 核对实际监听与配置。
- `UPSTREAM_UNAVAILABLE` 检查本地上游和 TLS 信任。
- `PROBE_TIMEOUT` 排查网络延迟，再考虑调大 --timeout。
- `SERVICE_STATUS` 检查对应配置的守护进程通信信息。
- `CHANNEL_CHECKS` 逐项检查 doctor 报告中的失败原因。
- `TEST_FAILED` 检查服务状态并运行 doctor。
- `CHANNEL_SELECTION` 指定唯一的通道名。

### 主机密钥 / `known_hosts`

#### 缺少主机密钥记录

使用配置中的 SSH 别名。经过跳板时先运行 `ssh bastion`，退出后再运行 `ssh inner-db` 登录目标机。分别通过可信渠道核对指纹，确认一致后再接受。Hub 读取 `~/.ssh/known_hosts`，指定其他 SSH 配置文件不会改变该路径。若别名定义在自选文件中，用 [OpenSSH 的 -F 选项](https://man.openbsd.org/ssh.1#F) 分别运行 `ssh -F FILE bastion` 和 `ssh -F FILE inner-db`。将 `FILE` 替换为 `ssh_config` 指向的文件。如果 OpenSSH 将密钥保存在其他位置，确认已核验的记录也存在于 Hub 读取的文件中。

扫描只能收集密钥，写入前要逐一验证收集到的密钥。参见 [OpenSSH 密钥扫描手册](https://man.openbsd.org/ssh-keyscan.1)。重启服务后再检查受影响的路由。

#### 主机密钥已变更

服务器当前提供的主机密钥与 `known_hosts` 中已有记录不一致。在确认变更确实
来自服务器管理员之前，应按潜在中间人攻击处理。确认无误后，删除旧记录（例如
使用 `ssh-keygen -R`），再连接一次写入新密钥。

### SSH config alias 不存在

`Channel '...' references host alias '...', but no Host ... block exists` 表示
`hostname` 拼写有误，或 `~/.ssh/config` 中没有对应的 alias。

### 本地端口已被占用

`Address(es) already in use` 表示配置的 `local` 地址已被其他进程占用。更换端口
或停止该进程即可。可以使用 `lsof -i :PORT`（Linux/macOS）或
`netstat -ano | findstr :PORT`（Windows）查找占用方。

### 特权端口

如果系统拒绝绑定，先改用 `18080` 等空闲高端口。需要保留原端口时，请核对系统的端口权限策略。

### SSH 连接或认证失败

先手动运行 `ssh <alias>`，以区分 SSH config、网络或 key 权限问题。

### 加密私钥

目标 key 被加密时，添加 `[auth.<alias>] passphrase = "..."`。

### Channel 转发失败

在负责连接目标的一侧直接访问服务。正向转发在远端检查目标，反向转发在本机检查目标。再从另一侧访问监听器，参见[验证表](testing.md#手动验证)。

| 现象 | 下一步 |
|---|---|
| `Connected` 但请求失败 | 核对协议、端口和主机名。在目标侧直接发起相同请求，并检查服务器转发策略。 |
| `status` 显示另一组通道 | 检查 `-c FILE`。文件名、大小写和符号链接应与启动时一致。 |
| 代理客户端绕过隧道 | 检查 `NO_PROXY` 和 `no_proxy`。使用[示例](../examples/README-zh.md#http--mixed)中的显式代理命令。 |
| 多条通道同时重连 | 兼容通道共享 SSH 会话。用 `status -w` 对照上次断线原因和重试状态。 |

### Unix Socket 故障

- **本机监听**。用 `ls -ld /home/alice/private` 检查父目录。目录需归运行用户所有，权限为 `0700`，路径应简短、绝对且未被占用。macOS 以外的 Unix 系统还要确认 `/proc/self/fd` 可访问。
- **远端套接字**。检查 [AllowStreamLocalForwarding](https://man.openbsd.org/sshd_config.5#AllowStreamLocalForwarding) 和 SSH 用户的文件访问权限。正向连接远端套接字需要 `local` 或 `yes`，反向监听远端套接字需要 `remote` 或 `yes`。
- **路径已占用**。先检查文件所有者和运行中的服务，确认是残留套接字后再清理。Hub 不会删除远端文件。远端套接字注册被拒后，该通道在本次会话中失败，不会因此触发重连。下一次建连时会重新注册。修复后可重启服务立即重试。

### `400 The plain HTTP request was sent to HTTPS port`

这个响应来自目标 HTTP 服务器，说明隧道已经连通。原因是客户端使用
`http://` 访问了要求 HTTPS 的目标，应改用 `https://` 请求 URL。对于基于域名的
`remote->local` channel，curl 可以在通过转发端口连接时保留原始 Host、SNI
和证书域名：

```bash
curl --noproxy '*' --connect-to 'api.internal.example:443:127.0.0.1:18443' \
  'https://api.internal.example/v1/models'
```

默认 TCP 模式下，`local` 中的 URL scheme 只用于选择默认目标端口；daemon 不会
终止 TLS，也不会把 HTTP 转成 HTTPS。完整测试步骤见[测试 Channel 连接](./testing.md#基于域名的反向中转)。

### `502 HTTP gateway upstream request failed`

在 `http-gateway` 模式下，daemon 无法完成到所配置 HTTPS gateway 的请求。使用
`start --debug` 查看日志中的 DNS、连接或 TLS 错误。daemon 所在机器必须能够解析
并访问 gateway，且信任其证书。远端客户端应使用 `http://127.0.0.1:<port>/...`，
而不是 HTTPS loopback URL。

根据告警中的 `failure` 字段在 daemon 所在机器上排查。
`dns` 检查域名解析，`tcp` 检查监听端口和防火墙，`tls` 检查证书链、主机名和握手，
`http` 检查请求流和上游 HTTP/1.1 交互。本地返回 `504` 且日志出现
`response_timeout` 表示在指定时间内没有收到响应头（默认 300 秒），计时包括建连和上传。
遇到 `connect_timeout` 时检查 DNS、TCP、TLS 耗时和 `gateway_timeouts.connect_secs`。
上游直接返回的状态码会原样转发，不触发这条告警。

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

### 调试日志

`ssh-channels-hub start --debug` 会打印每个 channel 的 SSH 握手、channel 打开和
重连尝试等信息。

具体配置校验错误见 [配置错误参考](./configuration.md#6-配置错误参考)。
