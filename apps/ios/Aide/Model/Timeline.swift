import Foundation

/// A session's conversation as its page shows it (the Android session page's timeline, the basic view): the owner's
/// messages, the agent's (a reply still being written shows as it grows, then as written), its tools (one line each,
/// with how they went), messages from other agents, failures in words, and the question waiting, if any.
struct Timeline {
    enum Item: Equatable, Identifiable {
        case mine(id: String, text: String)
        case agent(id: String, text: String, writing: Bool)
        case tool(id: String, title: String, result: String, failed: Bool)
        case note(id: String, text: String, bad: Bool)

        var id: String {
            switch self {
            case let .mine(id, _), let .agent(id, _, _), let .tool(id, _, _, _), let .note(id, _, _): return id
            }
        }
    }

    private(set) var items: [Item] = []
    private(set) var lastSeq: Int64 = 0
    /// The question waiting for the owner (asked and not yet resolved).
    var question: FullQuestion? { questions.first }
    private var questions: [FullQuestion] = []
    private var resolvedIds: Set<String> = []
    private var draft: (index: Int, text: String)?
    private var tools: [String: Int] = [:]
    /// The calls not answered yet.
    private var unanswered: Set<String> = []

    private mutating func finishDraft() {
        guard let d = draft else { return }
        items[d.index] = .agent(id: items[d.index].id, text: d.text, writing: false)
        draft = nil
    }

    /// Syncs pending question state from the session snapshot (clears stale questions after daemon crash/restart),
    /// ignoring older snapshots whose seq lags behind events already applied from the live stream.
    mutating func syncPending(_ pending: Question?, snapshotSeq: Int64? = nil) {
        if let seq = snapshotSeq, seq > 0, seq < lastSeq { return }
        if pending == nil {
            questions.removeAll()
        } else if let pid = pending?.questionId, !pid.isEmpty {
            if resolvedIds.contains(pid) { return }
            if let idx = questions.firstIndex(where: { $0.questionId == pid }), idx > 0 {
                let q = questions.remove(at: idx)
                questions.insert(q, at: 0)
            }
        }
    }

    mutating func add(_ e: SessionEvent) {
        if e.number > 0 {
            guard e.number > lastSeq else { return } // seen already (a stream started again from before)
            lastSeq = e.number
        }
        let id = e.seq ?? UUID().uuidString
        if let m = e.userMessage {
            finishDraft()
            items.append(.mine(id: id, text: m.text ?? ""))
        } else if let d = e.agentDraft {
            let text = (d.whole ?? false) ? (d.text ?? "") : (draft?.text ?? "") + (d.text ?? "")
            if let i = draft?.index {
                items[i] = .agent(id: items[i].id, text: text, writing: true)
                draft = (i, text)
            } else {
                items.append(.agent(id: id, text: text, writing: true))
                draft = (items.count - 1, text)
            }
        } else if let m = e.agentMessage {
            if let i = draft?.index {
                items[i] = .agent(id: items[i].id, text: m.text ?? "", writing: false)
            } else {
                items.append(.agent(id: id, text: m.text ?? "", writing: false))
            }
            draft = nil
        } else if let c = e.toolCall {
            finishDraft()
            let title = [c.title, c.name].compactMap { $0 }.first { !$0.isEmpty } ?? t("Tool", "工具")
            let line = [title, c.summary ?? ""].filter { !$0.isEmpty }.joined(separator: " · ")
            items.append(.tool(id: id, title: line, result: "", failed: false))
            if let k = c.callId, !k.isEmpty { tools[k] = items.count - 1; unanswered.insert(k) }
        } else if let r = e.toolResult {
            if let k = r.callId, let i = tools[k], case let .tool(tid, title, _, _) = items[i] {
                items[i] = .tool(id: tid, title: title, result: r.summary ?? "", failed: r.isError ?? false)
                unanswered.remove(k)
            }
        } else if let m = e.messageReceived {
            items.append(.note(id: id, text: t("From \(m.fromName ?? "an agent"): ", "来自 \(m.fromName ?? "某个 agent")：") + (m.text ?? ""), bad: false))
        } else if e.status?.reason == "dsh_by_itself" {
            // DSH Desktop can't run it now; and there again (docs/dsh-takeover.md §7.4).
            items.append(.note(id: id, text: t("DSH Desktop can't be used right now, so a separate DSH started by Aide (ACP) runs this session. It moves back once DSH Desktop is open.", "DSH Desktop 现在用不了，这个会话先由 Aide 另外启动的 DSH（ACP）来跑。打开 DSH Desktop 后会自动切回去。"), bad: false))
        } else if e.status?.reason == "dsh_desktop" {
            items.append(.note(id: id, text: t("DSH Desktop is open again and runs this session.", "DSH Desktop 已经打开，这个会话已切回去跑。"), bad: false))
        } else if let q = e.questionAsked?.question {
            if let qid = q.questionId { resolvedIds.remove(qid) }
            questions.removeAll { $0.questionId == q.questionId }
            questions.append(q)
        } else if let r = e.questionResolved {
            if let qid = r.questionId { resolvedIds.insert(qid) }
            questions.removeAll { $0.questionId == r.questionId }
        } else if let c = e.turnCompleted {
            finishDraft()
            if c.isError ?? false {
                // Cut short before they answered: nobody can say whether they took effect (工单 #323).
                for k in unanswered {
                    if let i = tools[k], case let .tool(tid, title, _, _) = items[i] {
                        items[i] = .tool(id: tid, title: title, result: t("Result unknown", "结果未知"), failed: false)
                    }
                }
                unanswered = []
                items.append(.note(id: id, text: failureWords(c.failure), bad: true))
            }
        } else if let x = e.error {
            finishDraft()
            items.append(.note(id: id, text: failureWords(x.failure), bad: true))
        }
    }
}

/// A failure in words by its kind (the session page's headline; its own text stays folded away, 工单 #139 P12).
func failureWords(_ f: Failure?) -> String {
    switch f?.kind ?? "" {
    case "FAILURE_KIND_AUTH": return t("Not logged in on that machine", "它在那台机器上没登录")
    case "FAILURE_KIND_QUOTA": return t("Out of quota", "额度已用完")
    case "FAILURE_KIND_RATE_LIMIT": return t("Rate limited", "模型服务限流")
    case "FAILURE_KIND_PROVIDER_ERROR": return t("The model's service failed", "模型服务出错")
    case "FAILURE_KIND_NETWORK": return t("Network error", "网络出错")
    case "FAILURE_KIND_CONTEXT_OVERFLOW": return t("The context is full", "上下文已满")
    case "FAILURE_KIND_INTERRUPTED": return t("Interrupted", "已打断")
    case "FAILURE_KIND_AGENT_CRASHED": return t("The agent stopped unexpectedly", "Agent 进程意外退出")
    case "FAILURE_KIND_TIMEOUT": return t("Took too long", "超过时长上限")
    case "FAILURE_KIND_START_FAILED": return t("The agent didn't start", "Agent 没能启动")
    default: return t("This turn didn't finish", "这一轮没完成")
    }
}
