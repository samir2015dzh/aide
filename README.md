<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logo-dark.svg">
    <img src="docs/assets/logo-light.svg" alt="Aide" height="44">
  </picture>
</p>

<h1 align="center">你的 Agent 的副官</h1>

<p align="center">
  用你自己的电脑、自己的编码 Agent，在桌面、手机或另一个 Agent 里派任务、看进展、批代码。<br>
  开源，完全自托管——没有官方中心服务器，一切跑在你自己的机器和中继上。
</p>

<p align="center">
  <a href="https://github.com/samir2015dzh/aide/releases/latest"><strong>最新发布</strong></a> ·
  <a href="#快速开始">快速开始</a> ·
  <a href="docs/deploy-prompts.md">交给 Agent 直接部署</a> ·
  <a href="docs/relay-server.md">自建服务器</a> ·
  <a href="docs/commands.md">命令速查</a> ·
  <a href="docs/aide-rename.md">从 Hermesh 迁移</a> ·
  <a href="README.en.md"><strong>English</strong></a>
</p>

---

**Aide** 把你平时用的云端助手（Claude.ai、ChatGPT）、命令行里的个人调度 Agent，和你多台电脑上的 **Claude Code、Codex、Google Antigravity、DeepSeek Harness（DSH）** 等编码 Agent 连成一张只属于你的私网：

```text
  控制端（Windows 桌面端 / Android 手机）     调度方（aide CLI / 云端助手 MCP）
                       │                                     │
                       └──────────────────┬──────────────────┘
                                          ▼
                            你自建的中继服务器（aide-relay）
                                          │
                                          ▼
                        你的执行机器（aided · Linux / Windows）
                    驱动本机 Claude Code / Codex / Antigravity / DSH 等
```

每套环境都由你自己跑一台 `aide-relay` 中继服务器：所有设备、执行机器和调度 Agent 都用你设定的唯一账号密码经 TLS 接入，由你自己的中继负责转发与离线暂存。

图标叫**「副官星」**：中间的实点是你，外圈是你的轨道，轨道缺口里的小星是你的副官——绕着你转，随时替你传令。

> 从 Hermesh 迁移过来时，改名前的数据卷、机器凭证与本地安装可直接平滑衔接，步骤见 [docs/aide-rename.md](docs/aide-rename.md)。

---

## 核心能力

### 手机与桌面随时看进展、随时插手

在 Windows 桌面端或 Android 手机上，实时查看每台机器上编码 Agent 的流式输出、上下文窗口占比和输出速率（`tok/s`）。Agent 做到一半停下来问你问题时，手机上点一下就能回答，离开电脑也不卡进度。

[Windows 桌面端](docs/desktop-app.md) · [Android 客户端](docs/android-app.md)

### 让一个 Agent 给其他机器上的 Agent 派活

把 `aide` CLI 装给命令行里的个人 Agent，或者开启中继自带的远程 MCP 网关接上 Claude.ai、ChatGPT。调度方可以直接查项目、往指定机器派编码任务、等结果、接通知；就算调度 Agent 离线，中继收件箱也会把完工、报错和提问通知暂存最多 30 天，支持 Webhook 唤醒。

[命令行参考](docs/cli.md) · [远程 MCP 网关](docs/mcp-gateway.md) · [Agent 信箱](docs/agent-messages.md)

### 每个会话独立分支，改坏了随时回退

Git 仓库项目默认走独立 Worktree 模式：每个会话自动切出 `aide/<会话ID>` 分支（支持 `.worktreeinclude` 复制本地未跟踪配置），每轮结束留一份快照提交。想换个思路就从任意历史轮次分叉出新会话，改歪了直接回滚到上一轮；非 Git 目录或需要直改工作区时，也支持 `--in-place` 原地模式。

每个活跃会话还会自动分到 10 个互不冲突的本地端口（`20000–26999`，通过 `AIDE_PORT_BASE`、`AIDE_PORT_COUNT=10`、`AIDE_WORKTREE` 注入），多开前后端开发服务不会撞端口。

[机器守护进程 `aided`](docs/aided.md)

### 像做 Code Review 一样逐行批注代码

桌面端会话页内置「改动」视图，可以直接在新增、删除或上下文代码行上添加多条批注。点一下「发给 agent」，系统会按文件和行号打包成一条清晰指令发回去改；代码更新后行号自动重定位，失效的批注也会标出来。

[逐行批注文档](docs/diff-notes.md)

### 直接处理 GitHub PR 检查与评审意见

执行机器直接复用你本机已登录的 `gh` CLI（Aide 不存也不转发你的 GitHub Token）。在会话里即可查看当前分支的 PR 状态、失败的 Actions 检查和评审评论：失败检查一键「交给 agent 修」，勾选评审意见直接发回改，还没开 PR 也能一键推分支让 Agent 起草。

[PR 联动文档](docs/pull-requests.md)

### 多 Agent 圆桌房间

在应用里可以把跨机器的编码 Agent 和个人 Agent 拉进同一个房间（最多 12 名成员）。支持手动 `@` 点名，也可以开启圆桌模式让成员自动接力讨论——超时自动跳过、到达轮次上限自动收口，并生成带 SHA-256 摘要的 `[FINAL]` 结论卡片。

[房间文档](docs/rooms.md) · [Agent 信箱](docs/agent-messages.md)

### 定时任务与多账号热切换

按机器本地时区设定定时任务（每小时、每天、每个工作日或每周），在指定项目上定时唤起选定的编码 Agent；新建时默认关闭，先点「试跑一次」确认效果再打开。

在桌面端还可为 Claude Code、Codex、Antigravity 配置多个独立账号槽位（通过 `CLAUDE_CONFIG_DIR` / `CODEX_HOME` / `GEMINI_HOME` 隔离），登录态与用量独立统计，Aide 不复制也不读写凭据文件。

[定时任务](docs/automations.md) · [多账号切换](docs/agent-accounts.md)

### 还有这些

- **免预配直接开工**：不用先添加项目，直接运行 `aide session start --repo owner/repo`，用机器自己的 Git 凭据克隆并在隔离分支干活。
- **原生会话读取与接管**：可只读浏览本机 Claude Code、Antigravity 与 DeepSeek Harness 原生会话；装上桥接插件后，可在桌面和手机端直接接管 DSH 原生会话发消息与中断（[DSH 接管](docs/dsh-takeover.md)）。
- **跨会话引用与提示词宏**：消息里写 `#s_xxx` 自动附上那个会话的摘要和改动统计；支持 `!plan`（只出方案不改文件）和 `!implement`（按方案落地）。
- **会话复盘与工作量统计**：按轮次查看耗时、重试、工具调用、Token 消耗和提示词改进建议，并统计近期工作量（[会话复盘](docs/session-insights.md) · [工作量统计](docs/work-stats.md)）。
- **机器目录围栏与 YAML 配置**：用 `aided roots set` 划定允许浏览、建项目和执行远程命令（`aide machine exec`）的根目录；用 `aided config export` / `apply` 把整机配置导出为单文件 YAML（[机器运维](docs/machine-ops.md)）。
- **受管工作区申请通道**：对带有 `_workspace.json` 的目录，自动向编码 Agent 注入规矩与结构化的工具/权限/信息/系统变更申请通道（[工作区申请](docs/workspace-requests.md)）。

---

## 支持的编码 Agent

执行机器上的 `aided` 会自动探测本机已安装的编码 Agent，并在应用与 CLI 中统一展示状态、模型与会话：

| 编码 Agent | `--agent` 标识 | 接入方式 | 支持要点 |
|---|---|---|---|
| **Claude Code** | `claude` | 官方 CLI / ACP | 流式回复、中途提问回答（`AskUserQuestion`）、模型选择、用量遥测、多账号切换、外部会话读取与续聊 |
| **Codex** | `codex` | 官方 CLI (`app-server`) | 流式回复、模型与推理强度/速度档位、用量显示、多账号切换、消息钩子 |
| **Google Antigravity** | `antigravity` | 官方独立 ACP 服务 (`agy_acp_server`) | 应用内一键校验安装、`aide agent login antigravity` 授权、动态模型与推理强度档位、额度识别、原生会话只读浏览、多账号切换（[文档](docs/antigravity.md)） |
| **DeepSeek Harness (DSH)** | `deepseek` | `@aide/dsh-bridge` 或 `dsh --profile acp` | 装桥接插件后由 DSH Desktop 原生运行并支持双端续聊与接管原生会话（`dsh_…`）；未装插件走 ACP 模式（[文档](docs/dsh-takeover.md)） |
| **主流内置 ACP Agent** | `gemini` / `cursor` / `copilot` / `opencode` / `qwen` / `goose` / `auggie` / `kimi` / `kiro` / `qoder` / `codebuddy` / `grok` | 各工具官方 ACP 子命令 | 安装并登录后自动识别，统一支持 Worktree 隔离、实时流式查看、中断与归档 |
| **自定义 ACP Agent** | 自定义名称 | 任意兼容 ACP 的命令 | 在桌面端「设置 › 连接 › 其他 Agent」配置并先握手实测通过再保存（Windows 下敏感变量经 DPAPI 密封隔离） |

---

## 快速开始

> **手头已经有编码 Agent？** 可以直接跳过手动命令：去 [docs/deploy-prompts.md](docs/deploy-prompts.md) 复制对应场景的提示词发给 Claude Code、Codex、Antigravity、DSH、OpenCode 或 Cursor，由它自动完成预检、安装、配置和自检。

### 1. 启动自己的中继服务器（`aide-relay`）

在有公网 IP、域名已解析且 `80` / `443` 端口空闲的 Linux 主机上，用 Docker 一行拉起（自动申请 Let's Encrypt HTTPS 证书，并开启远程 MCP 网关）：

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

如果你的服务器已有 Nginx / Caddy / Cloudflare Tunnel 占用 443 端口、没有 Docker 想用静态二进制 + systemd、想试用 Rust 版中继（不含 MCP 网关），或需要查看全部运维命令与环境变量参数，请看 [docs/relay-server.md](docs/relay-server.md)。

### 2. 安装控制端应用（Windows 与 Android）

前往 [GitHub Releases 最新发布页](https://github.com/samir2015dzh/aide/releases/latest) 下载：

- **Windows 10 / 11 (x64)**：`Aide-windows-x64-setup.exe` —— 桌面控制台，同时内置 `aidedw` 后台服务与 `aide` CLI，本机默认就是一台执行机器。目前尚未做商业代码签名，若遇 SmartScreen 提示，点 **「更多信息 › 仍要运行」** 即可。
- **Android**：`Aide-<版本>.apk`（包名 `io.aide.android`）—— 随时看会话、答提问、接管 DSH 会话和进房间讨论。

> 当前发行版仅提供 Windows x64 桌面端、Android APK 与 Linux / Windows（`amd64` / `arm64`）守护进程和 CLI，不提供 macOS 安装包。

打开应用后：
1. **第一台设备**：选 **「设置新的服务器」**，填入服务器域名、中继打印的一次性设置码，以及你要设定的管理员账号和密码（至少 8 位且不能与账号同名）。
2. **其他设备**：直接选 **「登录」**，输入同一个域名、账号和密码即可。

### 3. 接入更多执行机器（`aided`）

想把 Linux 开发机、家庭服务器、群晖 NAS 或未装桌面端的 Windows 电脑加进来跑编码 Agent，以平时写代码的系统用户执行对应安装脚本（自动校验签名并注册开机自启服务）：

```bash
# Linux（x86_64 / arm64）
curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/install.sh | sh -s -- relay.example.com
```

```powershell
# Windows（x64 / arm64，PowerShell，无需管理员权限）
& ([scriptblock]::Create((irm https://github.com/samir2015dzh/aide/releases/latest/download/install.ps1))) relay.example.com -Name build-box
```

装完后做一次体检并登记代码目录：

```bash
aided doctor
aided project add ~/code/app
```

非交互环境变量传入、root 指定用户、无 systemd 环境（容器 / WSL）与详细选项，见 [docs/aided.md](docs/aided.md) 与 [docs/commands.md](docs/commands.md)。

### 4. 接入调度 Agent（`aide` CLI 与远程 MCP）

- **同一台已登录桌面端的电脑**（免输入账号密码）：
  ```bash
  aide auth login --from-app
  ```
- **其他电脑或服务器上的命令行 Agent**（只装轻量 CLI；密码须通过环境变量 `AIDE_PASSWORD` 或 `--password-stdin` 传入）：
  ```bash
  curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/install.sh | sh -s -- --cli
  aide auth login relay.example.com --account me --name "构建机上的 Codex"
  ```
- **云端助手（Claude.ai / ChatGPT 等远程 MCP）**：确保中继开启 `AIDE_RELAY_MCP=1`，运行 `docker exec aide-relay aide-relay mcp-url` 拿到专属地址填进客户端，在浏览器走 OAuth 2.1 + PKCE 授权即可（密码不经过 Agent）。通用保活、事件直推与令牌轮换标准见 [docs/mcp-gateway.md §17](docs/mcp-gateway.md#17-agent-onboarding-checklist-work-order-122)；Muse 受管沙箱环境专项接入见 [docs/muse-onboarding.md](docs/muse-onboarding.md)。

---

## 日常命令概览

`aide` 采用「名词 + 动作」结构，面向脚本或 Agent 调用时可加 `-o json` 输出固定结构 JSON：

```bash
aide project list
aide session start --project vps-1/demo --agent claude --title "修复登录页跳转" --wait \
  --prompt "定位并修复登录页点击无响应的问题，补齐回归测试"
aide message send --to s_xxx --wait -f screenshot.png --message "参照截图和 #s_prev 调整样式"
aide session diff s_xxx
```

完整的 `aided` 守护进程命令、`aide` 全量命令示例、同机直连说明与 `0–8` 退出码约定，见 [docs/commands.md](docs/commands.md)。

---

## 安全与信任边界

Aide 面向「单人自托管机队」，安全边界直接说透（详见 [docs/accounts.md](docs/accounts.md) §7 与 [docs/mcp-gateway.md](docs/mcp-gateway.md) §1）：

1. **全链路 TLS 与直信密封**：设备、机器与调度 Agent 均经 TLS 连接你的 `aide-relay`；Agent 之间的直信和影子对话按收件机器公钥密封，中继数据库不存明文。
2. **发布包强制验签**：安装脚本与各端自动更新都用仓库公钥（`scripts/release-pubkey.pem`）校验 ECDSA P-256 签名，拒绝降级安装。
3. **自建服务器即最高权威**：`aide-relay` 保存服务端根私钥、账号的 Argon2id 密码哈希，以及（开启 MCP 时密封的）远程 MCP 客户端私钥。任何人知道你的账号密码，或拿到服务器 `/data` 卷副本 / 宿主机最高权限，都可以签发凭证访问你的机器——请务必启用 HTTPS、使用独立强密码、保护并备份 `/data`，设备丢失时在应用「设置 › 账号与设备」及时撤销或改密。

---

## 文档索引

- **部署与运维**
  - [交给 Agent 直接部署（复制即用提示词）](docs/deploy-prompts.md)
  - [自建中继服务器详解（Docker / 反代 / systemd / 运维命令）](docs/relay-server.md) · [Rust 版中继（试用）](docs/rust-relay.md)
  - [日常使用与命令速查（`aided` / `aide` / 退出码）](docs/commands.md)
  - [执行机器守护进程 `aided`](docs/aided.md) · [机器运维、目录围栏与 YAML 配置](docs/machine-ops.md) · [自动更新与回滚](docs/machine-updates.md)
  - [调度命令行 `aide`](docs/cli.md) · [CLI JSON 输出规范](docs/cli-output.md)
  - [远程 MCP 网关](docs/mcp-gateway.md) · [Muse 受管沙箱接入说明](docs/muse-onboarding.md)
  - [账号模型与安全边界](docs/accounts.md) · [从 Hermesh 迁移](docs/aide-rename.md)
- **功能文档**
  - [Google Antigravity 接入](docs/antigravity.md) · [DeepSeek Harness 原生会话接管](docs/dsh-takeover.md)
  - [改动视图与逐行批注](docs/diff-notes.md) · [GitHub PR 检查与评审联动](docs/pull-requests.md)
  - [Agent 信箱](docs/agent-messages.md) · [多 Agent 圆桌房间](docs/rooms.md)
  - [定时任务](docs/automations.md) · [同 Agent 多账号切换](docs/agent-accounts.md)
  - [受管工作区申请通道](docs/workspace-requests.md) · [会话复盘洞察](docs/session-insights.md) · [工作量统计](docs/work-stats.md)
- **开发与构建**
  - [本地构建、测试与发版](docs/development.md) · [系统技术设计总览](docs/technical-design.md)
  - [Windows 桌面端](docs/desktop-app.md)（[Windows 平台说明](docs/windows.md)） · [Android 客户端](docs/android-app.md) · [品牌视觉源文件](assets/brand)

---

## 许可证

本项目采用 Apache License 2.0 开源许可协议，详见 [LICENSE](LICENSE) 与第三方依赖声明 [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)。
