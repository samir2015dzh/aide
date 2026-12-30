# 日常使用与命令速查

> 返回 [README](../README.md) · 相关参考：[机器守护进程 `aided`](aided.md) · [调度命令行 `aide`](cli.md) · [CLI 输出规范](cli-output.md)

## 机器守护进程 `aided` 常用命令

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

---

## 调度命令行 `aide` 常用命令

`aide` 采用「名词 + 动作」结构，人类终端下根据系统语言自动显示中文或英文（可用 `--lang zh-CN|en|auto` 或 `$AIDE_LANG` 覆盖）；供 Agent 或脚本调用时加上 `-o json`（或 `AIDE_OUTPUT=json`），标准输出始终返回结构固定的单文档 JSON（[cli-output.md](cli-output.md)）：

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

**本机 Claude Code / Codex 收件箱钩子**：执行 `aide message hook claude --install`（或 `codex`），即可在对话轮次开始、工具边界或空闲时自动收到它派发出去的会话通知与同伴回复。

> **同机直连加速**：当 `aide` CLI 与目标执行机器位于同一台电脑时，流量直接走本机安全通道，不绕行公网中继；即便中继暂时断网，本机任务依然照常可用。

---

## `aide` 退出码约定

便于外层 Agent 或脚本精确分支处理：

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
