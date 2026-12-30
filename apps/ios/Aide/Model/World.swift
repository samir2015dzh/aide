import Foundation

/// What the owner's world is, as the core's Watch stream tells it (the Android app's model/World.kt): kept up to date
/// by apply, read by the pages.
struct World: Equatable {
    var status = GetStatusResponse()
    var machines: [Machine] = []
    var clients: [Client] = []
    var projects: [Project] = []
    var sessions: [String: Session] = [:] {
        didSet { if sessions != oldValue { groups = Groups(sessions) } }
    }
    /** Worked out when the sessions change, not again by each reader. */
    private(set) var groups = Groups()
    /** The first message came. */
    var watched = false
    /** Where the sessions older than those held start; nil when all are. */
    var next: SessionCursor?

    /// The world after one message: everything when it resets, else what it changed.
    func apply(_ r: WatchResponse) -> World {
        let reset = r.reset ?? false
        var w = reset ? World(sessions: older(than: r), watched: true, next: r.next) : self
        w.watched = true
        if let s = r.status { w.status = s }
        w.machines = Self.upsert(w.machines, r.machines ?? [], r.removedMachineIds ?? [], key: \.machineId)
            .sorted { ($0.machineName ?? "").lowercased() < ($1.machineName ?? "").lowercased() }
        w.clients = Self.upsert(w.clients, r.clients ?? [], r.removedGrantIds ?? [], key: \.grantId)
        let gone = (r.removedProjects ?? []).map { "\($0.machineId)/\($0.projectId)" }
        w.projects = Self.upsert(w.projects, r.projects ?? [], gone) { "\($0.machineId)/\($0.projectId)" }
        var sessions = w.sessions
        if let goneMachines = r.removedMachineIds, !goneMachines.isEmpty {
            let goneSet = Set(goneMachines)
            sessions = sessions.filter { s in
                guard let mid = s.value.machineId else { return true }
                return !goneSet.contains(mid)
            }
        }
        for s in r.sessions ?? [] { sessions[s.sessionId] = s }
        for id in r.deletedSessionIds ?? [] { sessions[id] = nil }
        w.sessions = sessions
        return w
    }

    /// The older sessions the owner had loaded, which a whole world's first page says nothing of: kept while its next
    /// page would bring them (the Android app's keepOnReset), for the same owner and the machines there still are.
    private func older(than r: WatchResponse) -> [String: Session] {
        guard let next = r.next, status.ownerId == r.status?.ownerId else { return [:] }
        let machines = Set((r.machines ?? []).map(\.machineId))
        return sessions.filter { $0.value.isBefore(next) && machines.contains($0.value.machineId ?? "") }
    }

    /// The world with an older page of sessions; one that changed since it was asked for stays as it is now.
    func with(_ page: ListSessionsResponse) -> World {
        var (w, all) = (self, sessions)
        for s in page.sessions ?? [] where all[s.sessionId].map({ $0.at <= s.at }) ?? true { all[s.sessionId] = s }
        w.sessions = all
        w.next = page.next
        return w
    }

    static func upsert<T>(_ old: [T], _ new: [T], _ removed: [String], key: (T) -> String) -> [T] {
        var out = old.filter { o in !removed.contains(key(o)) && !new.contains { key($0) == key(o) } }
        out.append(contentsOf: new)
        return out
    }

    func machineName(_ id: String?) -> String {
        guard let id else { return "" }
        return machines.first { $0.machineId == id }?.machineName ?? String(id.prefix(12))
    }

    /// A project as the owner knows it (工单 #50): the name they gave it, else its id.
    func projectTitle(_ machineId: String?, _ projectId: String?) -> String {
        let p = projects.first { $0.machineId == machineId && $0.projectId == projectId }
        let name = (p?.name ?? "").trimmingCharacters(in: .whitespaces)
        return name.isEmpty ? (projectId ?? "") : name
    }

    static func turnFailed(_ s: Session) -> Bool {
        if s.state == SessionStatus.crashed { return true }
        guard s.state == SessionStatus.idle, let f = s.progress?.lastFailure else { return false }
        return (f.kind ?? "") != "FAILURE_KIND_INTERRUPTED"
    }

    static func needsYou(_ s: Session) -> Bool {
        s.state == SessionStatus.waitingInput || s.progress?.pendingQuestion != nil || turnFailed(s)
    }

    static func atWork(_ s: Session) -> Bool {
        [SessionStatus.queued, SessionStatus.preparing, SessionStatus.running].contains(s.state)
    }
}

extension Session {
    var at: Date { updatedAt.flatMap(parseTime) ?? .distantPast }

    /// Whether the page after c brings it.
    func isBefore(_ c: SessionCursor) -> Bool {
        let when = c.updatedAt.flatMap(parseTime) ?? .distantPast
        return at < when || (at == when && sessionId < c.sessionId ?? "")
    }
}

/// The home page's three groups (as the Android Sessions tab): waiting on the owner, at work, and the rest of the
/// recent ones; archived ones are not on it. Each newest first.
struct Groups: Equatable {
    var needsYou: [Session] = []
    var working: [Session] = []
    var recent: [Session] = []

    init() {}

    init(_ sessions: [String: Session]) {
        // Each time read once, not at every comparison.
        let live = sessions.values.filter { $0.state != SessionStatus.archived }
            .map { (at: $0.at, session: $0) }
            .sorted { $0.at != $1.at ? $0.at > $1.at : $0.session.sessionId > $1.session.sessionId }
        for (_, s) in live {
            if World.needsYou(s) { needsYou.append(s) } else if World.atWork(s) { working.append(s) } else { recent.append(s) }
        }
    }
}

/// A session's state in a word, as the Android app says it.
func stateWord(_ s: Session) -> String {
    switch s.state {
    case SessionStatus.queued: return t("Queued", "排队中")
    case SessionStatus.preparing: return t("Preparing", "准备中")
    case SessionStatus.running: return t("Working", "进行中")
    case SessionStatus.idle: return World.turnFailed(s) ? t("Failed", "失败") : t("Done", "已完成")
    case SessionStatus.waitingInput: return t("Needs you", "等你回答")
    case SessionStatus.crashed: return t("Failed", "失败")
    case SessionStatus.archived: return t("Archived", "已归档")
    default: return t("State unknown", "状态未知")
    }
}

/// "3 分钟前": how long ago an RFC 3339 time was, in a few words.
func agoText(_ rfc3339: String?, now: Date = Date()) -> String {
    guard let s = rfc3339, let d = parseTime(s) else { return "" }
    let secs = max(0, Int(now.timeIntervalSince(d)))
    switch secs {
    case ..<60: return t("just now", "刚刚")
    case ..<3600: return t("\(secs / 60) min ago", "\(secs / 60) 分钟前")
    case ..<86400: return t("\(secs / 3600) h ago", "\(secs / 3600) 小时前")
    default: return t("\(secs / 86400) d ago", "\(secs / 86400) 天前")
    }
}

private let timeLock = NSLock()
private let timeFrac: ISO8601DateFormatter = {
    let f = ISO8601DateFormatter()
    f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
    return f
}()
private let timePlain: ISO8601DateFormatter = {
    let f = ISO8601DateFormatter()
    f.formatOptions = [.withInternetDateTime]
    return f
}()

func parseTime(_ s: String) -> Date? {
    timeLock.lock()
    defer { timeLock.unlock() }
    if let d = timeFrac.date(from: s) { return d }
    return timePlain.date(from: s)
}
