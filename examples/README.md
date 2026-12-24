# Configuration examples

[中文](README-zh.md)

Choose one file. Each includes the corresponding OpenSSH command and a check labelled with the machine to run it on.

| Goal | Configuration |
|---|---|
| Connect to PostgreSQL on the server from this machine | [local-forward.toml](local-forward.toml) |
| Let the server reach a local development site | [remote-forward.toml](remote-forward.toml) |
| Use this machine’s network from the server without a separate proxy | [reverse-socks5.toml](reverse-socks5.toml) |
| Forward an existing local HTTP proxy to the server | [reverse-proxy.toml](reverse-proxy.toml) |
| Reach an internal HTTPS service resolved by this machine | [internal-service.toml](internal-service.toml) |
| Share a remote website with trusted LAN devices | [lan-sharing.toml](lan-sharing.toml) |
| Reach a private web server through a bastion | [proxy-jump.toml](proxy-jump.toml) |
| Share one SSH session for two forwards and use a second server for Redis | [multiple-channels.toml](multiple-channels.toml) |
| Tune exponential backoff for an intermittent SSH connection | [reconnection.toml](reconnection.toml) |

## Run an example

From the repository root, copy a file to a new path. Replace the aliases and ports to match your services. Define hosts in `~/.ssh/config` and verify their host keys before starting.

```sshconfig
Host my-server
    HostName ssh.example.com
    User alice
    IdentityFile ~/.ssh/id_ed25519
```

```sh
cp examples/reverse-socks5.toml my-tunnel.toml
# Edit my-tunnel.toml before running the following commands.
ssh-channels-hub validate my-tunnel.toml
ssh-channels-hub start -c my-tunnel.toml
```

Use Ctrl+C to stop. To combine examples, copy their `[[channels]]` blocks into one file. Keep channel names and listener addresses distinct.

## Reverse SOCKS5

Run these on the SSH server. With `socks5h`, the application sends the hostname to SSH Channels Hub for resolution on your machine. With `socks5`, curl resolves it on the server. Only applications configured to use the proxy will use the tunnel.

```sh
curl --proxy socks5h://127.0.0.1:1080 https://example.com
git -c http.proxy=socks5h://127.0.0.1:1080 ls-remote https://github.com/rust-lang/rust.git HEAD
export ALL_PROXY=socks5h://127.0.0.1:1080
curl https://example.com
unset ALL_PROXY
```

SOCKS5 accepts unauthenticated TCP CONNECT requests. Anyone who can reach the port can access destinations reachable from your machine, including private services. Use a trusted server, keep the loopback bind and check that sshd does not force a wildcard bind with `GatewayPorts yes`.

## ProxyJump

For `proxy-jump.toml`, add these aliases to `~/.ssh/config`. Use an unencrypted key for the jump host and verify both host keys in `known_hosts`.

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
