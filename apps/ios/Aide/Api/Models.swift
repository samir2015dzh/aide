import Foundation

// LocalService's messages (aide.local.v1, aide.session.v1) as protojson writes them, the fields this app reads:
// every field may be left out (protojson leaves defaults out), enums are their names, 64-bit numbers strings,
// times RFC 3339. As the Android app's api/Models.kt; each type grows with the pages that need it.

struct Empty: Codable {}

struct GetStatusResponse: Codable, Equatable {
    var initialized: Bool?
    var ownerId: String?
    var relayUrl: String?
    var relayConnected: Bool?
    var version: String?
    var account: String?

    var isInitialized: Bool { initialized ?? false }
    var isConnected: Bool { relayConnected ?? false }
}

struct LogInRequest: Codable {
    let relayUrl: String
    let account: String
    let password: String
    let label: String
    let platform: String
}

struct LogInResponse: Codable { var ownerId: String? }

/// Sets a new server up with the setup code it printed, and logs this phone in to it.
struct SetupRequest: Codable {
    let relayUrl: String
    let setupCode: String
    let account: String
    let password: String
    let label: String
    let platform: String
}

struct SetupResponse: Codable { var ownerId: String? }

enum SessionStatus {
    static let queued = "SESSION_STATUS_QUEUED"
    static let preparing = "SESSION_STATUS_PREPARING"
    static let running = "SESSION_STATUS_RUNNING"
    static let idle = "SESSION_STATUS_IDLE"
    static let archived = "SESSION_STATUS_ARCHIVED"
    static let crashed = "SESSION_STATUS_CRASHED"
    static let waitingInput = "SESSION_STATUS_WAITING_INPUT"
    static let unknown = "SESSION_STATUS_UNSPECIFIED"
}

struct Question: Codable, Equatable {
    var questionId: String?
}

struct SessionProgress: Codable, Equatable {
    var phase: String?
    var lastMessageExcerpt: String?
    var currentTool: String?
    var pendingQuestion: Question?
}

struct Session: Codable, Equatable, Identifiable {
    var sessionId: String
    var machineId: String?
    var projectId: String?
    var agent: String?
    var status: String?
    var createdBy: String?
    var progress: SessionProgress?
    var createdAt: String?
    var updatedAt: String?
    var title: String?
    var model: String?

    var id: String { sessionId }
    var state: String { status ?? SessionStatus.unknown }
}

struct SessionCursor: Codable, Equatable {
    var updatedAt: String?
    var sessionId: String?
}

struct Machine: Codable, Equatable, Identifiable {
    var machineId: String
    var machineName: String?
    var online: Bool?
    var lastSeen: String?
    var version: String?

    var id: String { machineId }
}

struct Project: Codable, Equatable {
    var machineId: String
    var projectId: String
    var name: String?
    var path: String?
}

struct ProjectRef: Codable, Equatable {
    var machineId: String
    var projectId: String
}

struct Client: Codable, Equatable {
    var grantId: String
    var clientId: String?
    var label: String?
}

/// What changed since the last message (Watch): the first one, and any after reset, is everything.
struct WatchResponse: Codable {
    var reset: Bool?
    var status: GetStatusResponse?
    var machines: [Machine]?
    var removedMachineIds: [String]?
    var clients: [Client]?
    var removedGrantIds: [String]?
    var projects: [Project]?
    var removedProjects: [ProjectRef]?
    var sessions: [Session]?
    var deletedSessionIds: [String]?
    var next: SessionCursor?
}
