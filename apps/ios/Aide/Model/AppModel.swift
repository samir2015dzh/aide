import Aidecore
import Foundation
import Network
import SwiftUI

/// The app's state and the core's API (the Android app's AppModel): starts the core in this process, follows the
/// owner's world while the app is in front, and logs in.
@MainActor
final class AppModel: ObservableObject {
    @Published private(set) var world = World()
    /// The core could not start: why, said on the first page.
    @Published private(set) var startFailure: String?
    @Published private(set) var started = false
    /// True only while the app is in front AND the core's loopback listener is running.
    @Published private(set) var active = false
    @Published var pendingWakeCode: String?

    private(set) var api: ConnectClient?
    private var watching: Task<Void, Never>?
    private let path = NWPathMonitor()
    private let coreQueue = DispatchQueue(label: "aide.core")
    private var corePort = 0
    private var coreToken = ""
    private var starting = false
    private var wantActive = true

    /// Starts the core once, with its data in Application Support (excluded from iCloud/iTunes backup so device keys never leave this device).
    func start() {
        guard api == nil && !starting else { return }
        starting = true
        coreQueue.async { [weak self] in
            do {
                var dir = try FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
                    .appendingPathComponent("Aide", isDirectory: true)
                try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
                var values = URLResourceValues()
                values.isExcludedFromBackup = true
                try dir.setResourceValues(values)
                var err: NSError?
                guard let info = AidecoreStart(dir.path, &err) else {
                    throw err ?? ApiError(code: "internal", message: "the core did not start")
                }
                let port = info.port
                let token = info.token
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.starting = false
                    self.corePort = port
                    self.coreToken = token
                    self.api = ConnectClient(port: port, token: token)
                    self.started = true
                    let q = self.coreQueue
                    self.path.pathUpdateHandler = { _ in
                        q.async { AidecorePathChanged() }
                    }
                    self.path.start(queue: DispatchQueue(label: "aide.path"))
                    if self.wantActive {
                        self.active = true
                        self.watch()
                    } else {
                        self.active = false
                        self.coreQueue.async { AidecorePause() }
                    }
                }
            } catch {
                NSLog("aide: core start failed: \(error)")
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.starting = false
                    self.startFailure = t("Aide's core could not start on this phone: reinstall the app, or tell us what happened.",
                                          "Aide 的核心没能在这台手机上启动：请重装应用，或把情况告诉我们。")
                }
            }
        }
    }

    /// The app came to the front: resume the core first, refresh the loopback port if re-bound, then activate views and Watch.
    func resume() {
        wantActive = true
        guard started else { return }
        coreQueue.async { [weak self] in
            AidecoreResume()
            let newPort = AidecorePort()
            Task { @MainActor [weak self] in
                guard let self, self.wantActive else { return }
                if newPort > 0 && newPort != self.corePort {
                    self.watching?.cancel()
                    self.watching = nil
                    self.api?.close()
                    self.corePort = newPort
                    self.api = ConnectClient(port: newPort, token: self.coreToken)
                }
                self.active = true
                self.watch()
            }
        }
    }

    /// The app went to the background: iOS suspends it soon after, so the core stops following the machines.
    func pause() {
        wantActive = false
        active = false
        watching?.cancel()
        watching = nil
        guard started else { return }
        coreQueue.async {
            AidecorePause()
        }
    }

    /// Handles aide:// links (e.g. aide://wake?code=...).
    func openURL(_ url: URL) {
        guard url.scheme?.lowercased() == "aide" else { return }
        if url.host?.lowercased() == "wake",
           let comps = URLComponents(url: url, resolvingAgainstBaseURL: false),
           let code = comps.queryItems?.first(where: { $0.name == "code" })?.value,
           !code.isEmpty {
            pendingWakeCode = code
        }
    }

    /// Follows Watch while the app is in front, starting again a moment after the stream ends.
    private func watch() {
        guard let api, watching == nil else { return }
        watching = Task { [weak self] in
            while !Task.isCancelled {
                do {
                    guard let currentApi = self?.api else { return }
                    let stream: AsyncThrowingStream<WatchResponse, Error> = currentApi.stream("Watch", Empty())
                    for try await r in stream {
                        guard let self else { return }
                        self.world = self.world.apply(r)
                    }
                } catch {
                    NSLog("aide: watch: \(error)")
                }
                try? await Task.sleep(nanoseconds: 2_000_000_000)
            }
        }
    }

    /// Logs this phone in to the owner's server; why not, in the person's words (nil when it worked).
    func logIn(server: String, account: String, password: String, setupCode: String) async -> String? {
        guard let api else { return startFailure }
        let label = UIDevice.current.name
        do {
            if setupCode.isEmpty {
                let _: LogInResponse = try await api.unary("LogIn", LogInRequest(relayUrl: server, account: account, password: password, label: label, platform: "ios"), timeout: 60)
            } else {
                let _: SetupResponse = try await api.unary("Setup", SetupRequest(relayUrl: server, setupCode: setupCode, account: account, password: password, label: label, platform: "ios"), timeout: 60)
            }
            let s: GetStatusResponse = try await api.unary("GetStatus", Empty())
            world.status = s
            return nil
        } catch let e as ApiError {
            return humanError(e, forLogin: true)
        } catch {
            return humanError(ApiError(code: "unknown", message: ""), forLogin: true)
        }
    }

    /// Signs a previously signed-out profile back in using its kept device key (or transitions to removed for Leave).
    func signIn() async -> String? {
        guard let api else { return startFailure }
        do {
            let _: Empty = try await api.unary("SignIn", Empty(), timeout: 60)
            let s: GetStatusResponse = try await api.unary("GetStatus", Empty())
            world.status = s
            return nil
        } catch let e as ApiError {
            return humanError(e, forLogin: true)
        } catch {
            return humanError(ApiError(code: "unknown", message: ""), forLogin: true)
        }
    }

    /// Switches to a fresh empty profile so the user can sign in to another account.
    func addProfile() async -> String? {
        guard let api else { return startFailure }
        do {
            let _: Empty = try await api.unary("AddProfile", Empty(), timeout: 30)
            let s: GetStatusResponse = try await api.unary("GetStatus", Empty())
            pendingWakeCode = nil
            world = World(status: s, watched: true)
            return nil
        } catch let e as ApiError {
            return humanError(e)
        } catch {
            return humanError(ApiError(code: "unknown", message: ""))
        }
    }

    /// Leaves a removed device or signs out of the current account so the user can sign in again.
    func leave() async -> String? {
        guard let api else { return startFailure }
        do {
            let method = world.status.isRemoved ? "Leave" : "SignOut"
            let _: Empty = try await api.unary(method, Empty(), timeout: 30)
            let s: GetStatusResponse = try await api.unary("GetStatus", Empty())
            pendingWakeCode = nil
            world = World(status: s, watched: true)
            return nil
        } catch let e as ApiError {
            return humanError(e)
        } catch {
            return humanError(ApiError(code: "unknown", message: ""))
        }
    }

    func openWakeLink(code: String) async -> Result<OpenWakeLinkResponse, StartFailure> {
        guard let api else { return .failure(StartFailure(text: startFailure ?? "")) }
        do {
            let r: OpenWakeLinkResponse = try await api.unary("OpenWakeLink", OpenWakeLinkRequest(code: code))
            return .success(r)
        } catch let e as ApiError {
            return .failure(StartFailure(text: humanError(e)))
        } catch {
            return .failure(StartFailure(text: humanError(ApiError(code: "unknown", message: ""))))
        }
    }

    func approveWake(code: String, keep: Bool = false) async -> Result<SetWakeResponse, StartFailure> {
        guard let api else { return .failure(StartFailure(text: startFailure ?? "")) }
        do {
            let r: SetWakeResponse = try await api.unary("SetWake", SetWakeRequest(code: code, keep: keep), timeout: 60)
            return .success(r)
        } catch let e as ApiError {
            return .failure(StartFailure(text: humanError(e)))
        } catch {
            return .failure(StartFailure(text: humanError(ApiError(code: "unknown", message: ""))))
        }
    }
}

/// Maps all ErrorReason keys to localized user-facing text.
private func reasonWords(_ e: ApiError) -> String? {
    let agent = e.args["agent"].map(agentTitle) ?? ""
    let project = e.args["project"] ?? ""
    switch e.reason {
    case "wrong_password": return t("Wrong account or password.", "账号或密码不对。")
    case "not_execution_machine": return t("This device cannot be an execution machine.", "这台设备不能作为执行机器。")
    case "not_set_up": return t("Aide is not set up yet.", "Aide 还没有设置好。")
    case "signed_out": return t("This account is signed out on this device: sign in again.", "这台设备上的账号已经登出：请重新登录。")
    case "no_relay": return t("No server (relay) is set up yet.", "还没有配置服务器（中继）。")
    case "relay_busy": return t("The server (relay) has too many connections open for this device: quit Aide and open it again, then retry.", "这台设备在服务器（中继）上打开的连接太多了：退出 Aide 再打开，然后重试。")
    case "relay_too_big": return t("This is too large for the server (relay): make it shorter, then try again.", "内容太大，服务器（中继）不收：删短一些再试。")
    case "machine_older": return t("Aide on that machine is older and doesn't know this yet: update it there, then try again.", "那台机器上的 Aide 版本较旧，还不认识这个操作：请更新后再试。")
    case "no_host_online": return t("No machine of yours is online to keep the conversation: start Aide on one.", "没有在线的机器能负责这场对话：先在一台机器上打开 Aide。")
    case "no_room_host_online": return t("No machine of yours is online to keep the room: start Aide on one.", "没有在线的机器能负责这个房间：先在一台机器上打开 Aide。")
    case "cannot_sign_charter": return t("This device can't give this room its permissions: it is not one of your devices.", "这台设备不能给这个房间发许可：它不是你的设备。")
    case "her_access_whole": return t("Her's access is whole and doesn't expire: turn Her off to end it.", "Her 的授权是完整且不过期的：要结束请关掉 Her。")
    case "name_length": return t("A name is 1 to 64 bytes.", "名字要在 1 到 64 个字节之间。")
    case "icon_needs_picture": return t("The \"picture\" icon needs a picture.", "选了“图片”做图标，需要先选一张图片。")
    case "bad_session_id": return t("That session id is not right.", "会话编号不对。")
    case "session_no_machine": return t("No machine keeps this session.", "找不到保存这个会话的机器。")
    case "claude_not_set_up": return t("Claude Code is not set up on this machine.", "这台机器上还没有设置 Claude Code。")
    case "claude_cli_missing": return t("Claude Code's command line is not installed on this machine.", "这台机器上没有安装 Claude Code 命令行。")
    case "machine_paused": return t("You paused this machine: resume it to hand it work.", "这台机器已被你暂停：恢复后才能派活。")
    case "agent_paused": return agent.isEmpty ? t("This agent is paused on that machine: resume it first.", "这个 Agent 在那台机器上已被你暂停：恢复后才能派活。") : t("You paused \(agent) on this machine: resume it first.", "\(agent) 在这台机器上已被你暂停：恢复后才能派活。")
    case "agent_paused_until": return t("This agent is paused on that machine for now.", "这个 Agent 在那台机器上暂时被暂停了。")
    case "agent_unavailable": return agent.isEmpty ? t("That agent can't be used on this machine now.", "这个 Agent 在这台机器上现在用不了。") : t("\(agent) can't be used on this machine now.", "\(agent) 在这台机器上现在用不了。")
    case "project_missing": return project.isEmpty ? t("That project does not exist on this machine.", "这台机器上找不到这个项目。") : t("There is no project \"\(project)\" on this machine.", "这台机器上没有项目「\(project)」。")
    case "project_gone": return project.isEmpty ? t("That project is gone.", "这个项目已经不在了。") : t("The project \"\(project)\" is gone.", "项目「\(project)」已经不在了。")
    case "session_archived": return t("This conversation is archived (read-only): unarchive it to go on.", "这条对话已归档（只读）：先取消归档再续聊。")
    case "turn_in_progress": return t("It is still busy with the last turn: wait, or interrupt it first.", "它还在忙上一轮：等它做完，或先打断它。")
    case "send_in_progress": return t("The same message is still being delivered: try again in a moment.", "同一条消息还在投递中：稍等片刻再试。")
    case "conversation_rollback_unsupported": return t("This agent does not support rolling back the conversation.", "这个 Agent 不支持回退对话。")
    case "mode_fixed": return t("This agent fixes its mode when the session starts: start a new session to change it.", "这个 Agent 在会话开始时就固定了模式：要切换请新开会话。")
    case "mode_above_project": return t("The selected mode exceeds the project's permission limit.", "所选模式超出了项目的权限上限。")
    case "warmup_in_progress": return t("A prompt cache warmup is already running.", "已经在预热提示词缓存了。")
    case "fork_in_place": return t("This session works directly in the project folder and cannot be forked.", "这个会话直接在项目目录里工作，不能分叉。")
    case "fork_turn_not_completed": return t("Wait for a completed turn before forking this session.", "请等这一轮完成后再分叉这个会话。")
    case "fork_snapshot_missing": return t("The snapshot for that turn is no longer in the repository.", "那一轮的快照已经不在仓库里了，没法从那里分叉。")
    case "room_no_grant": return t("This agent's grant hasn't reached the machine yet: try again in a moment.", "这个 Agent 的授权还没到负责这个房间的机器：等一会儿再试。")
    case "room_needs_name": return t("A room needs a name.", "房间要有个名字。")
    case "room_members_count": return t("A room has too few or too many members.", "房间成员数量不符合要求。")
    case "room_not_in_charter": return t("That member is not on this room's member list.", "这个成员不在这个房间的名单里。")
    case "room_not_found": return t("The machine keeping this room no longer has it.", "负责这个房间的机器上找不到它了。")
    case "room_read_only": return t("This conversation is read-only.", "这段对话是只读的，不能发消息或修改。")
    case "room_message_not_found": return t("That message is no longer in this conversation.", "这条消息已经不在对话里了。")
    case "room_nothing_to_resend": return t("Nobody this message failed to reach is in the conversation any more.", "这条消息没送到的成员已经不在对话里了，没法重发。")
    case "room_message_delivered": return t("This message reached someone, so it stays: only one that reached nobody can be deleted.", "这条消息已经送到了人，留在对话里；只有谁都没送到的消息才能删除。")
    case "room_message_not_owners": return t("Only your own message can be sent again.", "只有你自己发的消息能重发。")
    case "nothing_to_say": return t("Nothing written yet.", "还没写内容。")
    case "claude_no_project": return t("No project on this machine holds the folder it worked in.", "这台机器上没有项目包含它工作的文件夹。")
    case "claude_folder_gone": return t("The folder it worked in is no longer on this machine.", "它工作的文件夹已经不在这台机器上了。")
    case "claude_no_transcript": return t("Claude Code's record of this conversation isn't on this machine.", "这台机器上没有这段 Claude Code 对话的记录。")
    case "no_default_project": return t("No workspace named, and this agent has no default workspace on this machine.", "没有指定工作区，这个 Agent 在这台机器上也没有默认工作区。")
    case "login_no_url": return t("Sign-in has not printed its address yet: try again in a moment.", "登录流程还没输出链接：稍等片刻再试。")
    case "login_bad_code": return t("That does not look like a valid sign-in code.", "这不是有效的登录码。")
    case "login_no_code": return t("This sign-in finishes in the browser and takes no code.", "这个登录在浏览器里完成，不需要填登录码。")
    case "login_not_waiting": return t("No sign-in is waiting for a code on this machine.", "这台机器上当前没有在等登录码的登录流程。")
    case "login_agent_missing": return t("That agent is not installed on this machine: install it first.", "这台机器上还没有安装这个 Agent：请先安装。")
    case "account_agent": return t("This coding agent does not support multiple accounts in Aide.", "这个编码 Agent 在 Aide 里不支持多账号。")
    case "account_label": return t("An account name must be a single line of 1 to 64 characters.", "账号名称需要是 1 到 64 个字的单行文字。")
    case "account_missing": return t("That account is no longer on this machine.", "这台机器上已经找不到这个账号了。")
    case "account_login_waiting": return t("A sign-in for this account is already under way: finish or cancel it first.", "这个账号正在登录中：请先完成或取消它。")
    case "account_in_use": return t("This account is currently in use: wait for it to finish, or stop it first.", "这个账号正在使用中：请等它结束或先停下来。")
    case "account_active": return t("This is the active account: switch to another account first.", "这是当前正在使用的账号：请先切到别的账号。")
    default: return nil
    }
}

/// What a failure means, in the person's words (the Android app's humanError, 工单 #223 / #235): what the core worded
/// for people is said; its internal text, the transport's, never.
func humanError(_ e: ApiError, forLogin: Bool = false) -> String {
    if let r = reasonWords(e) { return r }
    switch e.code {
    case "permission_denied":
        if e.message.contains("setup code") { return t("Wrong setup code.", "设置码不对。") }
        if forLogin { return t("Wrong account or password.", "账号或密码不对。") }
        return t("Permission denied.", "没有权限执行这个操作。")
    case "unavailable", "deadline_exceeded":
        return t("Can't reach the server: check its address and the network.", "连不上服务器：检查地址和网络。")
    case "unimplemented":
        return t("The server's Aide is older and doesn't know this yet: update it.", "服务器上的 Aide 版本较旧，还不支持这个操作：请更新它。")
    default: break
    }
    if e.message.isEmpty || looksInternal(e.message) {
        return t("Something went wrong and this didn't go through. Try again.", "出了点问题，这一步没做成，可以再试一次。")
    }
    return e.message
}

/// The core's own words not for people (as the Android app's and the desktop's looksInternal, 工单 #235).
func looksInternal(_ text: String) -> Bool {
    let id = try! NSRegularExpression(pattern: "\\b[cmgs]_[0-9a-z_]{10,}\\b", options: [.caseInsensitive])
    let system = try! NSRegularExpression(pattern: "dial tcp|i/o timeout|\\bEOF\\b|context deadline exceeded|context canceled|rpc error|panic:|goroutine \\d|exit status \\d|no such file or directory|connection refused|connection reset", options: [.caseInsensitive])
    let r = NSRange(text.startIndex..., in: text)
    return id.firstMatch(in: text, range: r) != nil || system.firstMatch(in: text, range: r) != nil || text.components(separatedBy: ": ").count > 3
}

// The session page's calls (P2 batch 2).
extension AppModel {
    func events(_ sessionId: String, after: Int64) -> AsyncThrowingStream<SessionEvent, Error>? {
        api?.stream("StreamSessionEvents", StreamSessionEventsRequest(sessionId: sessionId, afterSeq: String(after), follow: true, view: "EVENT_VIEW_BASIC", partial: true))
    }

    /// The owner opened the page (docs/session-states.md §7).
    func markSeen(_ sessionId: String) async {
        let _: SessionResponse? = try? await api?.unary("MarkSessionSeen", MarkSessionSeenRequest(sessionId: sessionId, opened: true))
    }

    /// The owner's next message, by its id (SendKey); why not, in words (nil when it went).
    func send(_ sessionId: String, _ text: String, id: String) async -> String? {
        await act { let _: SessionResponse = try await $0.unary("SendMessage", SendMessageRequest(sessionId: sessionId, text: text, clientMessageId: id), timeout: 120) }
    }

    func interrupt(_ sessionId: String) async -> String? {
        await act { let _: SessionResponse = try await $0.unary("InterruptSession", SessionIdRequest(sessionId: sessionId)) }
    }

    func answer(_ sessionId: String, _ questionId: String, _ answers: [Answer], decline: Bool) async -> String? {
        await act { let _: SessionResponse = try await $0.unary("AnswerQuestion", AnswerQuestionRequest(sessionId: sessionId, questionId: questionId, answers: answers, decline: decline)) }
    }

    /// The next older page of sessions; why not, in words.
    func loadOlder() async -> String? {
        guard let before = world.next else { return nil }
        return await act {
            let page: ListSessionsResponse = try await $0.unary("ListSessions", ListSessionsRequest(before: before))
            self.world = self.world.with(page)
        }
    }

    private func act(_ f: (ConnectClient) async throws -> Void) async -> String? {
        guard let api else { return startFailure }
        do {
            try await f(api)
            return nil
        } catch let e as ApiError {
            return humanError(e)
        } catch {
            return humanError(ApiError(code: "unknown", message: ""))
        }
    }
}

// Assigning work and the account (P2 batch 3).
extension AppModel {
    /// Starts a task, by its key (SendKey): an agent on a machine, in one of its projects; the new session, or why not in words.
    func start(machineId: String, projectId: String, agent: String, prompt: String, key: String) async -> Result<String, StartFailure> {
        guard let api else { return .failure(StartFailure(text: startFailure ?? "")) }
        do {
            let r: SessionResponse = try await api.unary("StartSession", StartSessionRequest(machineId: machineId, session: StartSessionBody(idempotencyKey: key, projectId: projectId, agent: agent, prompt: prompt)), timeout: 120)
            guard let s = r.session else { return .failure(StartFailure(text: humanError(ApiError(code: "unknown", message: "")))) }
            world.sessions[s.sessionId] = s
            return .success(s.sessionId)
        } catch let e as ApiError {
            return .failure(StartFailure(text: humanError(e)))
        } catch {
            return .failure(StartFailure(text: humanError(ApiError(code: "unknown", message: ""))))
        }
    }

    func login() async -> GetLoginResponse? {
        try? await api?.unary("GetLogin", Empty())
    }
}

struct StartFailure: Error { let text: String }

/// The id a message or a task goes out with: the same one while it is tried again, so that what did arrive, its answer
/// lost on the way, is not taken twice (the machine tells by it). Something else written is something new.
struct SendKey {
    private var written: [String] = []
    private var key = ""

    mutating func of(_ parts: String...) -> String {
        if key.isEmpty || parts != written { (written, key) = (parts, UUID().uuidString) }
        return key
    }

    /// It was taken: the same words next time are a new message.
    mutating func taken() { key = "" }
}

/// A coding agent as people call it (the Android app's agentTitle).
func agentTitle(_ name: String) -> String {
    switch name {
    case "claude": return "Claude Code"
    case "codex": return "Codex"
    case "deepseek": return "DSH"
    case "gemini": return "Gemini CLI"
    case "antigravity": return "Antigravity"
    case "codebuddy": return "WorkBuddy"
    case "copilot": return "GitHub Copilot"
    case "opencode": return "OpenCode"
    case "qwen": return "Qwen Code"
    case "kimi": return "Kimi CLI"
    default: return name
    }
}

// The Bot page and its direct conversation (P2 batch 4).
extension AppModel {
    func openDirectRoom(_ clientId: String) async -> Result<Room, StartFailure> {
        guard let api else { return .failure(StartFailure(text: startFailure ?? "")) }
        do {
            let r: OpenDirectRoomResponse = try await api.unary("OpenDirectRoom", OpenDirectRoomRequest(clientId: clientId))
            guard let room = r.room else { return .failure(StartFailure(text: humanError(ApiError(code: "unknown", message: "")))) }
            return .success(room)
        } catch let e as ApiError {
            return .failure(StartFailure(text: humanError(e)))
        } catch {
            return .failure(StartFailure(text: humanError(ApiError(code: "unknown", message: ""))))
        }
    }

    /// A room's messages, quietly: nil when they can't be read now.
    func roomMessages(_ room: Room) async -> [RoomMessage]? {
        let r: ListRoomMessagesResponse? = try? await api?.unary("ListRoomMessages", ListRoomMessagesRequest(machineId: room.hostMachineId ?? "", roomId: room.roomId, limit: 200))
        return r?.messages
    }

    /// Says something in the room, or sends a message that did not reach someone again in its place (工单 #233).
    func post(_ room: Room, text: String, light: Bool, resendOf: String = "", idempotencyKey: String) async -> Result<RoomMessage, StartFailure> {
        guard let api else { return .failure(StartFailure(text: startFailure ?? "")) }
        do {
            let m: RoomMessage = try await api.unary("PostRoomMessage", PostRoomMessageRequest(machineId: room.hostMachineId ?? "", roomId: room.roomId, text: text, idempotencyKey: idempotencyKey, lightChat: light, resendOf: resendOf))
            return .success(m)
        } catch let e as ApiError {
            return .failure(StartFailure(text: humanError(e)))
        } catch {
            return .failure(StartFailure(text: humanError(ApiError(code: "unknown", message: ""))))
        }
    }

    /// Takes back a message that reached nobody (工单 #233); why not, in words.
    func deleteRoomMessage(_ room: Room, _ messageId: String) async -> String? {
        guard let api else { return startFailure }
        do {
            let _: Empty = try await api.unary("DeleteRoomMessage", RoomMessageRef(machineId: room.hostMachineId ?? "", roomId: room.roomId, messageId: messageId))
            return nil
        } catch let e as ApiError {
            return humanError(e)
        } catch {
            return humanError(ApiError(code: "unknown", message: ""))
        }
    }
}

/// The owner's personal agents (the roster's personal ones, as packages/core clientCategory): the kind the owner set,
/// else told from the name — not Aide's own CLI ("client@…"), not a coding agent on a machine ("Claude on work-pc").
func personalAgents(_ clients: [Client], machineNames: [String]) -> [Client] {
    let coding = try! NSRegularExpression(pattern: "\\b(dsh|deepseek|claude|codex|workbuddy|codebuddy|gemini|copilot|opencode|qwen|kimi|antigravity)\\b", options: [.caseInsensitive])
    return clients.filter { c in
        if c.revoked ?? false || !(c.herMachineId ?? "").isEmpty { return false }
        switch c.category ?? "" {
        case "personal": return true
        case "local": return false
        default: break
        }
        let label = (c.label ?? "").trimmingCharacters(in: .whitespaces)
        if label.lowercased().hasPrefix("client@") { return false }
        if let r = label.range(of: " on ", options: [.caseInsensitive, .backwards]),
           machineNames.contains(where: { $0.caseInsensitiveCompare(String(label[r.upperBound...])) == .orderedSame }) { return false }
        return coding.firstMatch(in: label, range: NSRange(label.startIndex..., in: label)) == nil
    }
    .sorted { ($0.online ?? false) != ($1.online ?? false) ? ($0.online ?? false) : $0.name.lowercased() < $1.name.lowercased() }
}

/// What became of the owner's message for a member, in words (the Android app's deliveryWords): never the reason's
/// raw text from an older machine (工单 #235).
func deliveryWords(_ d: RoomDelivery, name: String) -> (text: String, bad: Bool) {
    switch d.state ?? "" {
    case "ROOM_DELIVERY_STATE_SENT":
        if d.untaken ?? false { return (t("\(name) hasn't taken it for a day: it may not arrive", "\(name) 已一天没来取信，可能送不到"), true) }
        if d.reminded ?? false { return (t("\(name) has been quiet for two minutes", "\(name) 两分钟没动静"), true) }
        return (t("Sent: waiting for \(name) to take it", "已发出：等 \(name) 取信"), false)
    case "ROOM_DELIVERY_STATE_TAKEN": return (t("\(name) took it", "\(name) 已取信"), false)
    case "ROOM_DELIVERY_STATE_QUEUED": return (t("Queued: \(name) is woken when its turn comes", "排队中：轮到时叫醒 \(name)"), false)
    case "ROOM_DELIVERY_STATE_REPLIED": return (t("\(name) answered", "\(name) 已回复"), false)
    default:
        let r = d.reason ?? ""
        let inWords = r.unicodeScalars.contains { (0x4E00 ... 0x9FFF).contains($0.value) }
        return (inWords ? r : t("Didn't reach \(name): you can send it again later.", "没送到 \(name)：可以稍后重发。"), true)
    }
}

/// The owner's message reached nobody (every delivery failed or was refused): it can be taken back (工单 #233).
func reachedNobody(_ m: RoomMessage) -> Bool {
    let d = m.deliveries ?? []
    return m.mine && !d.isEmpty && d.allSatisfy { ["ROOM_DELIVERY_STATE_FAILED", "ROOM_DELIVERY_STATE_REFUSED"].contains($0.state ?? "") }
}

func resendable(_ m: RoomMessage) -> Bool {
    m.mine && (m.deliveries ?? []).contains { $0.state == "ROOM_DELIVERY_STATE_FAILED" }
}
