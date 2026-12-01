import Aidecore
import Foundation
import Network
import SwiftUI

/// The app's state and the core's API (the Android app's AppModel): starts the Go core in this process, follows the
/// owner's world while the app is in front, and logs in.
@MainActor
final class AppModel: ObservableObject {
    @Published private(set) var world = World()
    /// The core could not start: why, said on the first page.
    @Published private(set) var startFailure: String?
    @Published private(set) var started = false

    private(set) var api: ConnectClient?
    private var watching: Task<Void, Never>?
    private let path = NWPathMonitor()

    /// Starts the core once, with its data in Application Support (kept across updates, backed up with the app).
    func start() {
        guard api == nil else { return }
        do {
            let dir = try FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
                .appendingPathComponent("Aide", isDirectory: true)
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            var err: NSError?
            guard let info = AidecoreStart(dir.path, &err) else {
                throw err ?? ApiError(code: "internal", message: "the core did not start")
            }
            api = ConnectClient(port: info.port, token: info.token)
            started = true
            path.pathUpdateHandler = { _ in AidecorePathChanged() }
            path.start(queue: DispatchQueue(label: "aide.path"))
            watch()
        } catch {
            startFailure = t("Aide's core could not start on this phone: reinstall the app, or tell us what happened.",
                             "Aide 的核心没能在这台手机上启动：请重装应用，或把情况告诉我们。")
            NSLog("aide: core start failed: \(error)")
        }
    }

    /// The app came to the front: the relay connection up, the world followed again.
    func resume() {
        guard api != nil else { return }
        AidecoreResume()
        watch()
    }

    /// The app went to the background: iOS suspends it soon after, so the core stops following the machines.
    func pause() {
        guard api != nil else { return }
        watching?.cancel()
        watching = nil
        AidecorePause()
    }

    /// Follows Watch while the app is in front, starting again a moment after the stream ends.
    private func watch() {
        guard let api, watching == nil else { return }
        watching = Task { [weak self] in
            while !Task.isCancelled {
                do {
                    let stream: AsyncThrowingStream<WatchResponse, Error> = api.stream("Watch", Empty())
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
            return humanError(e)
        } catch {
            return humanError(ApiError(code: "unknown", message: ""))
        }
    }
}

/// What a failure means, in the person's words (the Android app's humanError, 工单 #223 / #235): what the core worded
/// for people is said; its internal text, the transport's, never.
func humanError(_ e: ApiError) -> String {
    switch e.reason {
    case "wrong_password": return t("Wrong account or password.", "账号或密码不对。")
    default: break
    }
    switch e.code {
    case "permission_denied":
        if e.message.contains("setup code") { return t("Wrong setup code.", "设置码不对。") }
        return t("Wrong account or password.", "账号或密码不对。")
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
    let id = try! NSRegularExpression(pattern: "\\b[cmgs]_[0-9a-z]{10,}\\b", options: [.caseInsensitive])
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

    /// The owner's next message; why not, in words (nil when it went).
    func send(_ sessionId: String, _ text: String) async -> String? {
        await act { let _: SessionResponse = try await $0.unary("SendMessage", SendMessageRequest(sessionId: sessionId, text: text, clientMessageId: UUID().uuidString), timeout: 120) }
    }

    func interrupt(_ sessionId: String) async -> String? {
        await act { let _: SessionResponse = try await $0.unary("InterruptSession", SessionIdRequest(sessionId: sessionId)) }
    }

    func answer(_ sessionId: String, _ questionId: String, _ answers: [Answer], decline: Bool) async -> String? {
        await act { let _: SessionResponse = try await $0.unary("AnswerQuestion", AnswerQuestionRequest(sessionId: sessionId, questionId: questionId, answers: answers, decline: decline)) }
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
