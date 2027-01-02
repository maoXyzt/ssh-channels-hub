# Configuration examples

[中文](README-zh.md) · [Configuration reference](../docs/configuration.md) · [Troubleshooting](../docs/troubleshooting.md)

**Local** means the machine running SSH Channels Hub. **Server** means the SSH server. Arrows run from the requesting application to its destination. Each TOML file stands alone and includes verification commands and, where available, an OpenSSH equivalent.

The short command `schub` requires v0.12.0 or newer. Grouping and toggling require v0.13.0. Inspect any example offline with `schub -c FILE list`.

## 1. Choose a configuration

| Goal | File | Where to test |
|---|---|---|
| Connect to PostgreSQL on the server | [local-forward.toml](local-forward.toml) | Local |
| Forward to or from a server socket | [unix-sockets.toml](unix-sockets.toml) | Local and server |
| Listen on a local socket for a remote TCP or Unix service | [unix-local.toml](unix-local.toml) | Local (Unix) |
| Reach a local development site from the server | [remote-forward.toml](remote-forward.toml) | Server |
| Reach multiple destinations without a separate proxy | [reverse-socks5.toml](reverse-socks5.toml) · [reverse-http.toml](reverse-http.toml) · [reverse-mixed.toml](reverse-mixed.toml) | Server |
| Reuse a local HTTP proxy | [forward-existing-proxy.toml](forward-existing-proxy.toml) | Server |
| Keep HTTPS/WSS end to end | [https-passthrough.toml](https-passthrough.toml) | Server |
| Use HTTP/WS to reach an HTTPS/WSS service | [http-gateway.toml](http-gateway.toml) | Server |
| Reach a private website via a bastion | [proxy-jump.toml](proxy-jump.toml) | Local |
| Access C from B through A | [ssh-relay.toml](ssh-relay.toml) | B |
| Share a tunnel with trusted devices | [lan-sharing.toml](lan-sharing.toml) | LAN device |
| Manage three tunnels across two servers | [multiple-channels.toml](multiple-channels.toml) | Local and server |
| Tune retry delays | [reconnection.toml](reconnection.toml) | Local |

### Grouping and toggling

Copy [grouped.toml](grouped.toml) to `project.toml`. Only the database channel starts by default. Start the local test site on port 3000 before enabling the preview.

```sh
schub -c project.toml list --all
schub -c project.toml enable preview
schub -c project.toml validate
schub -c project.toml config expand
schub -c project.toml disable preview
```

## 2. Run your first tunnel

Let the server read a test message from your machine. [Install the CLI](../README.md#quickstart). The commands below use a POSIX shell.

**Set up SSH.** Define an alias in your local `~/.ssh/config`. Replace the placeholders and verify the server fingerprint and its entry in `known_hosts`.

```sshconfig
Host my-server
    HostName ssh.example.com
    User alice
    IdentityFile ~/.ssh/id_ed25519
```

**Local terminal A.** Use an existing site on `127.0.0.1:3000` or run this Python 3 server in a temporary directory containing only a test message. Leave it running.

```sh
site=$(mktemp -d)
printf 'Tunnel OK\n' > "$site/index.html"
python3 -m http.server 3000 --bind 127.0.0.1 --directory "$site"
```

**Local terminal B.** Choose one copy command based on where you saved the example. Check that `my-tunnel.toml` does not already exist in the current directory.

- From the repository root, run `cp examples/remote-forward.toml my-tunnel.toml`.
- If you downloaded the file into the current directory, run `cp remote-forward.toml my-tunnel.toml`.

Adjust the SSH alias and ports in the copy, then validate and start it. Keep the foreground process running.

```sh
schub -c my-tunnel.toml list
schub -c my-tunnel.toml validate
schub -c my-tunnel.toml doctor
schub -c my-tunnel.toml start
```

**Server terminal.** Run this on `my-server`. Expect `Tunnel OK` or the contents of your existing site.

```sh
curl --noproxy '*' http://127.0.0.1:18080/
```

**Stop after testing.** Press Ctrl+C in terminal B, then stop the temporary site in terminal A. For another example, change the filename in the copy command and use the corresponding check below.

**Daemon mode.** Stop the foreground instance first. Keep the local site running or restart it before testing requests. Concurrent instances can share a directory with distinct config filenames and nonconflicting listeners. Use the same config path throughout.

```sh
schub -c my-tunnel.toml start -D
schub -c my-tunnel.toml wait --channel dev-site
schub -c my-tunnel.toml status dev-site
schub -c my-tunnel.toml stop
```

## 3. Forward a fixed port

### Connect to a remote database

`psql → 127.0.0.1:15432 → SSH → my-server:5432`

`local-forward.toml` assumes PostgreSQL listens on the server’s loopback interface. Substitute your database user and run `psql -h 127.0.0.1 -p 15432 -U postgres` locally. PostgreSQL still authenticates the user.

### Reach a local website from the server

`my-server:18080 → SSH → 127.0.0.1:3000`

The `remote-forward.toml` example in section 2 exposes one site. Change `local` to match your development server. The `remote` port is the one you use on the SSH server.

### Unix sockets

Copy an example and keep the channels you need. Replace `my-server`, usernames, absolute paths and ports. The destination must already be running. Listener paths must be free. For a new local listener directory, run `mkdir -m 700 "$HOME/private"` locally. Use the expanded path in TOML.

| Listener → destination | Run on | Check |
|---|---|---|
| Local TCP → server PostgreSQL socket | Local | `psql -h 127.0.0.1 -p 15432 -U postgres -c 'SELECT 1'` |
| Server socket → local website | Server | `curl --noproxy '*' --unix-socket /home/alice/private/web.sock http://localhost/` |
| Local socket → server TCP | Local | `curl --noproxy '*' --unix-socket /home/alice/private/site.sock http://localhost/` |
| Local socket → server socket | Local | `curl --noproxy '*' --unix-socket /home/alice/private/app.sock http://localhost/` |

The first two rows use `unix-sockets.toml`. The last two use `unix-local.toml`. Prepare the reverse listener directory on the server. See the [two-way walkthrough](../docs/HowToUse.md#36-unix-socket-forwarding).

## 4. Use the local network from the server

Use a trusted server and keep the listener on loopback. Other server users who can reach the proxy port may gain access to private resources reachable from your machine. Check that sshd does not force wildcard binds with `GatewayPorts yes`.

### HTTP / Mixed

For HTTP proxy clients, replace `my-server` with your SSH alias in `reverse-http.toml` and start the hub locally.

```sh
ssh-channels-hub start -c examples/reverse-http.toml
```

Run both checks on the server. The proxy URL uses `http://` even for HTTPS destinations. The client opens a CONNECT tunnel and verifies the destination certificate. The hub does not decrypt TLS traffic.

```sh
curl --noproxy '' -x http://127.0.0.1:8080 http://example.com
curl --noproxy '' -x http://127.0.0.1:8080 https://example.com
```

To accept SOCKS5 on the same port, run `ssh-channels-hub start -c examples/reverse-mixed.toml` locally instead. This example listens on port 7890. On the server, use a subshell to keep the settings temporary.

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

Client support for these variables varies. For the HTTP-only example, omit the SOCKS5 `ALL_PROXY` setting and use port 8080. These server-side commands set the HTTP proxy for one invocation without changing persistent settings.

```sh
git -c http.proxy=http://127.0.0.1:8080 ls-remote https://github.com/rust-lang/rust.git HEAD
python -m pip --proxy http://127.0.0.1:8080 index versions requests
npm --https-proxy=http://127.0.0.1:8080 view react version
```

### Built-in SOCKS5

`my-server:1080 → SSH → SSH Channels Hub → example.com:443`

`reverse-socks5.toml` uses `mode = "socks5"` without a separate proxy. It supports unauthenticated TCP CONNECT only. Run these commands on the server. Use `socks5h` for DNS on the machine running the hub or `socks5` for curl to resolve names on the server.

```sh
curl --noproxy '' --proxy socks5h://127.0.0.1:1080 https://example.com
git -c http.proxy=socks5h://127.0.0.1:1080 ls-remote https://github.com/rust-lang/rust.git HEAD
```

For server applications that honor `ALL_PROXY`, use a subshell to limit the setting to one session.

```sh
(
  unset http_proxy HTTP_PROXY https_proxy HTTPS_PROXY all_proxy no_proxy NO_PROXY
  export ALL_PROXY=socks5h://127.0.0.1:1080
  curl https://example.com
)
```

### Reuse an existing HTTP proxy

`my-server:17890 → SSH → 127.0.0.1:7890 → example.com:443`

Choose `forward-existing-proxy.toml` to keep using your proxy’s routing rules. Set `local` to its HTTP or mixed port. Run `curl --noproxy '' -x http://127.0.0.1:17890 https://example.com` on the server.

## 5. Reach a fixed HTTPS service

Both examples resolve `api.internal.example` on the local machine. Replace the hostname throughout the configuration and commands, and use a valid request path. Choose based on which side handles TLS.

### HTTPS passthrough

`my-server:18443 → SSH → api.internal.example:443`

With `https-passthrough.toml` the server-side client verifies the certificate. Use it for mTLS, HTTP/2 or end-to-end TLS. On the server, `--connect-to` redirects the connection while preserving the original hostname for TLS SNI and HTTP Host.

```sh
curl --noproxy '*' --connect-to api.internal.example:443:127.0.0.1:18443 https://api.internal.example/health
```

### HTTP Gateway

`my-server:5443 (HTTP/WS) → SSH → SSH Channels Hub → api.internal.example:443 (HTTPS/WSS)`

`http-gateway.toml` explicitly enables `mode = "http-gateway"`. The hub verifies the upstream certificate and sets Host and SNI. The server application sends plaintext to the loopback port. Use a trusted server with `GatewayPorts no` or `clientspecified`. Run `curl --noproxy '*' http://127.0.0.1:5443/health` on the server.

## 6. Bastions and LAN access

### SSH relay through two servers

Run a build with `via_ssh` support on A (v0.13.0 predates this feature). A must be able to log in to both SSH aliases. Verify both host keys first. B (`my-server`) must allow remote forwarding and respect loopback binds. C (`other-server`) must allow direct TCP forwarding. Other users on B may reach the listener. Check B’s `GatewayPorts` policy and the target service’s authentication.

Start a test site on C from a directory containing only public test files with `python3 -m http.server 8080 --bind 127.0.0.1`. On A, run the following from the repository root.

```sh
schub -c examples/ssh-relay.toml validate
schub -c examples/ssh-relay.toml start -D
schub -c examples/ssh-relay.toml wait --channel web --timeout 30
```

On B run `curl --noproxy '*' http://127.0.0.1:18080/`. Expect C’s directory listing. On A run `schub -c examples/ssh-relay.toml stop`, then stop the test site on C.

### ProxyJump

`127.0.0.1:18080 → bastion → private-server:80`

For `proxy-jump.toml`, define both aliases in your local `~/.ssh/config`. Use an unencrypted private key for the bastion and verify both host keys in advance. After startup, run `curl --noproxy '*' http://127.0.0.1:18080` locally.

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

### LAN sharing

`LAN → 192.168.1.10:18080 → SSH → my-server:80`

Replace the local LAN IP in `lan-sharing.toml` and the check command. Restrict access with a firewall first, then run `curl --noproxy '*' http://192.168.1.10:18080` on a trusted device. SSH does not encrypt HTTP between the LAN device and your machine.

## 7. Manage multiple tunnels

### Multiple servers and channels

In `multiple-channels.toml` the first two channels share one SSH session to `my-server`. The third uses a separate session to `other-server`. Define both aliases and start the local site from section 2.

| Route | Run on | Command |
|---|---|---|
| `18080 → my-server:80` | Local | `curl --noproxy '*' http://127.0.0.1:18080` |
| `my-server:13000 → 3000` | `my-server` | `curl --noproxy '*' http://127.0.0.1:13000` |
| `16379 → other-server:6379` | Local | `redis-cli -p 16379 PING` |

### Reconnection

`127.0.0.1:18080 → SSH → my-server:80`

`reconnection.toml` sets a 2-second initial delay and a 20-second base delay cap before jitter. The outer loop resumes after five retries or before the next sleep would exceed 55 seconds of total waiting, whichever comes first. After starting the copy named `my-tunnel.toml`, run `ssh-channels-hub status -c my-tunnel.toml --watch` in another local terminal. Check `curl --noproxy '*' http://127.0.0.1:18080` after connectivity returns.

To combine examples, copy their `[[channels]]` blocks into one file. Keep names unique and avoid conflicting listeners. Put a single copy of each global section, `[reconnection]` and `[web]`, before the channels. They apply to the entire process.

## 8. Safety and troubleshooting

- Limit remote ports to trusted users. Check that sshd allows remote forwarding and verify the actual bind address, especially for unauthenticated proxies on shared servers.
- `validate` checks configuration. Use `validate --strict my-tunnel.toml` to fail on warnings. After startup, check channel state with `ssh-channels-hub status -c my-tunnel.toml`. If the listener port is busy, change it in both the configuration and the check command.
- `test` checks live status, local listeners and reverse registrations. For reverse forwarding, run the example check on the server. If SSH is connected but requests fail, check DNS and the service from the machine that dials the destination.
