# 交给 Agent 直接部署（复制即用）

> 返回 [README](../README.md) · 相关参考：[自建中继服务器详解](relay-server.md) · [日常使用与命令速查](commands.md) · [Muse 受管沙箱接入说明](muse-onboarding.md)

如果你手头已经有具备终端或 SSH 执行能力的编码 Agent（如 Claude Code、Codex、Antigravity、DSH、OpenCode、Cursor 等），无需手动敲命令——**直接复制下方对应场景的一段话发给 Agent**，修改方括号 `[...]` 里的信息（或者直接发给它，让它先向你确认缺失项），即可由 Agent 自动完成预检、安装、配置与连通性验收。

---

## 一、全流程总控提示词（交给同一个运维 Agent）

适合你的 Agent 既能操作本机，又能通过 SSH 连接你的云服务器或开发机时，一次性完成整套部署引导：

```text
请帮我部署并接入 Aide（开源仓库：https://github.com/samir2015dzh/aide ）。
在动手前，请先阅读仓库根目录的 README.md（以及 docs/relay-server.md、docs/commands.md）了解完整参数，并向我确认尚未提供的信息（切勿自行猜测域名、账号或密码）：
- 中继服务器域名：[例如 relay.example.com]
- 中继服务器访问方式：[例如当前终端即为服务器 / 或通过 ssh user@vps-1 连接]
- 本次要执行的阶段：[1=部署中继服务端 / 2=将当前电脑接入为执行机器 / 3=配置当前 Agent 的 aide CLI 调度端 / 全部依次执行]

请严格遵守以下执行准则：
1. 若执行阶段 1（服务端）：先检查域名 DNS 解析、80/443 端口占用及 Docker 状态。优先基于最新 Release 标签（查询 https://github.com/samir2015dzh/aide/releases/latest/download/version 获取版本号）拉取官方镜像 ghcr.io/samir2015dzh/aide-relay:v<版本>（或无 Docker 时下载对应架构的 aide-relay-linux-amd64 / arm64 并用 scripts/release-pubkey.pem 校验 checksums.txt.sig 签名后配成 systemd 服务），挂载持久化数据卷并开启 AIDE_RELAY_MCP=1。若 80/443 已被 Nginx/Caddy 占用，改用 127.0.0.1:8080 + AIDE_RELAY_PUBLIC_URL=https://<域名> 反代模式并确保开启 HTTP/1.1 Upgrade 长连接透传。启动后读取 setup-code 与 mcp-url 发给我，等我在 Aide 应用里完成「设置新的服务器」（创建管理员账号密码）后再继续阶段 2 和 3。
2. 若执行阶段 2（执行机器）或阶段 3（CLI 调度端）：全程使用非交互方式传入凭据（通过环境变量或 --password-stdin，严禁把密码明文拼在命令行参数中，用完立即清除当前会话中的密码变量）。
3. 每一步完成后必须跑官方自检命令（服务端验 HTTPS 响应与容器状态、机器端跑 `aided doctor` 与 `aided status`、CLI 端跑 `aide auth status` 与 `aide project list`），把真实输出摘要和下一步操作整理给我。
```

## 二、在 Linux 服务器上部署 `aide-relay` 中继服务端

把下面这段话复制给**运行在你的 Linux 云服务器上的 Agent**（需提前把域名 A/AAAA 记录指向该服务器）：

```text
请在这台 Linux 服务器上为我部署 Aide 中继服务端（aide-relay），我的中继域名是：[relay.example.com]。

请按以下步骤执行并验证：
1. 环境预检：确认系统架构（amd64/arm64），检查域名 [relay.example.com] 解析是否已指向本机公网 IP，检查防火墙（ufw/firewalld）与 80、443 端口占用情况。
2. 选择部署形态并确保与最新 Release 同版：
   - 先执行 `TAG=$(curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/version)` 获取最新正式版本号。
   - 若本机已安装 Docker（推荐）：执行 `docker pull ghcr.io/samir2015dzh/aide-relay:v$TAG` 拉取与最新客户端协议完全一致的镜像，再 `docker tag ghcr.io/samir2015dzh/aide-relay:v$TAG aide-relay:latest`。拉不到时才从源码构建：克隆 `https://github.com/samir2015dzh/aide.git` 的 `v$TAG` 标签到临时目录，执行 `docker build -t aide-relay:v$TAG -t aide-relay:latest -f deploy/relay/Dockerfile .`（要编译 Rust，小内存服务器上又慢又可能内存不足），构建完清理临时源码目录。
     - 若 80 和 443 端口空闲：用 `--restart unless-stopped -p 80:80 -p 443:443 -v aide-relay:/data -e AIDE_RELAY_DOMAIN=[relay.example.com] -e AIDE_RELAY_MCP=1` 启动容器 `aide-relay`（由内置 Let's Encrypt 自动签发 HTTPS 证书）。
     - 若 80/443 已被本机 Nginx 或 Caddy 占用：改用 `-p 127.0.0.1:8080:8080 -v aide-relay:/data -e AIDE_RELAY_PUBLIC_URL=https://[relay.example.com] -e AIDE_RELAY_MCP=1` 启动，并帮我检查或生成反向代理配置（务必透传 Host、X-Forwarded-Proto 以及 WebSocket/HTTP Upgrade 连接头，调大长连接超时）。
   - 若本机未装 Docker（或内存较小不想编译）：从 `https://github.com/samir2015dzh/aide/releases/download/v$TAG/` 下载对应架构的 `aide-relay-linux-amd64`（或 `arm64`）、`checksums.txt`、`checksums.txt.sig` 以及仓库的 `scripts/release-pubkey.pem`，用 `openssl dgst -sha256 -verify` 和 `sha256sum` 校验通过后安装到 `/usr/local/bin/aide-relay`，数据目录设为 `/var/lib/aide-relay`（权限 0700），编写并启用 `/etc/systemd/system/aide-relay.service` 常驻运行（传入 `--domain [relay.example.com] --mcp` 或反代下的 `--listen 127.0.0.1:8080 --public-url https://[relay.example.com] --mcp`）。
3. 提取初始化凭据与验收：
   - 等待服务监听就绪后，执行 `aide-relay setup-code`（Docker 下为 `docker exec aide-relay aide-relay setup-code`）获取一次性设置码，执行 `aide-relay mcp-url` 获取远程 MCP 网关专属地址。
   - 验证 `https://[relay.example.com]` 的 TLS 握手与响应正常。
   - 最后清晰汇总发给我：① 服务器地址、② 一次性设置码（注明默认 1 小时内有效）、③ 远程 MCP 网关 URL、④ 数据目录/数据卷备份路径，以及我在 Aide 桌面端/手机端「设置新的服务器」里需要填写的步骤。
```

## 三、把 Linux 或 Windows 电脑接入为「执行机器」（`aided`）

当你已在 Aide 应用里完成「设置新的服务器」（设好了账号和密码）后，如果还想把另一台 Linux 开发机/服务器或未装桌面端的 Windows 电脑加进来跑编码 Agent，把下面这段话复制给**那台机器上的 Agent**：

```text
请把当前这台电脑接入我的 Aide 服务器作为执行机器（安装后台守护进程 aided 并注册项目目录）。
连接参数如下：
- 服务器地址：[relay.example.com]
- 机器显示名称：[例如 dev-box]
- Aide 账号：[你的账号]
- Aide 密码：[你的密码，若未填写请提示我通过环境变量提供]
- 要开放给 Aide 工作的代码目录：[例如 ~/code/my-app，多个目录用逗号分隔]

请按当前操作系统自动执行非交互安装与验收（严禁将密码明文写入历史记录或命令行参数）：
1. Linux 系统：
   - 若当前是普通开发用户：确认 `~/.local/bin` 在 PATH 中（不在则写入 `~/.profile`），通过环境变量传入 `AIDE_ACCOUNT` 与 `AIDE_PASSWORD`，执行：
     `curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/install.sh | sh -s -- --name "[机器显示名称]" [服务器地址]`
   - 若当前是 root 且希望以指定开发用户运行：在 `--` 后追加 `--user <目标用户名>`，后续 `aided` 命令均以该用户身份执行。
   - 若处于无 systemd 的容器或 WSL 环境：确认后台守护进程已拉起，并告知我容器启动命令需保持运行 `aided run`。
2. Windows 系统（PowerShell，无需管理员权限）：
   - 在当前会话临时设置 `$env:AIDE_ACCOUNT` 与 `$env:AIDE_PASSWORD`，执行：
     `& ([scriptblock]::Create((irm https://github.com/samir2015dzh/aide/releases/latest/download/install.ps1))) [服务器地址] -Name "[机器显示名称]"`
   - 执行完毕后立即清空当前会话里的 `$env:AIDE_PASSWORD = $null`。
3. 登记项目与全面自检：
   - 对每个目标代码目录执行 `aided project add "<目录>"`（若该目录不是 Git 仓库，或我明确要求直接修改原目录而非隔离分支，加 `--in-place`）。
   - 执行 `aided doctor` 和 `aided status`，核实：① `logged in` 为 yes、② 后台服务运行正常、③ `relay` 状态为 `connected`、④ 本机已安装的编码 Agent（如 Claude Code、Codex、Antigravity、DSH 等）哪些已就绪、哪些还需我在本机登录一次，并把结果汇总给我。
```

## 四、让调度侧 Agent 自己安装 `aide` CLI 并接入机队

把下面这段话直接发给**你平时对话的命令行 Agent**（例如本机的 Claude Code、Codex、DSH、OpenCode，或远端服务器上的常驻 Bot），它就能自己装好 `aide` 客户端并开始向你的所有机器派发编码任务：

```text
请为你自己安装并登录 Aide 调度命令行（`aide` CLI），以便你能查看我的机器与项目、向各台电脑上的编码 Agent 派发会话并接收通知。

请按当前环境自动选择最简方式完成接入：
1. 先检查当前电脑是否已安装并登录了 Aide 桌面应用：
   - 查找 PATH 或 Windows `%LOCALAPPDATA%\Programs\Aide\bin\aide.exe` / Linux `~/.local/bin/aide`。
   - 如果这台电脑的 Aide 桌面端已登录，直接运行 `aide auth login --from-app` 即可零输入免密完成授权（无需向我索取服务器地址和账号密码）。
2. 如果当前环境没有已登录的 Aide 桌面端：
   - Linux 执行：`curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/install.sh | sh -s -- --cli`（确保 `~/.local/bin` 加入 PATH）。
   - Windows PowerShell 执行：`& ([scriptblock]::Create((irm https://github.com/samir2015dzh/aide/releases/latest/download/install.ps1))) -Cli`
   - 登录命令：`AIDE_PASSWORD='<密码>' ~/.local/bin/aide auth login [relay.example.com] --account [你的账号] --name "[显示名称，如 Codex 调度台]"`（密码必须经环境变量 `AIDE_PASSWORD` 或 `--password-stdin` 传入，严禁落入命令历史或命令行参数，登录后立即清除环境变量）。
   - 若你的受管环境只许密码进保险库、Agent 拿不到明文，请改走中继 MCP 地址（`https://<relay>/mcp/<key>`）的浏览器 OAuth 2.1 + PKCE 授权，由我在浏览器完成登录，密码不经过你。
3. 保活、推送盯守与令牌纪律（只保活、不听推送，不算接通）：
   - 保活：保持一条 MCP 会话常开并至少每 5 分钟发一次请求（ping 或任意工具调用，每次换来 10 分钟在线窗口）；CLI 接入同样保持周期活跃。
   - 推送盯守：首选 MCP `2026-07-28+` 长会话订阅 `aide_status` 返回的 `messages.push.uri`（`subscriptions/listen`）监听中继事件直推，或调用 `message_wake` 登记 webhook 门铃（信箱消息与会话回合结束秒级唤醒）；轮询只许作 5–15 分钟低频兜底（`message_list`）。本机 Claude Code / Codex 可执行 `aide message hook claude --install`（或 `codex`）。
   - 令牌纪律（MCP OAuth）：access 令牌 1 小时有效、refresh 令牌轮换制，按 `expires_at` 剩余不足 5 分钟即刷新并重开会话与订阅；同一份令牌存档只许一个刷新者（多进程共用须加锁且刷新前回读最新存档防整族吊销）；重连退避在连接成功时重置。
4. 验收：
   - 运行 `aide auth status` 和 `aide project list` 确认认证与可用 `机器/项目`；
   - 最终以我从 Aide App 发一条真实消息、你被秒级唤醒并回复且 `message_ack` 为准（「显示在线」不算接通）。
```
