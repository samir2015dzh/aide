# Muse 受管沙箱环境接入说明

> 返回 [README](../README.md) · 通用六步接入标准见 [mcp-gateway.md §17](mcp-gateway.md#17-agent-onboarding-checklist-work-order-122) · 英文协议细则见 [mcp-gateway.md §17.1](mcp-gateway.md#171-muse-specific-onboarding-guide-work-order-282)

**Muse** 运行在受管沙箱中，存在四项环境硬约束（密码只进保险库、多进程共享令牌存档、无入站 webhook 只能经长会话收直推、沙箱出口代理剥离 WebSocket 升级头）。Muse 按下列四条单独落地：

## 1. 密码不经 Agent 之手（走浏览器 OAuth 2.1 + PKCE，Agent 只经手授权码）

- CLI 密码登录（`aide auth login` 传 `$AIDE_PASSWORD` 或 `--password-stdin`）对 Muse **走不通**——所有者密码只许进保险库或所有者本机浏览器，Agent 进程拿不到明文密码。
- **完整授权步骤**（针对中继 MCP 地址 `MCP_URL = https://relay.example.com/mcp/<key>`，可由 `aide-relay mcp-url` 或桌面端「设置 › 连接 › 助手」获取）：
  1. **端点发现**：请求 `GET https://relay.example.com/.well-known/oauth-authorization-server`（或对 `MCP_URL` 发无认证请求从 `401` 的 `WWW-Authenticate` 获取 `resource_metadata`），取得 `issuer`、`authorization_endpoint`（`/oauth/authorize`）、`token_endpoint`（`/oauth/token`）与 `registration_endpoint`（`/oauth/register`）。
  2. **获取公开客户端 `client_id`（不带 `client_secret`）**：使用公开 CIMD 元数据 URL，或调用 DCR（`POST <issuer>/oauth/register`，JSON 请求体填 `client_name: "Muse"`、`redirect_uris: ["http://127.0.0.1/callback"]` 或可用的 `https://` 回调、`token_endpoint_auth_method: "none"`、`grant_types: ["authorization_code", "refresh_token"]`、`response_types: ["code"]`）。持久化复用返回的 `client_id`（`dcr_…`，单 IP 每小时限注册 10 次）。
  3. **生成 PKCE（`S256`）与 `state` 并拼接授权链接**：生成 43–128 位随机 `code_verifier`，计算 `code_challenge = BASE64URL_NOPAD(SHA256(code_verifier))`，生成随机 `state`，构造链接（`resource` 必须与 `MCP_URL` 逐字一致，含 `/<key>`）：
     `<authorization_endpoint>?response_type=code&client_id=<client_id>&redirect_uri=http%3A%2F%2F127.0.0.1%2Fcallback&state=<state>&code_challenge=<code_challenge>&code_challenge_method=S256&resource=<URL编码后的MCP_URL>`
  4. **由所有者在浏览器完成登录并仅回传授权码**：把授权链接发给所有者；所有者在**同一个浏览器**打开（授权请求受 30 分钟有效的 `__Host-aide_mcp_authz` Cookie 绑定），在 `/oauth/consent` 页面直接由保险库填入 Aide 账号与密码并点「连接」（中继当场签发授权，无需二台设备批准）。页面 `302` 跳转到 `<redirect_uri>?code=<code>&state=<state>&iss=<issuer>`；沙箱无可达回环回调时（或反代改写回调域名时，见 [mcp-gateway.md §13](mcp-gateway.md)），所有者从浏览器地址栏复制回调 URL（或 `code` 与 `state`）发回给 Muse，**密码全程不经过 Agent**。授权码有效期 **10 分钟**（便于手机/桌面手动复制）。
  5. **一次性换票并原子落盘**：校验 `state` 一致后，向 `POST <token_endpoint>`（`application/x-www-form-urlencoded`，严禁附带 `client_secret`）提交 `grant_type=authorization_code`、`client_id`、`code`、第 3 步原样 `redirect_uri`、`code_verifier`、`resource`（同一 `code` **只能用一次**，重放会直接吊销其签发的整族令牌）。按 `expires_at = issued_at + expires_in`（默认 `expires_in=3600`，1 小时）计算到期时间，以 `0600` 权限原子写入令牌存档文件。

## 2. 令牌存档只许一个刷新者（加锁 → 回读最新存档 → 已轮换则收养新票不重放）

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

## 3. 推送消费在 Muse 这侧的组件落法（保活会话 ／ 唤醒路径 ／ 兜底轮询）

**核心口径**：只保活、不听推送，不算接通。Muse 位于沙箱内、无法给中继暴露入站 HTTPS webhook，首选 **MCP `2026-07-28+` 事件直推（`subscriptions/listen`）**，在 Muse 侧拆为三个解耦组件：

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

**关键落点**：
- **保活会话**：协商 MCP `2026-07-28` 及以上版本；连上后先调 `aide_status`（多身份共享连接时传 `as`）取 `messages.push.uri`（`aide://inbox/<client_id>` 或 `aide://inbox/<client_id>?as=<name>`），再发起 `subscriptions/listen`。信箱新消息与 Muse 派发会话的回合结束／提问／失败都会在秒级推来 `notifications/resources/updated`（仅含计数与取信提示，不含正文）；断线或换票重开订阅时，中继会立刻推送当前积压数量。每 ≤ 5 分钟（建议 3–4 分钟）发一次 MCP `ping` 维持 10 分钟在线窗口。
- **唤醒路径**：收到推送后异步唤醒 Muse 处理回合（中继已按 ≥2 秒合并突发推送，Muse 侧可再做本地防重），拉取 `message_list`、回复并 `message_ack`。遵循双开关原则：调低或关闭兜底轮询调度，绝不得连带停掉唤醒路径触发的处理任务。
- **兜底轮询**：独立 5–15 分钟定时器调 `message_list` 补漏，仅作兜底。
- **验收判据**：所有者从 Aide App 发一条真实消息（不经其他通道提醒）→ `[1]` 秒级收到 `notifications/resources/updated` → `[2]` 唤醒 Muse → 回复并 `message_ack`（`message_status: handled`），方算接通；「显示在线」、`taken`、`202` 均不算。

## 4. 沙箱出口代理会掐 WebSocket 升级头——实时连接经隧道绕行要点

- **根因**：Muse 沙箱默认出口代理（`HTTP_PROXY` / `HTTPS_PROXY`）会剥离或拒绝 HTTP/1.1 `Upgrade: websocket` / `Connection: upgrade` 请求头（导致直连 `wss://relay.example.com/v1/connect`、`Sec-WebSocket-Protocol: aide.v1` 等 WebSocket 握手无法返回 `101 Switching Protocols`），同时 L7 出口代理还可能缓冲或提前切断长生命周期流式响应（影响 `subscriptions/listen` 实时直推）。
- **绕行落地要点**：
  1. **建立四层 TCP / SOCKS5 隧道绕开 L7 出口代理**：通过 SSH 动态转发（`ssh -N -D 127.0.0.1:<socks_port> …`）、SSH 本地端口转发（`ssh -N -L 127.0.0.1:<local_port>:relay.example.com:443 …`）或 WireGuard / tailnet 路由，让客户端与中继之间的 TLS、WebSocket Upgrade 握手及 MCP 推送长流端到端直达，不经过沙箱 L7 HTTP 代理改写或缓冲。
  2. **显式覆盖沙箱代理环境变量**：保活会话进程（及经 WebSocket 连中继的 CLI/客户端）**不得**继承沙箱注入的 `HTTP_PROXY` / `HTTPS_PROXY`——须在该进程环境中清空 `HTTP_PROXY`/`HTTPS_PROXY`，显式指向本地隧道（例如 `ALL_PROXY=socks5h://127.0.0.1:<socks_port>`，或由自定义 Transport 直连本地转发端口 `127.0.0.1:<local_port>`）。
  3. **保住远程 DNS、TLS SNI 与 `Host` 头（严禁跳过证书校验）**：走 SOCKS5 时用 `socks5h://` 在隧道出口解析域名；走本地端口转发（`127.0.0.1:<local_port>` → `relay.example.com:443`）时，TLS `ServerName`（SNI）与 HTTP `Host` 仍必须填真实中继域名 `relay.example.com`，确保证书校验与反代路由正常，严禁开启 insecure 跳过校验。
  4. **隧道保活与重连联动**：开启隧道心跳与自动拉起（如 SSH `ServerAliveInterval=30`、`ServerAliveCountMax=3`、`ExitOnForwardFailure=yes` 配合守护循环），防止 NAT/防火墙空闲静默断流；隧道重建后，保活会话须感知断流、经恢复后的隧道重新建连并重开 `subscriptions/listen`（中继会立即重推积压未读数），待会话与订阅均成功后才重置退避计时。
  5. **双端验证**：沙箱侧确认经隧道对 `wss://relay.example.com/v1/connect`（带 `Sec-WebSocket-Protocol: aide.v1`）可完成 `101 Switching Protocols` 握手，且 MCP `subscriptions/listen` 能在秒级流式吐出 `notifications/resources/updated`（无缓冲积压）；中继侧若位于 Nginx/Caddy 反代之后，同样须放行 `Upgrade`/`Connection: upgrade`、关闭响应缓冲（`proxy_buffering off`）并调大长连接超时。
