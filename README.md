<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logo-dark.svg">
    <img src="docs/assets/logo-light.svg" alt="Aide" height="44">
  </picture>
</p>

<h1 align="center">你的 Agent 的副官</h1>

<p align="center">
  让云端对话助手、个人调度 Agent 与多台电脑上的本地编码 Agent，经由你自托管的中继服务协同接力、传令干活。
</p>

<p align="center">
  <a href="https://github.com/samir2015dzh/aide/releases/latest">最新发布</a> ·
  <a href="#交给-agent-直接部署复制即用">交给 Agent 直接部署</a> ·
  <a href="#架构与核心能力">架构与能力</a> ·
  <a href="#手动部署与快速开始">快速开始</a> ·
  <a href="#自建中继服务器详解">自建服务器</a> ·
  <a href="#日常使用与命令速查">命令速查</a> ·
  <a href="docs/aide-rename.md">从 Hermesh 迁移</a> ·
  <a href="README.en.md"><strong>English</strong></a>
</p>

---

**Aide** 把你在云端对话的助手（如 Claude.ai、ChatGPT）、命令行里的个人调度 Agent，与你自己电脑或服务器上的 **Claude Code、Codex、Google Antigravity、DeepSeek Harness（DSH）** 等编码 Agent 连成一张专属于你的工作网：

- 调度助手把任务派发给指定机器上的编码 Agent，编码 Agent 在本地仓库的隔离分支里写代码、跑测试；
- 你在 **Windows 桌面端**或 **Android 手机端**实时查看每个会话的流式进展、上下文与速率遥测，随时回答 Agent 的中途提问、逐行批注代码改动、把失败的 PR 检查一键交回修复，或者把多个 Agent 拉进同一个圆桌房间讨论；
- **没有官方中心服务器**：每套环境都由使用者自己运行一台 `aide-relay` 中继服务器。服务器保管你的唯一账号与密码，所有设备、执行机器与调度 Agent 统一凭账号密码通过 TLS 登录接入，由你自己的中继负责转发与离线暂存。

图标叫**「副官星」**：中间的实点是你，外圈是你的轨道，轨道缺口里的小星是你的副官——绕着你转，随时替你传令。

> 从 Hermesh 迁移过来时，改名前建立的服务器数据卷、机器凭证与本地安装可直接平滑衔接，步骤详见 [docs/aide-rename.md](docs/aide-rename.md)。

---

## 目录

- [交给 Agent 直接部署（复制即用）](#交给-agent-直接部署复制即用)
  - [一、全流程总控提示词（交给同一个运维 Agent）](#一全流程总控提示词交给同一个运维-agent)
  - [二、在 Linux 服务器上部署 `aide-relay` 中继服务端](#二在-linux-服务器上部署-aide-relay-中继服务端)
  - [三、把 Linux 或 Windows 电脑接入为「执行机器」（`aided`）](#三把-linux-或-windows-电脑接入为执行机器aided)
  - [四、让调度侧 Agent 自己安装 `aide` CLI 并接入机队](#四让调度侧-agent-自己安装-aide-cli-并接入机队)
- [架构与核心能力](#架构与核心能力)
  - [四角色协同拓扑](#四角色协同拓扑)
  - [支持的编码 Agent 一览](#支持的编码-agent-一览)
  - [核心工程工作流特性](#核心工程工作流特性)
- [手动部署与快速开始](#手动部署与快速开始)
  - [1. 部署自建中继服务器](#1-部署自建中继服务器)
  - [2. 安装控制端应用（Windows 与 Android）](#2-安装控制端应用windows-与-android)
  - [3. 接入更多执行机器（Linux / Windows）](#3-接入更多执行机器linux--windows)
  - [4. 接入调度 Agent（`aide` CLI 与远程 MCP 网关）](#4-接入调度-agentaide-cli-与远程-mcp-网关)
- [自建中继服务器详解](#自建中继服务器详解)
  - [方式 A：Docker 独立占用 80/443（自动 Let's Encrypt HTTPS）](#方式-adocker-独立占用-80443自动-lets-encrypt-https)
  - [方式 B：位于 Nginx / Caddy / Cloudflare Tunnel 反向代理之后](#方式-b位于-nginx--caddy--cloudflare-tunnel-反向代理之后)
  - [方式 C：无 Docker 纯静态二进制 + systemd 部署](#方式-c无-docker-纯静态二进制--systemd-部署)
  - [服务端运维命令与配置项速查](#服务端运维命令与配置项速查)
- [日常使用与命令速查](#日常使用与命令速查)
  - [机器守护进程 `aided` 常用命令](#机器守护进程-aided-常用命令)
  - [调度命令行 `aide` 常用命令与退出码](#调度命令行-aide-常用命令与退出码)
- [安全与信任边界](#安全与信任边界)
- [文档索引与开发构建](#文档索引与开发构建)
- [许可证](#许可证)

---

## 交给 Agent 直接部署（复制即用）

如果你手头已经有具备终端或 SSH 执行能力的编码 Agent（如 Claude Code、Codex、Antigravity、DSH、OpenCode、Cursor 等），无需手动敲命令——**直接复制下方对应场景的一段话发给 Agent**，修改方括号 `[...]` 里的信息（或者直接发给它，让它先向你确认缺失项），即可由 Agent 自动完成预检、安装、配置与连通性验收。

### 一、全流程总控提示词（交给同一个运维 Agent）

适合你的 Agent 既能操作本机，又能通过 SSH 连接你的云服务器或开发机时，一次性完成整套部署引导：

```text
请帮我部署并接入 Aide（开源仓库：https://github.com/samir2015dzh/aide ）。
在动手前，请先阅读仓库根目录的 README.md 了解完整参数，并向我确认尚未提供的信息（切勿自行猜测域名、账号或密码）：
- 中继服务器域名：[例如 relay.example.com]
- 中继服务器访问方式：[例如当前终端即为服务器 / 或通过 ssh user@vps-1 连接]
- 本次要执行的阶段：[1=部署中继服务端 / 2=将当前电脑接入为执行机器 / 3=配置当前 Agent 的 aide CLI 调度端 / 全部依次执行]

请严格遵守以下执行准则：
1. 若执行阶段 1（服务端）：先检查域名 DNS 解析、80/443 端口占用及 Docker 状态。优先基于最新 Release 标签（查询 https://github.com/samir2015dzh/aide/releases/latest/download/version 获取版本号）拉取官方镜像 ghcr.io/samir2015dzh/aide-relay:v<版本>（或无 Docker 时下载对应架构的 aide-relay-linux-amd64 / arm64 并用 scripts/release-pubkey.pem 校验 checksums.txt.sig 签名后配成 systemd 服务），挂载持久化数据卷并开启 AIDE_RELAY_MCP=1。若 80/443 已被 Nginx/Caddy 占用，改用 127.0.0.1:8080 + AIDE_RELAY_PUBLIC_URL=https://<域名> 反代模式并确保开启 HTTP/1.1 Upgrade 长连接透传。启动后读取 setup-code 与 mcp-url 发给我，等我在 Aide 应用里完成「设置新的服务器」（创建管理员账号密码）后再继续阶段 2 和 3。
2. 若执行阶段 2（执行机器）或阶段 3（CLI 调度端）：全程使用非交互方式传入凭据（通过环境变量或 --password-stdin，严禁把密码明文拼在命令行参数中，用完立即清除当前会话中的密码变量）。
3. 每一步完成后必须跑官方自检命令（服务端验 HTTPS 响应与容器状态、机器端跑 `aided doctor` 与 `aided status`、CLI 端跑 `aide auth status` 与 `aide project list`），把真实输出摘要和下一步操作整理给我。
```

### 二、在 Linux 服务器上部署 `aide-relay` 中继服务端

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

### 三、把 Linux 或 Windows 电脑接入为「执行机器」（`aided`）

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

### 四、让调度侧 Agent 自己安装 `aide` CLI 并接入机队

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

---

## 架构与核心能力

### 四角色协同拓扑

```text
  ┌──────────────────────────┐        ┌──────────────────────────────────────┐
  │  你的控制端设备（所有者）   │        │  你的调度方 Agent（客户端）             │
  │  · Windows 桌面端应用      │        │  · 本地/远端 CLI Agent (`aide` 命令)   │
  │  · Android 手机应用       │        │  · 云端助手 (Claude.ai / ChatGPT 等)  │
  └────────────┬─────────────┘        └───────────┬──────────────────┬───────┘
               │ 账号密码登录 / TLS 长连接          │ TLS 长连接       │ HTTPS + OAuth 2.1
               ▼                                  ▼                  ▼
  ┌──────────────────────────────────────────────────────────────────────────┐
  │                   你自建的中继服务器 (`aide-relay`)                        │
  │   · 保管唯一所有者账号（Argon2id 密码哈希）与服务端根密钥，签发设备/机器/Agent 凭证 │
  │   · 负责连接转发与离线收件箱暂存（Agent 直信/影子对话按收件机器公钥密封）          │
  │   · 可选内置远程 MCP 网关 (`AIDE_RELAY_MCP=1`)，将 CLI 能力映射为标准 MCP 工具 │
  └───────────────────────────────────┬──────────────────────────────────────┘
                                      │ TLS 长连接
                                      ▼
  ┌──────────────────────────────────────────────────────────────────────────┐
  │              你的执行机器 (`aided` 后台守护进程 · Linux / Windows)          │
  │   · 管理项目目录、Git Worktree 分支快照、独立开发端口段与防篡改审计日志          │
  │   · 驱动本机编码 Agent：Claude Code / Codex / Antigravity / DSH / ACP 等  │
  └──────────────────────────────────────────────────────────────────────────┘
```

### 支持的编码 Agent 一览

执行机器上的 `aided` 会自动探测本机已安装的编码 Agent，并在应用与 CLI 中统一呈现状态、模型与会话：

| 编码 Agent | `--agent` 标识 | 接入协议 / 程序 | 支持的特色能力 |
|---|---|---|---|
| **Claude Code** | `claude` | 官方 CLI / ACP | 流式回复、中途提问回答（`AskUserQuestion`）、模型选择、套餐用量实时遥测、多账号目录切换（`CLAUDE_CONFIG_DIR`）、本机外部 Claude 会话读取与寄宿续聊 |
| **Codex** | `codex` | 官方 CLI (`app-server`) | 流式回复、模型与推理强度/速度档位选择、套餐用量显示、多账号目录切换（`CODEX_HOME`）、消息钩子 |
| **Google Antigravity** | `antigravity` | 官方独立 ACP 服务 (`agy_acp_server`) | 应用内一键从官方 ACP Registry 校验 SHA-256 安装、`aide agent login antigravity` 授权（个人 Google / 企业 OAuth / API Key / Cloud）、动态模型目录与推理强度档位、额度与耗尽识别、本机应用对话只读浏览、多账号切换（`GEMINI_HOME`）。详见 [docs/antigravity.md](docs/antigravity.md) |
| **DeepSeek Harness (DSH)** | `deepseek` | `@aide/dsh-bridge`（装了插件）或 `dsh --profile acp` | 装了桥接插件后，新会话由 DSH Desktop 原生运行，实时进侧栏、可在两边续聊（DSH Desktop 没开时自动改用 `dsh --profile acp` 跑，会话里会提醒，开了再切回）；没装插件则启动 ACP 编码会话（自动合并桌面 profile 自定义供应商与权限预设）；只读列出本机 DSH 原生会话（`dsh_…`），一键安装桥接插件后可在桌面/手机端直接**接管**原生会话发消息与中断。详见 [docs/dsh-takeover.md](docs/dsh-takeover.md) |
| **主流内置 ACP Agent** | `gemini` / `cursor` / `copilot` / `opencode` / `qwen` / `goose` / `auggie` / `kimi` / `kiro` / `qoder` / `codebuddy` / `grok` | 各工具官方 ACP 子命令 | 安装并登录后自动识别，统一享受 Git Worktree 隔离、实时流式查看、中断与归档 |
| **自定义 ACP Agent** | 自定义名称 | 任意兼容 ACP 的命令 | 在桌面端「设置 › 连接 › 其他 Agent」填入命令、参数、工作目录与环境变量（先握手实测通过再保存；敏感变量在 Windows 下经 DPAPI 密封隔离保存） |

### 核心工程工作流特性

- **Git Worktree 隔离、快照回滚与无损分叉**：Git 仓库项目默认采用**独立 Worktree 模式**——每个会话自动切出 `aide/<会话ID>` 分支（支持 `.worktreeinclude` 复制未纳入版本控制的本地配置），每轮结束自动生成快照提交；支持 `aide session diff` 查看增量、回滚到任意历史轮次（`session rollback`），或从任意轮次分叉出新会话尝试不同方案（`session fork`）。非 Git 目录或需要直改工作区的场景可选 `--in-place` 原地模式。甚至无需预先添加项目，直接运行 `aide session start --repo owner/repo` 即可用机器自身的 Git 凭据克隆并在隔离分支中开工。
- **并发会话独立端口分配**：每台机器自动为每个活跃会话分配一段互不冲突的 10 个本地端口（范围 `20000–26999`，通过环境变量 `AIDE_PORT_BASE`、`AIDE_PORT_COUNT=10`、`AIDE_WORKTREE` 注入），多会话并行启动前端/后端开发服务器绝不撞端口。
- **改动视图与逐行代码批注**：桌面端会话页工具栏提供「改动」视图，可在新增、删除或上下文代码行上添加多条逐行批注，点击「发给 agent」即可按文件与行号打包为一条结构化修订指令；代码更新后自动重定位行号或标记「已过期」（[docs/diff-notes.md](docs/diff-notes.md)）。
- **GitHub PR 检查修复与起草联动**：复用执行机本机已登录的 `gh` CLI（Aide 从不存储或转发你的 GitHub Token），在会话设置中直接读取当前分支的 PR 状态、失败的 Actions 检查与 Review 评论——支持一键「交给 agent 修」失败检查、勾选评论「把选中的意见交给 agent」，或在尚无 PR 时一键推送分支并「让 agent 开 PR」（[docs/pull-requests.md](docs/pull-requests.md)）。
- **离线收件箱、直信密封与多 Bot 圆桌房间（Rooms）**：调度 Agent 离线时，会话完工、报错或提问通知由中继收件箱暂存（最长保留 30 天），其中 Agent 之间的直信/影子对话按收件机器公钥密封、中继数据库不存明文；支持 Webhook 唤醒（`aide message wake`）、跨会话结果引用（提示词中写 `#s_xxx` 自动附带该会话摘要与改动统计）以及提示词宏（`!plan` 仅出方案不改文件、`!implement` 按方案落地）。在应用里还能创建最多 12 名成员（跨机器的编码 Agent + 个人 Agent）的**房间**，支持手动 `@` 点名与自动接力的**圆桌模式**（静默超时自动跳过、达到轮次上限自动收口、生成带 SHA-256 摘要的 `[FINAL]` 结论卡片，并按成员类别执行所有者信息边界检查，详见 [docs/rooms.md](docs/rooms.md)、[docs/agent-messages.md](docs/agent-messages.md)）。
- **定时任务（Automations）**：按机器本地时区（每小时、每天、每个工作日或每周指定时刻）在指定项目上自动用选定编码 Agent 发起新会话；新建定时任务默认关闭，方便先点「试跑一次」确认效果后再正式打开（[docs/automations.md](docs/automations.md)）。
- **同 Agent 多账号热切换**：在桌面端 Agent 设置页可为 Claude Code、Codex、Antigravity 添加多个独立账号槽位（各自对应独立目录并通过 `CLAUDE_CONFIG_DIR` / `CODEX_HOME` / `GEMINI_HOME` 隔离），登录状态、模型列表与套餐用量按账号完全独立统计，Aide 绝不复制或读写凭据文件本身（[docs/agent-accounts.md](docs/agent-accounts.md)）。
- **机器目录围栏、YAML 配置导出与受管工作区**：支持通过 `aided roots set` 限定允许浏览、建项目和执行远程单次命令（`aide machine exec`）的根目录范围；支持 `aided config export` / `apply` 将整机项目、Agent 默认模型与自定义 Agent 导出为单文件 YAML 纳入版本控制（[docs/machine-ops.md](docs/machine-ops.md)）；对带有 `_workspace.json` 的受管工作区，自动向编码 Agent 注入规矩与结构化的工具/权限/信息/系统变更申请通道（[docs/workspace-requests.md](docs/workspace-requests.md)）。
- **实时用量遥测与会话复盘**：桌面端与 Android 会话输入框下方实时展示上下文窗口占比、流式输出速率（`tok/s`）与周期剩余额度；任务完成后可用 `aide session insights <会话ID>` 输出每轮耗时、重试、工具调用、Token 消耗与改进提示词建议（[docs/session-insights.md](docs/session-insights.md)）。

---

## 手动部署与快速开始

### 1. 部署自建中继服务器

Aide 没有公共中心服务器，每位使用者自己部署一台 `aide-relay`（完整部署方式见下方[自建中继服务器详解](#自建中继服务器详解)）。最简 Docker 启动命令如下：

```bash
# 获取最新正式版本号并拉取对应的镜像（与最新客户端协议完全一致）
TAG=$(curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/version)
docker pull ghcr.io/samir2015dzh/aide-relay:v$TAG
docker tag ghcr.io/samir2015dzh/aide-relay:v$TAG aide-relay:latest

# 启动中继服务器（自动向 Let's Encrypt 申请 HTTPS 证书，同时开启云端助手 MCP 网关）
docker run -d --name aide-relay --restart unless-stopped \
  -p 80:80 -p 443:443 -v aide-relay:/data \
  -e AIDE_RELAY_DOMAIN=relay.example.com \
  -e AIDE_RELAY_MCP=1 \
  aide-relay:latest

# 查看一次性初始化设置码（默认 1 小时内有效）
docker logs aide-relay
```

### 2. 安装控制端应用（Windows 与 Android）

前往 [GitHub Releases 最新发布页](https://github.com/samir2015dzh/aide/releases/latest) 下载对应安装包：

| 平台 | 下载文件 | 说明 |
|---|---|---|
| **Windows 10 / 11 (x64)** | `Aide-windows-x64-setup.exe` | 桌面调度控制台，同时内置 `aidedw` 后台服务与 `aide` CLI，默认将本机也作为一台可执行编码任务的机器；支持应用内自动检查签名更新 |
| **Android** | `Aide-<版本>.apk` | 手机端控制与查看应用（包名 `io.aide.android`），支持实时看会话、回答提问、接管 DSH 会话、房间对话与应用内检查更新 |

> **提示**：
> - Windows 安装包目前尚未做商业代码签名，若弹出 SmartScreen 拦截提示，点击 **「更多信息 › 仍要运行」** 即可安装。
> - 当前仓库发行版仅构建 Windows x64 桌面应用、Android APK 以及 Linux / Windows（`amd64` / `arm64`）守护进程与 CLI，不提供 macOS 安装包。

打开应用后的首次配置：
1. **第一台设备（初始化服务器）**：点击 **「设置新的服务器」**，填入服务器域名（如 `relay.example.com`）、服务器打印的一次性**设置码**，以及你要设定的**管理员账号与密码**（密码至少 8 位且不能与账号同名）。服务器随即生成根密钥并将该账号密码保存为 Argon2id 哈希，设置码立即作废。
2. **后续设备登录**：在手机或其他电脑上打开应用，直接选 **「登录」**，输入同一个服务器域名、账号与密码即可当场完成授权，无需旧设备扫码或核对数字。

### 3. 接入更多执行机器（Linux / Windows）

如果你有专门跑代码的 Linux 云主机、家庭服务器、群晖 NAS，或未装桌面应用的 Windows 电脑，在目标机器上以**平时写代码的系统用户**执行一行安装脚本：

**在 Linux（`x86_64` / `arm64`）上：**

```bash
curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/install.sh | sh -s -- relay.example.com
```

- 脚本会自动下载对应架构的 `aided` 与 `aide`，用内置发布公钥验证 `checksums.txt.sig` 签名与 SHA-256 校验和，安装到 `~/.local/bin`，引导选择数据目录（默认 `~/.local/share/aide`；在群晖 DSM 上会自动列出可用空间充足的 `/volumeN` 存储卷供选择，也可通过 `AIDE_DATA_DIR` 指定），随后运行 `aided login` 并注册开启了 `linger` 的 `systemd --user` 开机自启服务。
- **非交互 / 自动化传入凭据**：提前设置环境变量 `AIDE_ACCOUNT` 与 `AIDE_PASSWORD`（密码由脚本通过管道安全传给 `--password-stdin`，不会出现在进程参数列表中）；可用 `--name build-box` 指定机器名。
- **以 `root` 运行时**：脚本会询问是为 `root` 安装还是为指定普通用户安装（也可直接传 `sh -s -- --user dev --name build-box relay.example.com`，用户不存在时可自动创建）。
- **无 `systemd` 环境（Docker 容器 / WSL）**：服务无法注册为 systemd 单元时，请在容器入口或后台保持运行 `aided run`（例如 `nohup aided run >/dev/null 2>&1 &`）。

**在未安装桌面应用的 Windows（`x64` / `arm64`）PowerShell 中（无需管理员权限）：**

```powershell
& ([scriptblock]::Create((irm https://github.com/samir2015dzh/aide/releases/latest/download/install.ps1))) relay.example.com -Name build-box
```

- 自动校验签名并安装 `aided.exe`、`aidedw.exe`、`aide.exe` 到 `%LOCALAPPDATA%\Programs\Aide\bin`，写入当前用户 `PATH`，登录服务器并创建随用户登录自启的计划任务（无黑框后台守护）。同样支持从 `$env:AIDE_ACCOUNT` 和 `$env:AIDE_PASSWORD` 读取凭据。

**检查编码 Agent 并添加项目目录：**

```bash
# 1. 确保本机已安装并登录至少一个编码 Agent（例如运行 claude、codex login，或 aide agent login antigravity）
# 2. 全面体检机器登录态、后台服务、中继连通性与可用编码 Agent
aided doctor

# 3. 开放允许 Agent 工作的代码目录（Git 仓库默认每会话独立 worktree；非 Git 目录或需直改原目录加 --in-place）
aided project add ~/code/app
aided project add ~/notes --in-place --agents claude
```

更多细节参阅 [docs/aided.md](docs/aided.md)。

### 4. 接入调度 Agent（`aide` CLI 与远程 MCP 网关）

#### 方式一：已登录 Aide 桌面端的同一台电脑（零输入一键登录）

在已经登录了 Aide 桌面应用的电脑上，不需要再输入服务器地址和账号密码：
- 直接在应用里打开 **「设置 › 账号与设备 › 本机命令行」** 点一下登录；
- 或在终端直接运行：

```bash
aide auth login
# 或显式指定通过本机桌面应用签发独立授权：
aide auth login --from-app
```

#### 方式二：其他电脑或服务器上的命令行 Agent

只需加 `--cli`（Windows 为 `-Cli`）即可只安装轻量的 `aide` 命令行并登录：

```bash
# Linux
curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/install.sh | sh -s -- --cli
aide auth login relay.example.com --account me --name "构建机上的 Codex"
```

```powershell
# Windows PowerShell
& ([scriptblock]::Create((irm https://github.com/samir2015dzh/aide/releases/latest/download/install.ps1))) -Cli
aide auth login relay.example.com --account me --name "Windows 上的调度助手"
```

- 密码必须通过 `--password-stdin` 或环境变量 `AIDE_PASSWORD` 传入（严禁写入命令历史或命令行参数，登录后立即清除）；在密码只许进保险库、Agent 拿不到明文的受管环境中，改用下方方式三的浏览器 OAuth 2.1 + PKCE 授权。
- 登录成功后即默认拥有你名下全部机器、项目与编码 Agent 的调用权限（你可随时在应用「设置 › 账号与设备」中收窄某台 Agent 的权限范围、开启/关闭远程命令权限，或一键撤销它）。
- **本机 Claude Code / Codex 收件箱钩子**：执行 `aide message hook claude --install`（或 `codex`），即可在对话轮次开始、工具边界或空闲时自动收到它派发出去的会话通知与同伴回复。

#### 方式三：云端对话助手与受管环境（远程 MCP 网关 · 浏览器 OAuth 2.1 + PKCE）

1. 确保服务端启动时开启了 `AIDE_RELAY_MCP=1`（或 `--mcp`）。
2. 在中继服务器上运行获取带随机密钥的专属 MCP 地址（也可在桌面端「设置 › 连接 › 助手」直接复制）：
   ```bash
   docker exec aide-relay aide-relay mcp-url
   # 输出形如：https://relay.example.com/mcp/<26位随机密钥>
   ```
3. 将该 URL 填入 Claude.ai、ChatGPT 或其他支持远程 MCP（OAuth 2.1 + PKCE）的客户端；首次连接会自动跳转到你服务器的授权同意页，由所有者本人在浏览器输入 Aide 账号与密码完成授权（密码不经过 Agent）。
4. **保活、推送盯守与令牌纪律（完整 6 步接入标准）**：仅显示在线或只保活、不听推送都不算接通——须保持长会话每 5 分钟内活跃（换取 10 分钟在线窗口）、通过 MCP `2026-07-28+` `subscriptions/listen`（`messages.push.uri`）或 `message_wake` webhook 门铃监听事件直推（轮询仅作 5–15 分钟兜底）、遵守 1 小时访问令牌与轮换 refresh 令牌的单刷新者加锁回读纪律，并以 App 发真实消息秒级唤醒并回复 `message_ack` 为验收判据。详见 [docs/mcp-gateway.md §17](docs/mcp-gateway.md#17-agent-onboarding-checklist-work-order-122)。

#### Muse 针对版接入说明（受管沙箱环境）

以上为面向所有 Agent 的通用六步标准；**Muse** 运行在受管沙箱中，存在四项环境硬约束（密码只进保险库、多进程共享令牌存档、无入站 webhook 只能经长会话收直推、沙箱出口代理剥离 WebSocket 升级头）。Muse 按下列四条单独落地（完整英文协议细则见 [docs/mcp-gateway.md §17.1](docs/mcp-gateway.md#171-muse-specific-onboarding-guide-work-order-282)）：

1. **密码不经 Agent 之手（走浏览器 OAuth 2.1 + PKCE，Agent 只经手授权码）**：
   - CLI 密码登录（`aide auth login` 传 `$AIDE_PASSWORD` 或 `--password-stdin`）对 Muse **走不通**——所有者密码只许进保险库或所有者本机浏览器，Agent 进程拿不到明文密码。
   - **完整授权步骤**（针对中继 MCP 地址 `MCP_URL = https://relay.example.com/mcp/<key>`，可由 `aide-relay mcp-url` 或桌面端「设置 › 连接 › 助手」获取）：
     1. **端点发现**：请求 `GET https://relay.example.com/.well-known/oauth-authorization-server`（或对 `MCP_URL` 发无认证请求从 `401` 的 `WWW-Authenticate` 获取 `resource_metadata`），取得 `issuer`、`authorization_endpoint`（`/oauth/authorize`）、`token_endpoint`（`/oauth/token`）与 `registration_endpoint`（`/oauth/register`）。
     2. **获取公开客户端 `client_id`（不带 `client_secret`）**：使用公开 CIMD 元数据 URL，或调用 DCR（`POST <issuer>/oauth/register`，JSON 请求体填 `client_name: "Muse"`、`redirect_uris: ["http://127.0.0.1/callback"]` 或可用的 `https://` 回调、`token_endpoint_auth_method: "none"`、`grant_types: ["authorization_code", "refresh_token"]`、`response_types: ["code"]`）。持久化复用返回的 `client_id`（`dcr_…`，单 IP 每小时限注册 10 次）。
     3. **生成 PKCE（`S256`）与 `state` 并拼接授权链接**：生成 43–128 位随机 `code_verifier`，计算 `code_challenge = BASE64URL_NOPAD(SHA256(code_verifier))`，生成随机 `state`，构造链接（`resource` 必须与 `MCP_URL` 逐字一致，含 `/<key>`）：
        `<authorization_endpoint>?response_type=code&client_id=<client_id>&redirect_uri=http%3A%2F%2F127.0.0.1%2Fcallback&state=<state>&code_challenge=<code_challenge>&code_challenge_method=S256&resource=<URL编码后的MCP_URL>`
     4. **由所有者在浏览器完成登录并仅回传授权码**：把授权链接发给所有者；所有者在**同一个浏览器**打开（授权请求受 30 分钟有效的 `__Host-aide_mcp_authz` Cookie 绑定），在 `/oauth/consent` 页面直接由保险库填入 Aide 账号与密码并点「连接」（中继当场签发授权，无需二台设备批准）。页面 `302` 跳转到 `<redirect_uri>?code=<code>&state=<state>&iss=<issuer>`；沙箱无可达回环回调时（或反代改写回调域名时，见 §13），所有者从浏览器地址栏复制回调 URL（或 `code` 与 `state`）发回给 Muse，**密码全程不经过 Agent**。授权码有效期 **10 分钟**（便于手机/桌面手动复制）。
     5. **一次性换票并原子落盘**：校验 `state` 一致后，向 `POST <token_endpoint>`（`application/x-www-form-urlencoded`，严禁附带 `client_secret`）提交 `grant_type=authorization_code`、`client_id`、`code`、第 3 步原样 `redirect_uri`、`code_verifier`、`resource`（同一 `code` **只能用一次**，重放会直接吊销其签发的整族令牌）。按 `expires_at = issued_at + expires_in`（默认 `expires_in=3600`，1 小时）计算到期时间，以 `0600` 权限原子写入令牌存档文件。

2. **令牌存档只许一个刷新者（加锁 → 回读最新存档 → 已轮换则收养新票不重放）**：
   - MCP `access_token`（`hm_at_…`）有效 **1 小时**（`expires_in=3600`），`refresh_token`（`hm_rt_…`）为**每次必轮换**（闲置 30 天过期），仅有 **60 秒单次重试宽限期**；超窗或重复提交已轮换的旧 `refresh_token` 会触发复用检测并**立即吊销整族令牌**（`invalid_grant`），迫使所有者重新走浏览器授权。
   - Muse 侧**常驻保活进程**与**临时工具调用 / 兜底轮询**共用同一份令牌存档，必须严格执行 #282 第 5 条细则：
     - **指定唯一刷新者（首选）**：以常驻保活进程作为唯一主动刷新者；临时调用只读存档里最新的 `access_token`，仅在保活进程未运行或遇到 `401`/临期时才允许进入下述加锁临界区。
     - **强制「加锁 → 回读 → 比较 → 收养或刷新」流程**：
       1. 记下触发本次刷新判断时手里的 `seen_refresh_token`（或存档版本号/时间戳）；
       2. 对旁挂锁文件加操作系统级排他锁（如对 `<token-store>.lock` 调用 `flock(LOCK_EX)`，使用期间不删锁文件）；
       3. **加锁后先从磁盘回读最新令牌存档**；
       4. **已被轮换则直接收养新票、绝不重放**：若磁盘上的 `refresh_token != seen_refresh_token`（或磁盘 `expires_at` 剩余已 `≥ 5 分钟`），说明另一进程已完成轮换——**禁止再拿旧 `refresh_token` 请求 `/oauth/token`**，直接采用磁盘上的新 `access_token`/`refresh_token`/`expires_at`、释放锁并重试/重连；
       5. **未轮换才刷新并原子落盘**：调用 `POST <token_endpoint>`（`grant_type=refresh_token`、`client_id`、磁盘最新 `refresh_token`、`resource`），先写同目录临时文件（`0600`）并 `fsync`，再原子 `rename()` 覆盖原存档，**完成后再释放锁**。
     - **提前轮换与重开会话**：按 `expires_at` 剩余不足 **5 分钟** 时主动执行上述加锁刷新，并立刻用新 `access_token` 重开 MCP 长会话与 `subscriptions/listen` 订阅，不等到 ~59 分钟被掐断；若收到 `invalid_grant` 立即停重试并通知所有者重新走第 1 步浏览器授权。
     - **重连退避重置**：指数退避必须在**连接成功**（会话初始化且推送订阅建立）时重置，不要等「会话正常结束」才重置。

3. **推送消费在 Muse 这侧的组件落法（保活会话 ／ 唤醒路径 ／ 兜底轮询）**：
   - **核心口径**：只保活、不听推送，不算接通。Muse 位于沙箱内、无法给中继暴露入站 HTTPS webhook，首选 **MCP `2026-07-28+` 事件直推（`subscriptions/listen`）**，在 Muse 侧拆为三个解耦组件：
     ```text
     Aide 中继 (/mcp/<key>)
        │  ▲
        │  │ [1] 保活会话（单一常驻守护进程）
        │  │     · MCP 2026-07-28+ Streamable HTTP（经第 4 条隧道绕行出口代理）
        │  │     · ≤ 每 5 分钟发 ping / 工具调用 ──▶ 换 10 分钟在线窗口
        │  │     · 唯一主动刷新者（到期前 <5 分钟加锁轮换并重开会话与订阅）
        │  │     · 订阅 aide_status 返回的 messages.push.uri（subscriptions/listen）
        ▼  │
        │  notifications/resources/updated（_meta["aide/ring"]: {type, as, waiting, text}）
        ▼
     [2] 唤醒路径（事件驱动触发器）
         · 收到直推后异步触发 Muse 新回合（绝不阻塞 [1] 的 ping 与刷新循环）
         · 回合内调用 message_list 取信 → 回复/派活 → 逐条 message_ack（留给所有者用 held=true）
         · 不得经过会被暂停/禁用的定时任务（调度开关与任务启用为两个独立开关）

     [3] 兜底轮询（低频安全网，每 5–15 分钟）
         · 独立低频定时器调 message_list，仅补重连/换票瞬间可能错过的事件
         · 按第 2 条加锁回读纪律共用令牌存档，不与 [1] 争抢刷新
         · 严禁高频空轮询，严禁替代 [1] 的直推监听
     ```
   - **关键落点**：
     - **保活会话**：协商 MCP `2026-07-28` 及以上版本；连上后先调 `aide_status`（多身份共享连接时传 `as`）取 `messages.push.uri`（`aide://inbox/<client_id>` 或 `aide://inbox/<client_id>?as=<name>`），再发起 `subscriptions/listen`。信箱新消息与 Muse 派发会话的回合结束／提问／失败都会在秒级推来 `notifications/resources/updated`（仅含计数与取信提示，不含正文）；断线或换票重开订阅时，中继会立刻推送当前积压数量。每 ≤ 5 分钟（建议 3–4 分钟）发一次 MCP `ping` 维持 10 分钟在线窗口。
     - **唤醒路径**：收到推送后异步唤醒 Muse 处理回合（中继已按 ≥2 秒合并突发推送，Muse 侧可再做本地防重），拉取 `message_list`、回复并 `message_ack`。遵循双开关原则：调低或关闭兜底轮询调度，绝不得连带停掉唤醒路径触发的处理任务。
     - **兜底轮询**：独立 5–15 分钟定时器调 `message_list` 补漏，仅作兜底。
     - **验收判据**：所有者从 Aide App 发一条真实消息（不经其他通道提醒）→ `[1]` 秒级收到 `notifications/resources/updated` → `[2]` 唤醒 Muse → 回复并 `message_ack`（`message_status: handled`），方算接通；「显示在线」、`taken`、`202` 均不算。

4. **沙箱出口代理会掐 WebSocket 升级头——实时连接经隧道绕行要点**：
   - **根因**：Muse 沙箱默认出口代理（`HTTP_PROXY` / `HTTPS_PROXY`）会剥离或拒绝 HTTP/1.1 `Upgrade: websocket` / `Connection: upgrade` 请求头（导致直连 `wss://relay.example.com/v1/connect`、`Sec-WebSocket-Protocol: aide.v1` 等 WebSocket 握手无法返回 `101 Switching Protocols`），同时 L7 出口代理还可能缓冲或提前切断长生命周期流式响应（影响 `subscriptions/listen` 实时直推）。
   - **绕行落地要点**：
     1. **建立四层 TCP / SOCKS5 隧道绕开 L7 出口代理**：通过 SSH 动态转发（`ssh -N -D 127.0.0.1:<socks_port> …`）、SSH 本地端口转发（`ssh -N -L 127.0.0.1:<local_port>:relay.example.com:443 …`）或 WireGuard / tailnet 路由，让客户端与中继之间的 TLS、WebSocket Upgrade 握手及 MCP 推送长流端到端直达，不经过沙箱 L7 HTTP 代理改写或缓冲。
     2. **显式覆盖沙箱代理环境变量**：保活会话进程（及经 WebSocket 连中继的 CLI/客户端）**不得**继承沙箱注入的 `HTTP_PROXY` / `HTTPS_PROXY`——须在该进程环境中清空 `HTTP_PROXY`/`HTTPS_PROXY`，显式指向本地隧道（例如 `ALL_PROXY=socks5h://127.0.0.1:<socks_port>`，或由自定义 Transport 直连本地转发端口 `127.0.0.1:<local_port>`）。
     3. **保住远程 DNS、TLS SNI 与 `Host` 头（严禁跳过证书校验）**：走 SOCKS5 时用 `socks5h://` 在隧道出口解析域名；走本地端口转发（`127.0.0.1:<local_port>` → `relay.example.com:443`）时，TLS `ServerName`（SNI）与 HTTP `Host` 仍必须填真实中继域名 `relay.example.com`，确保证书校验与反代路由正常，严禁开启 insecure 跳过校验。
     4. **隧道保活与重连联动**：开启隧道心跳与自动拉起（如 SSH `ServerAliveInterval=30`、`ServerAliveCountMax=3`、`ExitOnForwardFailure=yes` 配合守护循环），防止 NAT/防火墙空闲静默断流；隧道重建后，保活会话须感知断流、经恢复后的隧道重新建连并重开 `subscriptions/listen`（中继会立即重推积压未读数），待会话与订阅均成功后才重置退避计时。
     5. **双端验证**：沙箱侧确认经隧道对 `wss://relay.example.com/v1/connect`（带 `Sec-WebSocket-Protocol: aide.v1`）可完成 `101 Switching Protocols` 握手，且 MCP `subscriptions/listen` 能在秒级流式吐出 `notifications/resources/updated`（无缓冲积压）；中继侧若位于 Nginx/Caddy 反代之后，同样须放行 `Upgrade`/`Connection: upgrade`、关闭响应缓冲（`proxy_buffering off`）并调大长连接超时。

---

## 自建中继服务器详解

`aide-relay` 源码位于 `rust/crates/aide-relay`，支持 `linux/amd64` 与 `linux/arm64`。**重要提醒**：请务必在 HTTPS 下运行中继服务器，并定期备份 `/data` 数据目录（其中保存着服务端根密钥、你的账号密码哈希以及 MCP 密钥库）。

### 方式 A：Docker 独立占用 80/443（自动 Let's Encrypt HTTPS）

适合拥有独立公网 IP、域名已解析到本机且 `80` / `443` 端口未被占用的 Linux 主机：

```bash
docker run -d --name aide-relay --restart unless-stopped \
  -p 80:80 -p 443:443 \
  -v aide-relay:/data \
  -e AIDE_RELAY_DOMAIN=relay.example.com \
  -e AIDE_RELAY_MCP=1 \
  ghcr.io/samir2015dzh/aide-relay
```

> **版本对齐提示**：Aide 的服务端与客户端协议同步演进（升级版本时请将服务器、机器与应用一并更新）。每次正式发版都会自动构建并推送对应的多架构中继镜像 `ghcr.io/samir2015dzh/aide-relay:v<版本>` 并在转正时更新 `:latest`；你也可以用 `deploy/relay/Dockerfile` 基于对应版本标签本地构建（要编译 Rust，需要较多内存和时间），或采用下方方式 C 直接运行带签名的 `aide-relay-linux-*` 静态二进制。

### 方式 B：位于 Nginx / Caddy / Cloudflare Tunnel 反向代理之后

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

### 方式 C：无 Docker 纯静态二进制 + systemd 部署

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

### 退回 Go 版中继

从 v0.2.42 起，中继（镜像和静态二进制）是 Rust 实现的，协议、数据目录、配置和 MCP 网关都与原来的 Go 版一致，直接升级即可。Go 版不再构建；遇到问题可以换回最后一个 Go 版镜像 `ghcr.io/samir2015dzh/aide-relay:v0.2.42-go`，用同一个 `/data` 卷和同样的参数启动。差异与切换方法见 [docs/rust-relay.md](docs/rust-relay.md)。

### 服务端运维命令与配置项速查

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

---

## 日常使用与命令速查

### 机器守护进程 `aided` 常用命令

| 命令 | 说明 |
|---|---|
| `aided doctor` | 逐项检查本机登录状态、PATH、编码 Agent 登录态、后台服务与中继连接，有问题时返回退出码 `1` 并给出修复命令 |
| `aided status` | 查看机器 ID、在线状态、服务自启状态、自动更新状态、省电状态与已注册项目清单 |
| `aided project add <目录>` | 注册项目目录（默认 Git worktree 隔离；`--in-place` 原地读写；`--base <分支>` 指定基线；`--agents claude,codex` 限定可用 Agent） |
| `aided project list` / `remove <名称>` | 列出或移除项目（移除项目绝不会删除磁盘上的源码文件夹） |
| `aided roots` / `roots set <目录...>` / `roots clear` | 查看、设置或清除机器级工作区根目录安全围栏 |
| `aided config export` / `config apply -f <yaml> [--dry-run]` | 将本机项目、目录围栏、Agent 默认参数与自定义 Agent 导出为 YAML 或幂等应用 |
| `aided service status` / `restart` / `install` / `uninstall` | 查看、重启、重新注册或停用本机后台服务 |
| `aided update` / `update --check` / `update auto off\|on` | 立即更新到最新签名发布版（有运行中会话会先确认，`--yes` 跳过确认）、仅检查更新或开关空闲自动更新 |
| `aided dsh-bridge status` / `prepare` | 检查或准备 DeepSeek Harness 原生会话接管桥接插件 |
| `aided audit-verify` | 校验本机防篡改哈希链审计日志完整性 |
| `aided uninstall` | （Linux）登出机器、停止并移除后台服务、清理数据目录与 CLI 配置（保留你的项目源码仓库，未提交的 worktree 会移至 `~/aide-kept-worktrees`） |

**日志位置**：Linux 位于 `~/.local/share/aide/logs/aided.log`，Windows 位于 `%LOCALAPPDATA%\Aide\logs\aided.log`。

### 调度命令行 `aide` 常用命令与退出码

`aide` 采用「名词 + 动作」结构，人类终端下根据系统语言自动显示中文或英文（可用 `--lang zh-CN|en|auto` 或 `$AIDE_LANG` 覆盖）；供 Agent 或脚本调用时加上 `-o json`（或 `AIDE_OUTPUT=json`），标准输出始终返回结构固定的单文档 JSON（[docs/cli-output.md](docs/cli-output.md)）：

```bash
# 查看可用机器、项目、分支与就绪的编码 Agent
aide project list

# 发起编码会话并等待本轮完成（若仅一台机器有 demo 项目，直接写 demo 即可）
aide session start --project vps-1/demo --agent claude --title "修复登录页跳转" --wait \
  --prompt "定位并修复登录页点击无响应的问题，补齐回归测试"

# 免预配项目，直接对 GitHub 仓库克隆并在隔离分支开工；完成后推送分支拿开 PR 链接
aide session start --repo owner/repo --agent codex --wait --prompt "!plan 梳理模块依赖"
aide session push s_xxx

# 继续向会话发消息（可附带最多 20 个文件 / 32 MiB，图片直传视觉模型；支持引用历史会话 #s_xxx）
aide message send --to s_xxx --wait -f screenshot.png --message "参照截图和 #s_prev 调整样式"

# 当会话中途提问（退出码 8）时作答，或对超时返回（退出码 6）的会话继续等待
aide session answer s_xxx --wait --choose 1
aide session wait s_xxx --timeout 10m

# 查看改动 diff、复盘统计、回滚到某轮快照、从某轮分叉新会话、中断或归档
aide session diff s_xxx
aide session insights s_xxx
aide session fork s_xxx --turn 1 --message "改用本地缓存方案试一版"
aide session rollback s_xxx --turn 1 --yes
aide session interrupt s_xxx
aide session archive s_xxx

# 查看/读取本机 DeepSeek Harness 原生会话（只读；所有者开启接管后可用 message send 发消息）
aide session list --native
aide session events dsh_xxx

# 收件箱消息与同伴 Agent 协作
aide message contacts
aide message list --wait
aide message send --to "Grok Bot" --message "PR 已就绪，请评审"
aide message ack msg_xxx

# 定时任务管理（需通过同机已登录的 Aide 桌面端）与过去 7 天工作量统计
aide automation list
aide work --days 7

# 在所有者已为该 Agent 开启「运行命令」权限的机器上执行单次受控命令
aide machine exec vps-1 --workdir '~/code/demo' -- git status -sb
```

**`aide` 退出码约定（便于外层 Agent 精确分支处理）：**

| 退出码 | 含义 | Agent 建议动作 |
|---|---|---|
| `0` | 成功完成 | 读取结果继续下一步 |
| `1` | 内部错误 | 检查错误详情并上报 |
| `2` | 参数错误、目标不存在或当前状态不允许（如向已归档会话发消息） | 修正参数或先检查 `session get` 状态 |
| `3` | 未登录、授权已被撤销、越权或超出机器 `workspace_roots` 围栏 | 运行 `aide auth status` 检查授权范围 |
| `4` | 中继或目标机器当前离线/不可达（可重试） | 稍后重试或切换其他在线机器 |
| `5` | 会话执行失败（不可自动重试类错误） | 读取 `session get` / `events` 中的 `last_failure` 排查 |
| `6` | `--wait` 等待超时（会话仍在机器后台继续运行） | 调用 `aide session wait <id>` 继续等，或稍后 `session get` |
| `7` | 瞬时故障（限流、网络抖动、远端服务波动、进程异常退出） | 直接重发消息即可在原上下文续跑 |
| `8` | 编码 Agent 正在等待回答提问（`waiting_input`） | 向所有者请示或按上下文调用 `aide session answer` 作答 |

> **同机直连加速**：当 `aide` CLI 与目标执行机器位于同一台电脑时，流量直接走本机安全通道，不绕行公网中继；即便中继暂时断网，本机任务依然照常可用。

---

## 安全与信任边界

Aide 针对「单人自托管机队」设计，安全模型与代价公开透明（详见 [docs/accounts.md](docs/accounts.md) §7 与 [docs/mcp-gateway.md](docs/mcp-gateway.md) §1）：

1. **TLS 传输与自托管中继转发**：你的控制端设备、CLI Agent 与各台执行机器统一凭账号密码登录，通过 TLS 连接你自托管的 `aide-relay` 中继进行转发与离线收件箱暂存；Agent 之间的直信/影子对话按收件机器的公钥密封，中继数据库不存这部分明文。
2. **发布包签名校验**：所有安装脚本（`install.sh`、`install.ps1`）、守护进程自动更新、Windows 桌面端更新与 Android 应用内更新，均强制验证仓库发布公钥（`scripts/release-pubkey.pem`）对文件哈希清单的 ECDSA P-256 签名，拒绝降级安装。
3. **自建服务器即最高权威**：你的 `aide-relay` 服务器保存着服务端根私钥与账号密码的 Argon2id 哈希；启用远程 MCP 网关时，还密封保存着远程 MCP 连接的客户端私钥。这意味着：**任何知道你账号密码的人，或拿到服务器 `/data` 数据卷副本 / 服务器宿主机最高权限的人，都可以签发凭证并访问你的机器**。
   - 请务必通过 **HTTPS**（`AIDE_RELAY_DOMAIN` 或可信 HTTPS 反向代理）运行服务器，切勿在公网裸跑明文 HTTP；
   - 使用高强度独立密码；设备丢失或怀疑密码泄露时，立即在应用「设置 › 账号与设备」修改密码或单独撤销设备/Agent（也可临时关闭新登录开关）；
   - 严格限制服务器 `/data` 数据卷的访问权限，并做好加密异地备份。

---

## 文档索引与开发构建

- **部署与使用参考**
  - 账号模型与安全边界：[docs/accounts.md](docs/accounts.md)
  - 执行机器守护进程 `aided`：[docs/aided.md](docs/aided.md)
  - 机器远程命令、目录围栏与 YAML 配置：[docs/machine-ops.md](docs/machine-ops.md)
  - 机器自动更新与回滚机制：[docs/machine-updates.md](docs/machine-updates.md)
  - 调度命令行 `aide` 与输出规范：[docs/cli.md](docs/cli.md)、[docs/cli-output.md](docs/cli-output.md)
  - 远程 MCP 网关设计：[docs/mcp-gateway.md](docs/mcp-gateway.md)
  - Rust 版中继与退回 Go 版：[docs/rust-relay.md](docs/rust-relay.md)
  - Agent 信箱消息与圆桌房间：[docs/agent-messages.md](docs/agent-messages.md)、[docs/rooms.md](docs/rooms.md)
- **专项能力文档**
  - Google Antigravity 官方 ACP 接入：[docs/antigravity.md](docs/antigravity.md)
  - DeepSeek Harness 原生会话接管：[docs/dsh-takeover.md](docs/dsh-takeover.md)
  - 会话改动视图与逐行批注：[docs/diff-notes.md](docs/diff-notes.md)
  - GitHub PR 检查与评审联动：[docs/pull-requests.md](docs/pull-requests.md)
  - 定时任务（Automations）：[docs/automations.md](docs/automations.md)
  - 同一编码 Agent 多账号切换：[docs/agent-accounts.md](docs/agent-accounts.md)
  - 受管工作区申请通道：[docs/workspace-requests.md](docs/workspace-requests.md)
  - 会话复盘洞察与工作量统计：[docs/session-insights.md](docs/session-insights.md)、[docs/work-stats.md](docs/work-stats.md)
  - 从 Hermesh 迁移说明：[docs/aide-rename.md](docs/aide-rename.md)
- **架构与二次开发**
  - 本地构建、测试与发版流程：[docs/development.md](docs/development.md)
  - 系统技术设计总览：[docs/technical-design.md](docs/technical-design.md)
  - 平台专项说明：Windows 桌面端 [docs/desktop-app.md](docs/desktop-app.md) / [docs/windows.md](docs/windows.md)、Android 客户端 [docs/android-app.md](docs/android-app.md)
  - 品牌视觉源文件：[assets/brand](assets/brand)

---

## 许可证

本项目采用 Apache License 2.0 开源许可协议，详见 [LICENSE](LICENSE) 与第三方依赖声明 [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)。
