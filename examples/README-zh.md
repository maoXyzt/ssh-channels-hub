# 配置示例

[English](README.md)

选择一个独立配置文件。每个文件都列出了等效的 OpenSSH 命令和验证命令，并标明在哪台机器上执行。

| 使用场景 | 配置文件 |
|---|---|
| 本机连接远端 PostgreSQL | [local-forward.toml](local-forward.toml) |
| 远端访问本机开发站点 | [remote-forward.toml](remote-forward.toml) |
| 远端通过本机网络访问外部资源，无需其他代理 | [reverse-socks5.toml](reverse-socks5.toml) |
| 远端复用本机已有的 HTTP 代理 | [reverse-proxy.toml](reverse-proxy.toml) |
| 远端访问本机网络中的 HTTPS 服务 | [internal-service.toml](internal-service.toml) |
| 与可信局域网设备共享远端网站 | [lan-sharing.toml](lan-sharing.toml) |
| 经跳板机访问内网 Web 服务 | [proxy-jump.toml](proxy-jump.toml) |
| 同一 SSH 会话混合双向转发，另一台服务器提供 Redis | [multiple-channels.toml](multiple-channels.toml) |
| 为不稳定的 SSH 连接调整指数退避 | [reconnection.toml](reconnection.toml) |

## 运行示例

在仓库根目录把示例复制到一个新路径，按实际服务修改别名和端口。在 `~/.ssh/config` 中配置主机，并在启动前核对主机密钥。

```sshconfig
Host my-server
    HostName ssh.example.com
    User alice
    IdentityFile ~/.ssh/id_ed25519
```

```sh
cp examples/reverse-socks5.toml my-tunnel.toml
# 修改 my-tunnel.toml 后再执行下面的命令。
ssh-channels-hub validate my-tunnel.toml
ssh-channels-hub start -c my-tunnel.toml
```

按 Ctrl+C 停止。组合多个场景时，将各文件的 `[[channels]]` 段复制到同一文件，确保名称唯一且监听地址不冲突。

## 反向 SOCKS5

在 SSH 服务器上执行。使用 `socks5h` 时，curl 将域名交给运行 SSH Channels Hub 的本机解析。使用 `socks5` 时，curl 在远端自行解析。只有配置了代理的应用会使用隧道。

```sh
curl --proxy socks5h://127.0.0.1:1080 https://example.com
git -c http.proxy=socks5h://127.0.0.1:1080 ls-remote https://github.com/rust-lang/rust.git HEAD
export ALL_PROXY=socks5h://127.0.0.1:1080
curl https://example.com
unset ALL_PROXY
```

SOCKS5 仅支持无认证的 TCP CONNECT。能访问该端口的用户也能访问本机可达的内网服务。请使用可信服务器，保留回环监听，并确认 sshd 没有通过 `GatewayPorts yes` 强制监听所有网卡。

## 跳板机

使用 `proxy-jump.toml` 时，在 `~/.ssh/config` 中添加以下别名。跳板机需使用无口令私钥，并在 `known_hosts` 中核对两台主机的密钥。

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
