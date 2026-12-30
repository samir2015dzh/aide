# 自建中继服务器详解（`aide-relay`）

> 返回 [README](../README.md) · 相关参考：[交给 Agent 直接部署](deploy-prompts.md) · [Rust 版中继（试用）](rust-relay.md) · [账号与安全边界](accounts.md)

`aide-relay` 源码位于 `cmd/aide-relay`，支持 `linux/amd64` 与 `linux/arm64`。

**重要提醒**：请务必在 HTTPS 下运行中继服务器，并定期备份 `/data` 数据目录（其中保存着服务端根密钥、你的账号密码哈希以及 MCP 密钥库）。

---

## 方式 A：Docker 独立占用 80/443（自动 Let's Encrypt HTTPS）

适合拥有独立公网 IP、域名已解析到本机且 `80` / `443` 端口未被占用的 Linux 主机：

```bash
docker run -d --name aide-relay --restart unless-stopped \
  -p 80:80 -p 443:443 \
  -v aide-relay:/data \
  -e AIDE_RELAY_DOMAIN=relay.example.com \
  -e AIDE_RELAY_MCP=1 \
  ghcr.io/samir2015dzh/aide-relay
```

查看一次性初始化设置码（默认 1 小时内有效）：

```bash
docker logs aide-relay
```

若希望直接从最新正式版本标签本地构建镜像：

```bash
# 获取最新正式版本号并构建镜像（确保与最新客户端协议完全一致；也可直接使用 ghcr.io/samir2015dzh/aide-relay）
TAG=$(curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/version)
git clone --depth 1 --branch "v$TAG" https://github.com/samir2015dzh/aide.git /tmp/aide-src
docker build -t aide-relay:latest -f /tmp/aide-src/deploy/relay/Dockerfile /tmp/aide-src
rm -rf /tmp/aide-src

# 启动中继服务器（自动向 Let's Encrypt 申请 HTTPS 证书，同时开启云端助手 MCP 网关）
docker run -d --name aide-relay --restart unless-stopped \
  -p 80:80 -p 443:443 -v aide-relay:/data \
  -e AIDE_RELAY_DOMAIN=relay.example.com \
  -e AIDE_RELAY_MCP=1 \
  aide-relay:latest
```

> **版本对齐提示**：Aide 的服务端与客户端协议同步演进（升级版本时请将服务器、机器与应用一并更新）。每次正式发版都会自动构建并推送对应的多架构中继镜像 `ghcr.io/samir2015dzh/aide-relay:v<版本>` 并在转正时更新 `:latest`；你也可以用 `deploy/relay/Dockerfile` 基于对应版本标签本地构建，或采用下方方式 C 直接运行带签名的 `aide-relay-linux-*` 静态二进制。

## 方式 B：位于 Nginx / Caddy / Cloudflare Tunnel 反向代理之后

如果服务器上已有 Nginx、Caddy 或隧道服务占用 `443` 端口，让 `aide-relay` 仅监听本机 `8080` 明文端口，并通过 `AIDE_RELAY_PUBLIC_URL` 声明外部访问的 HTTPS 地址：

```bash
docker run -d --name aide-relay --restart unless-stopped \
  -p 127.0.0.1:8080:8080 \
  -v aide-relay:/data \
  -e AIDE_RELAY_PUBLIC_URL=https://relay.example.com \
  -e AIDE_RELAY_MCP=1 \
  aide-relay:latest
```

**Caddy 反代配置示例（`Caddyfile`）：**

```caddyfile
relay.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

**Nginx 反代配置关键项（必须支持 HTTP/1.1 Upgrade 长连接）：**

```nginx
server {
    listen 443 ssl http2;
    server_name relay.example.com;

    # ssl_certificate / ssl_certificate_key ...

    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto https;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_read_timeout 3600s;
        proxy_send_timeout 3600s;
        proxy_buffering off;
    }
}
```

## 方式 C：无 Docker 纯静态二进制 + systemd 部署

每次 GitHub Release 均提供零外部依赖的静态编译二进制 `aide-relay-linux-amd64` 与 `aide-relay-linux-arm64`，非常适合轻量级 VPS：

```bash
ARCH=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
BASE="https://github.com/samir2015dzh/aide/releases/latest/download"
TMP=$(mktemp -d)

# 1. 下载二进制、校验清单、签名与仓库发布公钥并验证签名
curl -fsSL "$BASE/aide-relay-linux-$ARCH" -o "$TMP/aide-relay-linux-$ARCH"
curl -fsSL "$BASE/checksums.txt" -o "$TMP/checksums.txt"
curl -fsSL "$BASE/checksums.txt.sig" -o "$TMP/checksums.txt.sig"
curl -fsSL "https://raw.githubusercontent.com/samir2015dzh/aide/main/scripts/release-pubkey.pem" -o "$TMP/release-pubkey.pem"

openssl dgst -sha256 -verify "$TMP/release-pubkey.pem" -signature "$TMP/checksums.txt.sig" "$TMP/checksums.txt"
(cd "$TMP" && grep "  aide-relay-linux-$ARCH$" checksums.txt | sha256sum -c -)

# 2. 安装二进制并创建专用用户与数据目录
sudo install -m 0755 "$TMP/aide-relay-linux-$ARCH" /usr/local/bin/aide-relay
rm -rf "$TMP"
sudo useradd --system --home-dir /var/lib/aide-relay --create-home --shell /usr/sbin/nologin aide-relay 2>/dev/null || true
sudo chmod 0700 /var/lib/aide-relay
```

写入 `/etc/systemd/system/aide-relay.service`（以下为反代模式示例；若直接监听 80/443，可把 `ExecStart` 改为 `/usr/local/bin/aide-relay serve --data-dir /var/lib/aide-relay --domain relay.example.com --mcp` 并加上 `AmbientCapabilities=CAP_NET_BIND_SERVICE`）：

```ini
[Unit]
Description=Aide Relay Server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=aide-relay
Group=aide-relay
ExecStart=/usr/local/bin/aide-relay serve --data-dir /var/lib/aide-relay --listen 127.0.0.1:8080 --public-url https://relay.example.com --mcp
Restart=always
RestartSec=3

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now aide-relay
sudo -u aide-relay /usr/local/bin/aide-relay setup-code --data-dir /var/lib/aide-relay
sudo -u aide-relay /usr/local/bin/aide-relay mcp-url --data-dir /var/lib/aide-relay
```

## 方式 D：Rust 版中继（试用）

每次发版同时推送 Rust 实现的中继镜像 `ghcr.io/samir2015dzh/aide-relay:v<版本>-rust`（协议、数据目录与 Go 版一致，同一个 `/data` 卷可以来回切换）。它**不含远程 MCP 网关**：开了 `AIDE_RELAY_MCP=1` 的服务器请继续用 Go 版镜像。默认镜像和 `:latest` 仍是 Go 版。差异与切换方法见 [rust-relay.md](rust-relay.md)。

## 服务端运维命令与配置项速查

**常用子命令（Docker 环境在前面加 `docker exec [-i] aide-relay`）：**

| 命令 | 作用 |
|---|---|
| `aide-relay setup-code` | 查看尚未认领服务器的一次性设置码；若已超过有效期（默认 1 小时），运行它会立即生成并返回新的设置码 |
| `aide-relay mcp-url` | 打印开启 `--mcp` 后的远程 MCP 网关完整秘密地址 |
| `aide-relay mcp-url --new` | 当 MCP 地址不慎泄露时重新生成随机密钥路径（执行后需重启 `aide-relay`，旧地址随即失效） |
| `aide-relay password --account <账号>` | **忘记密码时在服务器本机重设**：从标准输入读入一行新密码，自动登出此前用密码登录的所有设备与 Agent（执行机器保持在线）；执行后**必须重启服务**立即生效 |

**`aide-relay serve` 参数与环境变量对照：**

| 命令行参数 | 对应环境变量 | 默认值 | 说明 |
|---|---|---|---|
| `--data-dir` | `AIDE_RELAY_DATA` | `./relay-data`（镜像内为 `/data`） | 持久化数据目录（含根密钥、账号库、ACME 证书缓存、MCP 库） |
| `--domain` | `AIDE_RELAY_DOMAIN` | 空 | 指定域名后监听 `:80` 与 `:443`，自动申请并续期 Let's Encrypt 证书 |
| `--public-url` | `AIDE_RELAY_PUBLIC_URL` | 由 `--domain` 或 `--listen` 推导 | 反向代理对外暴露的完整 HTTPS 根地址（如 `https://relay.example.com`） |
| `--mcp` | `AIDE_RELAY_MCP=1` | `false` | 启用给云端助手使用的远程 MCP 网关 |
| `--setup-code-ttl` | `AIDE_RELAY_SETUP_CODE_TTL` | `1h` | 初始设置码有效时长（设为 `0` 表示永不过期） |
| `--listen` | — | `:8080` | 未设 `--domain` 时的监听地址（明文 HTTP 或配合 `--tls-cert`） |
| `--tls-cert` / `--tls-key` | — | 空 | 使用自有证书文件在 `--listen` 地址直接提供 HTTPS |
| `--debug-addr` | — | 空 | 在指定回环地址（如 `127.0.0.1:9090`）暴露 `/metrics` 与 `/debug/pprof` |
