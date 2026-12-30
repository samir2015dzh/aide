<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logo-dark.svg">
    <img src="docs/assets/logo-light.svg" alt="Aide" height="44">
  </picture>
</p>

<h2 align="center">你的 Agent 的副官</h2>

<p align="center">
  用你自己的电脑、自己的编码 Agent，在桌面、手机或另一个助手里派活、看进展、批代码。<br>
  开源，完全自托管——没有官方服务器，一切跑在你自己的中继和机器上。
</p>

<h3 align="center">
  <a href="https://github.com/samir2015dzh/aide/releases/latest"><ins>下载最新版本</ins></a> &nbsp;·&nbsp;
  <a href="#几分钟跑起来"><ins>快速开始 →</ins></a>
</h3>

<p align="center">
  <sub>
    <a href="README.en.md">English</a> ·
    <a href="docs/deploy-prompts.md">交给 Agent 自动部署</a> ·
    <a href="docs/commands.md">命令速查</a> ·
    <a href="docs/aide-rename.md">从 Hermesh 迁移</a>
  </sub>
</p>

---

## 它能替你做什么

### 离开电脑，也能盯着干活、随时插手

在 Windows 桌面端或 Android 手机上，实时看每台机器上编码 Agent 的流式输出、上下文余量和生成速度。Agent 做到一半停下来问你问题时，手机上点一下就能回答，不在桌前进度也不会卡住。

[桌面端 →](docs/desktop-app.md) · [Android 端 →](docs/android-app.md)

### 让你的助手去指挥其他电脑上的编码 Agent

给命令行里的个人 Agent 装上 `aide`，或者打开中继自带的远程 MCP 网关接上 Claude.ai、ChatGPT。之后你只管和习惯的助手说话——它自己查项目、往指定机器派编码任务、等结果、收通知；就算它离线，中继也会把通知暂存最多 30 天，上线或 Webhook 唤醒后接着处理。

[CLI 参考 →](docs/cli.md) · [远程 MCP 网关 →](docs/mcp-gateway.md) · [Agent 信箱 →](docs/agent-messages.md)

### 每个会话独立分支，放心试、随时退

Git 仓库默认走 Worktree 隔离：每个会话自动切出独立分支，每轮结束留一份快照，多条任务并行互不打架。想试另一种实现就从任意轮次分叉，改歪了直接回滚；每个会话还会分到 10 个互不冲突的本地端口，同时跑好几个开发服务也不会撞车。非 Git 目录或想直接改当前目录，切到 `--in-place` 原地模式就行。

[执行机器 `aided` →](docs/aided.md)

### 像做 Code Review 一样逐行批注代码

桌面端会话里自带「改动」视图，可以直接在新增、删除或上下文行上留多条批注。写完点一下「发给 agent」，系统会按文件和行号打包成一条清晰指令发回去改；代码更新后行号自动跟着重定位。

[逐行批注 →](docs/diff-notes.md)

### PR 检查挂了，一键交回 Agent 修

执行机器直接复用你本机已登录的 `gh` CLI，Aide 不存也不转发你的 GitHub Token。在会话里就能看当前分支的 PR 状态、红掉的 Actions 检查和评审评论——失败检查一键交给 Agent 修，挑几条意见直接丢给它改，还没开 PR 也能一键推分支让它起草。

[GitHub PR 联动 →](docs/pull-requests.md)

### 把多个 Agent 拉进同一个房间讨论

遇到拿不准的方案，可以把跨机器的编码 Agent 和个人 Agent 拉进同一个房间（最多 12 位成员）。你可以手动 `@` 点名，也可以开圆桌模式让它们自动接力讨论，超时自动跳过、到轮次收口出结论。

[多 Agent 房间 →](docs/rooms.md)

**还有这些开箱即用的能力：**

- **[定时任务](docs/automations.md)**：按机器本地时区定时唤起编码 Agent（每小时、每天、工作日或每周）；新建默认关闭，先试跑一次满意再打开。
- **[同 Agent 多账号切换](docs/agent-accounts.md)**：给 Claude Code、Codex、Antigravity 配多个独立账号槽位，目录和额度分开算，不用反复登出。
- **[原生会话读取与接管](docs/dsh-takeover.md)**：直接浏览本机 Claude Code、Antigravity 和 DeepSeek Harness 原生会话；装上桥接插件后，能在桌面和手机上直接接管 DSH 原生会话。
- **免预配直接开工**：不用先登记项目，运行 `aide session start --repo owner/repo`，机器直接用自己的 Git 凭据克隆到隔离分支开干。
- **跨会话引用与提示词宏**：消息里写 `#s_xxx` 自动带上那个会话的摘要和改动；写 `!plan` 只出方案不改文件、`!implement` 按方案落地。
- **[会话复盘](docs/session-insights.md)与[工作量统计](docs/work-stats.md)**：按轮看耗时、重试、工具调用和 Token 消耗，顺手统计最近干了多少活。
- **[目录围栏与整机配置](docs/machine-ops.md)**：划定允许 Agent 触碰和执行远程命令的根目录边界，把整机配置导出为一份 YAML；带 `_workspace.json` 的目录还支持[受管工作区申请通道](docs/workspace-requests.md)。

---

## 支持哪些编码 Agent

机器上的 `aided` 会自动发现你已经装好的编码 Agent，统一接管状态、模型选择和会话记录：

- **Claude Code**（`claude`）— 流式回复、中途提问回答、模型切换、套餐用量实时看、多账号切换、外部会话读取与续聊。
- **Codex**（`codex`）— 流式回复、模型与推理强度/速度档位、用量显示、多账号切换与消息钩子。
- **Google Antigravity**（`antigravity`）— 应用内一键校验安装官方 ACP 服务、支持多种登录方式、动态模型与推理强度档位、额度识别、原生会话浏览与多账号切换（[详情 →](docs/antigravity.md)）。
- **DeepSeek Harness (DSH)**（`deepseek`）— 装桥接插件后由 DSH Desktop 原生运行，双端同步续聊并可接管原生会话；未装插件自动走 ACP 模式（[详情 →](docs/dsh-takeover.md)）。

同时内置支持以下 12 个 ACP Agent（装好并登录后自动识别），也可以在桌面端「设置 › 连接 › 其他 Agent」接入任意兼容 ACP 的自定义命令：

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

## 它是怎么跑起来的

整套系统只有三块，全部跑在你自己手里：

1. **一台自建中继（`aide-relay`）**：跑在你自己的 Linux VPS 上，保管你的账号和密钥，负责连接转发、离线收件箱和可选的远程 MCP 网关。
2. **一到多台执行机器（`aided`）**：跑在你的开发机、家用电脑或服务器上（Linux / Windows），负责管项目目录、切 Worktree 分支、驱动本机编码 Agent。
3. **控制端与调度方**：你在 Windows 桌面端、Android 手机，或者任何接了 `aide` CLI / 远程 MCP 的助手里发号施令。

---

## 几分钟跑起来

> **不想自己敲命令？** 如果你手头已经有 Claude Code、Codex、Antigravity、DSH、OpenCode 或 Cursor，直接打开 [交给 Agent 自动部署](docs/deploy-prompts.md)，复制对应场景的提示词发给它，预检、安装、配置和自检一次搞定。

### 1. 起一台自己的中继（`aide-relay`）

找一台有公网 IP、域名已解析、`80` / `443` 空闲的 Linux 主机，用 Docker 拉起（自动申请 Let's Encrypt 证书并开启远程 MCP 网关）：

```bash
docker run -d --name aide-relay --restart unless-stopped \
  -p 80:80 -p 443:443 \
  -v aide-relay:/data \
  -e AIDE_RELAY_DOMAIN=relay.example.com \
  -e AIDE_RELAY_MCP=1 \
  ghcr.io/samir2015dzh/aide-relay

# 查看一次性初始化设置码（默认 1 小时有效）
docker logs aide-relay
```

已有 Nginx / Caddy / Cloudflare Tunnel 占了 443、不用 Docker 想跑纯二进制 + systemd，或想试用 Rust 版中继（不含 MCP 网关），看 [自建中继服务器详解 →](docs/relay-server.md)。

### 2. 装上桌面端或手机端

去 [最新发布页](https://github.com/samir2015dzh/aide/releases/latest) 下载：

- **Windows 10 / 11 (x64)**：`Aide-windows-x64-setup.exe`（内置 `aidedw` 后台服务和 `aide` CLI，装完本机就是一台执行机器；暂未做商业代码签名，遇 SmartScreen 点「更多信息 › 仍要运行」即可）
- **Android**：`Aide-<版本>.apk`（包名 `io.aide.android`）

> 目前只发 Windows x64 桌面端、Android APK，以及 Linux / Windows（`amd64` / `arm64`）的守护进程和 CLI，暂无 macOS 客户端。

第一台设备选 **「设置新的服务器」**，填入域名、一次性设置码和你自己定的账号密码；之后在其他设备上直接 **「登录」** 就行。

### 3. 把更多电脑加进来跑代码（`aided`）

在 Linux 开发机、家庭服务器、群晖 NAS 或未装桌面端的 Windows 电脑上，以平时写代码的系统用户运行安装脚本：

```bash
# Linux (x86_64 / arm64)
curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/install.sh | sh -s -- relay.example.com
```

```powershell
# Windows (x64 / arm64，PowerShell，无需管理员权限)
& ([scriptblock]::Create((irm https://github.com/samir2015dzh/aide/releases/latest/download/install.ps1))) relay.example.com -Name build-box
```

装完体检一下，把要开放的代码目录登记进去：

```bash
aided doctor
aided project add ~/code/app
```

### 4. 让你的个人助手接入（`aide` CLI / 远程 MCP）

- **和桌面端在同一台电脑**：直接 `aide auth login --from-app`，免输密码。
- **其他机器上的命令行 Agent**：只装轻量 CLI 并登录（密码经 `AIDE_PASSWORD` 或 `--password-stdin` 传入）：
  ```bash
  curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/install.sh | sh -s -- --cli
  aide auth login relay.example.com --account me --name "构建机上的 Codex"
  ```
- **Claude.ai / ChatGPT 等云端助手**：中继开启 `AIDE_RELAY_MCP=1` 后，运行 `docker exec aide-relay aide-relay mcp-url` 拿专属地址填进客户端，在浏览器走 OAuth 2.1 + PKCE 授权即可，密码不经过 Agent（接入保活与推送规范见 [MCP 网关 §17](docs/mcp-gateway.md#17-agent-onboarding-checklist-work-order-122)，Muse 受管沙箱见 [Muse 接入说明](docs/muse-onboarding.md)）。

装好后，日常派活基本就是这几条命令（加 `-o json` 可直接给脚本或 Agent 消费，完整速查与退出码见 [命令速查 →](docs/commands.md)）：

```bash
aide project list
aide session start --project vps-1/demo --agent claude --title "修复登录页跳转" --wait \
  --prompt "定位并修复登录页点击无响应的问题，补齐回归测试"
aide message send --to s_xxx --wait -f screenshot.png --message "参照截图和 #s_prev 调整样式"
aide session diff s_xxx
```

---

## 安全边界，把话说透

Aide 是给单人自托管机队设计的，有哪些保障、边界在哪，直接讲清楚：

- **全链路 TLS，直信端到端密封**：所有客户端、机器和助手都经 TLS 连到你自己的中继；Agent 之间的直信与影子对话按收件机器公钥密封，中继数据库里不存明文。
- **安装包与更新强制验签**：安装脚本、桌面端、Android 和机器守护进程的更新都会用仓库公钥（`scripts/release-pubkey.pem`）校验 ECDSA P-256 签名，拒绝降级。
- **中继服务器就是你的最高权限**：`aide-relay` 保管着服务端根私钥、账号的 Argon2id 密码哈希和（开启 MCP 时的）远程客户端私钥。谁拿到你的账号密码、`/data` 数据卷或宿主机 root，就能签发凭证访问你的机器——务必用 HTTPS、设独立强密码、保护并备份 `/data`；设备丢了，去应用「设置 › 账号与设备」立刻撤销或改密。

详细设计见 [账号与安全边界](docs/accounts.md) 和 [远程 MCP 网关](docs/mcp-gateway.md)。

---

## 更多文档与开发

- **部署与运维**：[交给 Agent 自动部署](docs/deploy-prompts.md) · [自建中继详解](docs/relay-server.md) · [Rust 版中继（试用）](docs/rust-relay.md) · [命令速查](docs/commands.md) · [自动更新与回滚](docs/machine-updates.md) · [CLI 输出规范](docs/cli-output.md) · [从 Hermesh 迁移](docs/aide-rename.md)
- **源码与平台**：[本地构建与发版](docs/development.md) · [技术设计总览](docs/technical-design.md) · [Windows 平台说明](docs/windows.md) · [品牌视觉源文件](assets/brand)

> 图标叫**「副官星」**：中间的实点是你，外圈是你的轨道，缺口里那颗小星是你的副官——绕着你转，随时替你传令。

## 许可证

采用 Apache License 2.0 开源协议，见 [LICENSE](LICENSE) 与 [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)。
