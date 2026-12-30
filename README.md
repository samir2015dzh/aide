<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logo-dark.svg">
    <img src="docs/assets/logo-light.svg" alt="Aide" height="44">
  </picture>
</p>

<h1 align="center">你的 Agent 的副官</h1>

<p align="center">
  <sub>
    <a href="README.en.md"><strong>English</strong></a> ·
    <a href="docs/deploy-prompts.md">交给 Agent 直接部署</a> ·
    <a href="docs/relay-server.md">自建服务器</a> ·
    <a href="docs/commands.md">命令速查</a> ·
    <a href="docs/aide-rename.md">从 Hermesh 迁移</a>
  </sub>
</p>

<p align="center">
  开源，完全自托管。用你自己的电脑和编码 Agent，在桌面、手机或另一个 Agent 里派任务、看进展、批代码。<br>
  没有官方中心服务器——中继自己跑，机器自己管，所有连接只经过你自己的服务器。
</p>

<h3 align="center">
  <a href="https://github.com/samir2015dzh/aide/releases/latest"><ins>最新发布</ins></a> &nbsp;·&nbsp;
  <a href="#快速上手"><ins>快速上手 →</ins></a>
</h3>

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

图标叫**「副官星」**：中间的实点是你，外圈是你的轨道，缺口里那颗小星是你的副官——绕着你转，随时替你传令。

> 从 Hermesh 迁移过来时，改名前的数据卷、机器凭证与本地安装可直接平滑衔接，步骤见 [docs/aide-rename.md](docs/aide-rename.md)。

---

## 你能用它做什么

### 离开电脑，也能盯着干活、随时插手

在 Windows 桌面端或 Android 手机上，实时看每台机器上编码 Agent 的流式输出、上下文占用和输出速率。Agent 做到一半停下来问你问题时，手机上点一下就能答复，不在桌前活也不会卡住。

[桌面端文档 →](docs/desktop-app.md) · [Android 文档 →](docs/android-app.md)

### 让一个 Agent 调动你其他机器上的 Agent

给命令行里的个人 Agent 装上 `aide` CLI，或者打开中继自带的远程 MCP 网关接上 Claude.ai、ChatGPT。外层 Agent 能直接查项目、往指定机器派编码会话、等结果、接通知；调度方离线时，中继收件箱会替它把完工、报错和提问通知暂存最多 30 天，也支持 Webhook 唤醒。

[CLI 文档 →](docs/cli.md) · [远程 MCP 网关 →](docs/mcp-gateway.md) · [Agent 信箱 →](docs/agent-messages.md)

### 并行 Worktree，改坏了随时退回

Git 项目默认每个会话切出独立的 Worktree 分支，每轮结束留一份快照，多条任务并行互不干扰。想试另一条思路就从任意轮次分叉，改歪了直接回滚；每个活跃会话还会分到 10 个互不冲突的本地端口，多开前后端服务不会撞车。非 Git 目录或想直改工作区，也支持 `--in-place` 原地模式。

[机器守护进程 `aided` →](docs/aided.md)

### 像做 Code Review 一样逐行批注

在桌面端会话里打开「改动」视图，直接在新增、删除或上下文代码行上留批注。点一下「发给 agent」，系统会按文件和行号打包成一条清晰指令发回去改；代码更新后行号自动重定位，失效的批注也会标出来。

[逐行批注文档 →](docs/diff-notes.md)

### 直接处理 GitHub PR 检查与评审意见

执行机器直接复用你本机已登录的 `gh` CLI，Aide 从不保存或转发你的 GitHub Token。在会话里就能看当前分支的 PR 状态、失败的 Actions 检查和评审评论——失败检查一键交给 Agent 修，挑几条意见直接发回改，还没开 PR 也能一键推分支让它起草。

[PR 联动文档 →](docs/pull-requests.md)

### 把多个 Agent 拉进同一个房间讨论

在应用里可以把跨机器的编码 Agent 和个人 Agent 拉进同一个房间（最多 12 名成员）。可以手动 `@` 点名，也可以开圆桌模式让它们自动接力讨论，超时跳过、到轮次自动收口并输出结论卡片。

[房间文档 →](docs/rooms.md) · [Agent 信箱 →](docs/agent-messages.md)

### 定时跑任务，多账号随时切换

按机器本地时区设好定时任务（每小时、每天、每个工作日或每周），新建时默认关闭，先点「试跑一次」确认没问题再打开。在桌面端还可以给 Claude Code、Codex、Antigravity 配多个独立账号槽位，目录与用量各自隔离，不用反复登出就能切换。

[定时任务 →](docs/automations.md) · [多账号切换 →](docs/agent-accounts.md)

**开箱即用的还有：**

- **免预配直接开工**：不用先登记项目，直接运行 `aide session start --repo owner/repo`，用机器自己的 Git 凭据克隆到隔离分支开干。
- **原生会话读取与接管**：可只读浏览本机 Claude Code、Antigravity 和 DeepSeek Harness 原生会话；装上桥接插件后，可在桌面和手机端直接接管 DSH 原生会话（[DSH 接管](docs/dsh-takeover.md)）。
- **跨会话引用与提示词宏**：消息里写 `#s_xxx` 自动带上那个会话的摘要和改动统计；支持 `!plan` 只出方案不改文件、`!implement` 按方案落地。
- **会话复盘与工作量统计**：按轮查看耗时、重试、工具调用、Token 消耗与提示词建议，并统计近期工作量（[会话复盘](docs/session-insights.md) · [工作量统计](docs/work-stats.md)）。
- **机器目录围栏与 YAML 配置**：限定允许浏览、建项目和执行远程命令的根目录范围，并把整机配置导出为单文件 YAML（[机器运维](docs/machine-ops.md)）。
- **受管工作区申请通道**：对带 `_workspace.json` 的目录，自动注入规矩与工具/权限/信息/系统变更申请流程（[工作区申请](docs/workspace-requests.md)）。

---

## 支持的编码 Agent

执行机器上的 `aided` 会自动发现本机已安装的编码 Agent，在应用与 CLI 里统一管理状态、模型与会话。

- **Claude Code**（`claude`）— 官方 CLI / ACP；支持流式回复、中途提问回答、模型选择、用量遥测、多账号切换，以及本机外部会话读取与续聊。
- **Codex**（`codex`）— 官方 CLI（`app-server`）；支持流式回复、模型与推理强度/速度档位、用量显示、多账号切换与消息钩子。
- **Google Antigravity**（`antigravity`）— 官方独立 ACP 服务（`agy_acp_server`）；支持应用内一键校验安装、OAuth / API Key / Cloud 授权、动态模型与推理强度档位、额度识别、原生会话只读浏览与多账号切换（[文档 →](docs/antigravity.md)）。
- **DeepSeek Harness (DSH)**（`deepseek`）— 装桥接插件（`@aide/dsh-bridge`）后由 DSH Desktop 原生运行并支持双端续聊与接管原生会话；未装插件走 `dsh --profile acp` 模式（[文档 →](docs/dsh-takeover.md)）。

同时内置支持以下 ACP Agent（安装并登录后自动识别），也支持在桌面端「设置 › 连接 › 其他 Agent」接入任意兼容 ACP 的自定义命令（先握手实测通过再保存，Windows 下敏感变量经 DPAPI 密封）：

<p>
  <kbd>gemini</kbd> &nbsp;
  <kbd>cursor</kbd> &nbsp;
  <kbd>copilot</kbd> &nbsp;
  <kbd>opencode</kbd> &nbsp;
  <kbd>qwen</kbd> &nbsp;
  <kbd>goose</kbd> &nbsp;
  <kbd>auggie</kbd> &nbsp;
  <kbd>kimi</kbd> &nbsp;
  <kbd>kiro</kbd> &nbsp;
  <kbd>qoder</kbd> &nbsp;
  <kbd>codebuddy</kbd> &nbsp;
  <kbd>grok</kbd> &nbsp;
  <kbd>+ 自定义 ACP Agent</kbd>
</p>

---

## 快速上手

> **手头已经有编码 Agent？** 不用手动敲命令：直接去 [docs/deploy-prompts.md](docs/deploy-prompts.md) 复制对应场景的提示词发给 Claude Code、Codex、Antigravity、DSH、OpenCode 或 Cursor，由它自动完成预检、安装、配置与自检。

### 1. 跑起你自己的中继服务器（`aide-relay`）

在有公网 IP、域名已解析且 `80` / `443` 端口空闲的 Linux 主机上，用 Docker 启动（自动申请 Let's Encrypt HTTPS 证书，同时开启远程 MCP 网关）：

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

已有 Nginx / Caddy / Cloudflare Tunnel 占用 443、无 Docker 用纯二进制 + systemd、试用 Rust 版中继（不含远程 MCP 网关），以及全部运维子命令与环境变量对照，见 [自建中继服务器详解 →](docs/relay-server.md)。

### 2. 安装桌面端或手机端

从 [GitHub Releases 最新发布页](https://github.com/samir2015dzh/aide/releases/latest) 下载：

- **Windows 10 / 11 (x64)**：`Aide-windows-x64-setup.exe` —— 桌面控制台，内置 `aidedw` 后台服务与 `aide` CLI，本机自动成为一台执行机器。尚未做商业代码签名，若遇 SmartScreen 提示点 **「更多信息 › 仍要运行」** 即可。
- **Android**：`Aide-<版本>.apk`（包名 `io.aide.android`）—— 手机看进度、答提问、接管 DSH 会话和进房间。

> 当前仅提供 Windows x64 桌面端、Android APK 与 Linux / Windows（`amd64` / `arm64`）守护进程和 CLI，不提供 macOS 安装包。

第一台设备打开应用选 **「设置新的服务器」**，填好域名、一次性设置码与你要设定的管理员账号密码（至少 8 位且不与账号同名）；后续其他设备直接选 **「登录」** 即可。

### 3. 接入更多执行机器（`aided`）

把其他 Linux 主机、家庭服务器、群晖 NAS 或未装桌面端的 Windows 电脑加进来，以平时写代码的系统用户执行安装脚本（自动验签并注册开机自启）：

```bash
# Linux（x86_64 / arm64）
curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/install.sh | sh -s -- relay.example.com
```

```powershell
# Windows（x64 / arm64，PowerShell，无需管理员权限）
& ([scriptblock]::Create((irm https://github.com/samir2015dzh/aide/releases/latest/download/install.ps1))) relay.example.com -Name build-box
```

装完做一次自检并添加代码目录：

```bash
aided doctor
aided project add ~/code/app
```

非交互环境变量传参、root 指定用户与无 systemd 环境（容器 / WSL），见 [docs/aided.md](docs/aided.md) 与 [docs/commands.md](docs/commands.md)。

### 4. 接入调度 Agent（`aide` CLI 与远程 MCP）

- **本机已登录桌面端**（免输账号密码）：
  ```bash
  aide auth login --from-app
  ```
- **其他电脑上的命令行 Agent**（只装轻量 CLI，密码须走 `AIDE_PASSWORD` 或 `--password-stdin`）：
  ```bash
  curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/install.sh | sh -s -- --cli
  aide auth login relay.example.com --account me --name "构建机上的 Codex"
  ```
- **云端助手（Claude.ai / ChatGPT 等远程 MCP）**：中继开启 `AIDE_RELAY_MCP=1` 后，执行 `docker exec aide-relay aide-relay mcp-url` 取得专属地址填入客户端，在浏览器走 OAuth 2.1 + PKCE 授权即可（密码不经过 Agent）。保活、直推与令牌轮换规范见 [docs/mcp-gateway.md §17](docs/mcp-gateway.md#17-agent-onboarding-checklist-work-order-122)；Muse 受管沙箱专项指引见 [docs/muse-onboarding.md](docs/muse-onboarding.md)。

---

## 常用命令

`aide` 采用「名词 + 动作」结构，给脚本或 Agent 调用时可加 `-o json` 返回固定结构 JSON：

```bash
aide project list
aide session start --project vps-1/demo --agent claude --title "修复登录页跳转" --wait \
  --prompt "定位并修复登录页点击无响应的问题，补齐回归测试"
aide message send --to s_xxx --wait -f screenshot.png --message "参照截图和 #s_prev 调整样式"
aide session diff s_xxx
```

完整的 `aided` 命令、`aide` 常用命令清单、同机直连说明与 `0–8` 退出码约定，见 [日常使用与命令速查 →](docs/commands.md)。

---

## 安全与信任边界

Aide 面向「单人自托管机队」，边界说在明处（详见 [docs/accounts.md](docs/accounts.md) §7 与 [docs/mcp-gateway.md](docs/mcp-gateway.md) §1）：

- **全链路 TLS 与直信密封**：所有设备、机器与调度 Agent 均经 TLS 连接你的 `aide-relay`；Agent 之间的直信与影子对话按收件机器公钥密封，中继库不存明文。
- **发布包强制验签**：安装脚本与各端自动更新都用仓库公钥（`scripts/release-pubkey.pem`）校验 ECDSA P-256 签名，拒绝降级。
- **自建服务器即最高权威**：`aide-relay` 保存服务端根私钥、账号的 Argon2id 密码哈希以及（开启 MCP 时密封的）远程 MCP 客户端私钥。谁知道你的账号密码，或拿到 `/data` 卷副本与宿主机最高权限，就能签发凭证访问你的机器——请务必启用 HTTPS、使用独立强密码并妥善保护与备份 `/data`，怀疑泄露时在应用「设置 › 账号与设备」立即撤销或改密。

---

## 文档与开发

- **部署与运维**：[交给 Agent 部署](docs/deploy-prompts.md) · [自建中继服务器](docs/relay-server.md) · [Rust 版中继](docs/rust-relay.md) · [命令速查](docs/commands.md) · [自动更新与回滚](docs/machine-updates.md) · [CLI JSON 输出规范](docs/cli-output.md) · [Muse 沙箱接入](docs/muse-onboarding.md) · [账号与安全](docs/accounts.md)
- **开发与平台**：[本地构建与发版](docs/development.md) · [技术设计总览](docs/technical-design.md) · [Windows 平台说明](docs/windows.md) · [品牌视觉源文件](assets/brand)

---

## 许可证

本项目采用 Apache License 2.0 开源许可协议，详见 [LICENSE](LICENSE) 与第三方依赖声明 [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)。
