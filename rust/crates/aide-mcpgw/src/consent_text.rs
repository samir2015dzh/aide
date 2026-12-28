//! The consent page's words (`consent.go`'s enText, zhText and zhErrors) and
//! its head, generated from the Go source; the pages are checked against
//! the Go gateway's (aide-relay's tests/mcpgw.rs).
// (Generated; do not edit by hand.)

pub(crate) const EN_TEXT: &[(&str, &str)] = &[
    ("title", "Connect %s to Aide"),
    ("verified", "Verified app"),
    ("unverified", "Aide could not verify this app. Connect only if you just started this from %s."),
    ("returns", "It will return to %s."),
    (
        "loopback",
        "This app returns to a program on your computer. Any program there could claim to be this app: connect only if you just started this yourself.",
    ),
    ("server", "Server"),
    ("login", "Log in with your Aide account to connect it. Once connected, it can:"),
    ("can1", "See your machines, projects and tasks."),
    (
        "can2",
        "Start Claude Code or Codex tasks and talk to them. Those agents run with full permissions in your projects.",
    ),
    (
        "custodian",
        "%s holds this connection's key: it can act as the app, and sees the tasks the app reaches. Disconnect it in Aide at any time.",
    ),
    ("account", "Account"),
    ("password", "Password"),
    ("wrong", "Wrong account or password."),
    ("locked", "Too many tries. Wait a few minutes, then try again."),
    ("off", "Logging in is turned off for this account. Turn it on in Aide › Settings › Account."),
    ("connect", "Connect"),
    ("cancel", "Cancel"),
    ("connected", "Connected"),
    (
        "connectedBody",
        "%s is authorized for Aide. Finish both onboarding pieces before calling setup done (keepalive alone without listening for pushes does not count as connected): (1) Keepalive & token discipline — keep one MCP session open and send a request at least every 5 minutes (an MCP ping or any tool call; each keeps you online for 10 minutes); your access token lasts 1 hour (expires_in=3600) and refresh tokens rotate on every use: once less than 5 minutes are left before expires_at, refresh it and reopen the session (and push subscription) with the new one; allow only one refresher per token store (if processes share a store, acquire an exclusive lock and re-read the latest stored token before refreshing so a rotation race never revokes the whole token family); reset your reconnect backoff when a connection succeeds; (2) Inbox watching & push listening — declare and wire your wake mechanism, the first your platform can do: first choice, a webhook doorbell via message_wake for any platform with a reachable HTTPS endpoint (a webhook-woken routine, or a daemon/gateway with a server of its own: woken within seconds, no empty polling), or equally, for an MCP client that keeps its connection open and speaks MCP 2026-07-28 or later, subscribing to your own inbox (aide_status gives messages.push.uri via subscriptions/listen) to be pushed notifications/resources/updated within seconds for incoming messages and session turn completions, keeping polling only as a 5–15 minute fallback; else internal cron polling message_list; last resort, an external poll hook calling message_list on unseen ids — and call message_ack (held=true for owner-held items). Turning polling off must not turn handling off: a job your doorbell runs stays enabled, with only its schedule off. Done = your owner sends a real message from the Aide app and you are woken within seconds, pick it up, reply and message_ack it without reminders elsewhere; showing online, a taken status or a 202 from your endpoint don't count. Check this way again after changing any keepalive, wake or schedule setting (or push subscription).",
    ),
    ("continue", "Continue to %s"),
    ("ended", "This connection has ended"),
    ("errorTitle", "Can't connect"),
];

pub(crate) const ZH_TEXT: &[(&str, &str)] = &[
    ("title", "将 %s 连接到 Aide"),
    ("verified", "已验证的应用"),
    ("unverified", "Aide 无法验证这个应用。只有在你刚刚从 %s 发起连接时才继续。"),
    ("returns", "完成后将返回 %s。"),
    ("loopback", "这个应用会返回到你电脑上的某个程序，那里的任何程序都可能冒充它：只有在你刚刚亲自发起时才继续。"),
    ("server", "服务器"),
    ("login", "用你的 Aide 账号登录即可连接。连接后，它可以："),
    ("can1", "查看你的机器、项目和任务。"),
    ("can2", "启动 Claude Code 或 Codex 任务并与之对话。这些 agent 会在你的项目里以完全权限运行。"),
    ("custodian", "%s 保管这个连接的密钥：它可以代表该应用操作，并能看到该应用触及的任务。随时可以在 Aide 里断开它。"),
    ("account", "账号"),
    ("password", "密码"),
    ("wrong", "账号或密码不对。"),
    ("locked", "尝试次数太多，请等几分钟再试。"),
    ("off", "这个账号的登录已关闭。请在 Aide › 设置 › 账号 里打开。"),
    ("connect", "连接"),
    ("cancel", "取消"),
    ("connected", "已连接"),
    (
        "connectedBody",
        "%s 已获授权，但还需补齐「保活 + 推送与信箱盯守」才算接入完成（只保活、不听推送，不算接通）：①保活与令牌纪律——保持一条 MCP 会话常开，至少每 5 分钟发一次请求（MCP ping 或任意工具调用都算，每次让你在线 10 分钟）；访问令牌 1 小时有效（expires_in=3600）、refresh 令牌为轮换制：须按 expires_at 提前轮换，剩余不足 5 分钟即用 refresh token 换新令牌并用新令牌重开会话与推送订阅，不许等到期被掐断；同一份令牌存档只许一个刷新者，多进程共用必须加锁且刷新前回读最新存档，防止轮换竞态导致整族令牌被吊销；重连退避在连接成功时重置；②信箱盯守与推送监听——按平台能做到的最高一级落实并当场声明唤醒方式（首选 webhook 门铃：凡有 Aide 中继能访问到的 HTTPS 端点（公网，或在所有者的 tailnet 上）的平台——webhook 例程，或自带服务的常驻进程型——都用 message_wake 登记，秒级唤醒、没有空轮询；同为首选：MCP 客户端保持长连接且支持 MCP 2026-07-28 及以上的，在长会话上通过 subscriptions/listen 订阅自己的信箱（aide_status 给出 messages.push.uri），消息进信箱或会话回合结束时秒级直推 notifications/resources/updated 唤醒处理，轮询只许作兜底（建议每 5–15 分钟一次 message_list）；次选平台内部定时查 message_list；末选外部轮询 hook 按未见 id 唤醒，只给两样都做不到的会话型），处理完逐条 message_ack（留给所有者用 held=true）。停轮询不得连带停掉消息处理：调度开关与 job 启用是两个开关，门铃触发的 job 保持启用、只关它的调度。验收：从 App 发一条真实消息，无需其他通道提醒即能秒级被唤醒、取走、回复并 message_ack，闭环才算完成；「显示在线」、消息状态 taken、端点回 202 都不算。改过任何保活、推送、唤醒或调度设置后，须再用真实消息验一遍。",
    ),
    ("continue", "继续前往 %s"),
    ("ended", "这个连接已结束"),
    ("errorTitle", "无法连接"),
];

pub(crate) const ZH_ERRORS: &[(&str, &str)] = &[
    ("This page needs the link the app opened.", "这个页面需要从应用打开的链接进入。"),
    ("Open the connection from the app again, in this browser.", "请在这个浏览器里，从应用重新发起连接。"),
    ("This connection request has expired. Connect from the app again.", "这个连接请求已过期，请从应用重新连接。"),
    (
        "This connection request belongs to another account. Connect from the app again.",
        "这个连接请求属于另一个账号，请从应用重新连接。",
    ),
    ("The app could not be identified. Connect from the app again.", "无法识别这个应用，请从应用重新连接。"),
    ("Something went wrong. Connect from the app again.", "出了点问题，请从应用重新连接。"),
    ("This request came from another site.", "这个请求来自其他网站。"),
    ("Sign in again, then connect from the app again.", "请重新登录，然后从应用重新连接。"),
    (
        "You have connected as many apps as Aide allows. Disconnect one in Aide, then connect again.",
        "已连接的应用数量已达上限。请先在 Aide 中断开一个，再重新连接。",
    ),
    ("The app's request is missing client_id or redirect_uri.", "应用的请求缺少 client_id 或 redirect_uri。"),
    (
        "The app is not registered here. Remove the connection in the app and add it again.",
        "这个应用没有在此注册。请在应用里移除这个连接后重新添加。",
    ),
    ("The app asked to return to an address it did not register.", "应用要求返回到一个它没有登记的地址。"),
    ("Something went wrong. Try connecting again.", "出了点问题，请重新连接。"),
    ("Too many new apps from this address. Try again later.", "这个地址来的新应用太多，请稍后再试。"),
];

pub(crate) const PAGE_HEAD: &str = r#"<!doctype html><html lang="{{.Lang}}"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1"><title>Aide</title>
<style>
:root{--ink:#1d1d1f;--muted:#6e6e73;--line:#e5e5ea;--bg:#f5f5f7;--card:#fff;--accent:#2f6fde;--warn:#b25000}
@media (prefers-color-scheme:dark){:root{--ink:#f5f5f7;--muted:#a1a1a6;--line:#38383a;--bg:#000;--card:#1c1c1e;--accent:#5b8ff0;--warn:#ff9f0a}}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--ink);font:15px/1.5 -apple-system,BlinkMacSystemFont,"Inter","PingFang SC",sans-serif}
main{max-width:440px;margin:8vh auto;padding:0 16px}.card{background:var(--card);border:1px solid var(--line);border-radius:14px;padding:28px}
h1{font-size:20px;font-weight:600;margin:0 0 8px}p{margin:8px 0}.muted{color:var(--muted);font-size:13px}.warn{color:var(--warn);font-size:13px}
ul{margin:8px 0 8px 18px;padding:0}li{margin:4px 0}.row{display:flex;gap:8px;margin-top:20px}
button,.btn{flex:1;font:inherit;font-weight:500;padding:9px 14px;border-radius:9px;border:1px solid var(--line);background:var(--card);color:var(--ink);cursor:pointer;text-align:center;text-decoration:none}
.primary{background:var(--accent);border-color:var(--accent);color:#fff}
.kv{display:flex;justify-content:space-between;border-top:1px solid var(--line);padding-top:10px;margin-top:14px;font-size:13px;color:var(--muted)}
label{display:block;margin-top:12px;font-size:13px;color:var(--muted)}input{display:block;width:100%;margin-top:4px;font:inherit;padding:8px 10px;border-radius:8px;border:1px solid var(--line);background:var(--bg);color:var(--ink)}
</style></head><body><main><div class="card">"#;

pub(crate) const PAGE_FOOT: &str = r#"</div></main></body></html>"#;
