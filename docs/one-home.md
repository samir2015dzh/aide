# Said once, one home (工单 #193)

The owner's rule for every screen of the desktop app and the phone:

- One fact is said once per screen. A summary on one page and its detail on another is fine (the machine count in the
  sidebar's foot and on the overview's tile; a grant's detail in Settings › Access and on a personal bot's settings).
- A section or a row with nothing to add is not shown: no heading over a single link, no row that only says when
  something was checked, no empty-state line that is not true.
- Each control has one home; every other place that needs it links there.
- One control has one name everywhere.

## Where things live

| What | Its home | Elsewhere |
| --- | --- | --- |
| A coding agent's default model, effort, speed and mode, its projects (with adding one and which of the machine's projects it may use), pausing it, hiding it | the bot's settings (desktop: the bot page's 设置; phone: the bot's settings page) | Settings › Machines › the agent links there: 「在 <bot> 设置里改」 (desktop), 「设置」 under each agent on the phone's Machines tab |
| Hiding an agent | named 「从列表中隐藏…」 / "Hide from the List…" everywhere | showing a hidden one again stays on the machine's page, the one place it is still listed |
| Checking a machine's agents again | the machine (desktop: the machine page; phone: 「重新检查 Agent」 under the machine's agents) | the Connect guide's 重新检查 checks the same machine |
| An agent's state on the Connect guide | one status line, with when it was checked beside 重新检查 | under it only what the machine's rows add (Claude Desktop beside the command line, DSH's plugin, DSH's models, the sign-in button, how a sign-in from Aide went); the rest is on the machine page (「在机器页查看」) |
| A bot's state | the pill in its settings' head | the 连接 section says only what the state adds (its version, when it was last seen), its sign-in and its plan's usage |

## What changed, page by page

- **Connect guide.** 「开始之前」 lists what must be there whatever the machine says now (Antigravity: its ACP server and
  its owner's Google sign-in, kept apart from the Antigravity app's); 「在 Aide 里」 holds only what comes first (choosing
  the computer when there is more than one, adding a project); 「连接细项」 is gone into 「状态」; 「确认能用」 shows only
  once the agent can be used (or a test run is what would tell).
- **Settings › Machines.** An agent's row has a detail row only when it says more than the state; Claude Code with its
  command line alone has no part row; when it was checked is said once per agent. An agent's page keeps its state, its
  program's path, signing in and its own sessions, and links to its bot's settings for the rest. The first run's agent
  page (Prepare) and a machine only's Settings › This Mac still set the model and the projects: neither has a bot
  settings page to link to.
- **Bot settings.** 能用什么 holds the machine; the projects are one block (list, 添加项目…, 修改能用的范围) with no heading
  over it but its own; a personal bot's 接入凭据 heads the grant's rows directly.
- **Overview.** 正在运行 shows running sessions only (asking and failed ones are under 需要你处理); the 需要你 tile, the
  section's count and the sidebar's 概览 mark count the same list (machine problems, questions, failures, grants about to
  expire); today's tokens are 用量's alone, not on the map's headline.
- **Bot page.** With no conversation of the owner's yet, the line at the top says so once; nothing in the stream repeats
  it, and the list's empty line says there is no conversation (true even when the bot has other work).
- **Session page.** Opened beside the task column, the session's own list on the right (and its toggle and 新会话) is
  not shown: the column is that list. The settings pop-over puts 复盘这个任务, the pull request and an empty or disabled
  checkpoints line as rows under one heading (更多); checkpoints with something to show keep their own section.
- **Phone.** Settings › This phone drops the 连接 row (the card's pill says it) and the 通知 row (the switch's description
  says it); the Home and Machines titles drop the summary their tiles repeat; per-agent 「重新检测」 and the 管理 menu are
  gone from the Machines tab, which links each agent to its bot's settings.
