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
    var removed: Bool?
    var signedOut: Bool?

    var isInitialized: Bool { initialized ?? false }
    var isConnected: Bool { relayConnected ?? false }
    var isRemoved: Bool { removed ?? false }
    var isSignedOut: Bool { signedOut ?? false }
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
    var lastEventSeq: String?
    var pendingQuestion: Question?
    var lastFailure: Failure?

    var lastSeqNumber: Int64 { lastEventSeq.flatMap(Int64.init) ?? 0 }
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

struct AgentStatus: Codable, Equatable {
    var name: String
    var available: Bool?
    var hidden: Bool?
    var version: String?
    var loggedIn: Bool?
    var loginUnconfirmed: Bool?
}

struct MachineStatus: Codable, Equatable {
    var platform: String?
    var agents: [AgentStatus]?
    var runningSessions: Int?
    var maxSessions: Int?
    var paused: Bool?
    var version: String?
}

struct Machine: Codable, Equatable, Identifiable {
    var machineId: String
    var machineName: String?
    var online: Bool?
    var lastSeen: String?
    var version: String?
    var status: MachineStatus?
    var local: Bool?

    var id: String { machineId }
}

struct Project: Codable, Equatable, Identifiable {
    var machineId: String
    var projectId: String
    var name: String?
    var path: String?
    /// The coding agents that may work in it; empty: all.
    var agents: [String]?

    var id: String { "\(machineId)/\(projectId)" }
    var title: String {
        let n = (name ?? "").trimmingCharacters(in: .whitespaces)
        return n.isEmpty ? projectId : n
    }
}

struct ProjectRef: Codable, Equatable {
    var machineId: String
    var projectId: String
}

struct Client: Codable, Equatable, Identifiable {
    var grantId: String
    var clientId: String?
    var label: String?
    var online: Bool?
    var recent: Bool?
    var lastSeen: String?
    var revoked: Bool?
    var herMachineId: String?
    /// The kind the owner set (工单 #52): "personal", "local", or "" to tell from its name.
    var category: String?
    /// Whether a message can go to it (工单 #161); nil from an older relay.
    var mailable: Bool?

    var id: String { grantId }
    var name: String { (label ?? "").isEmpty ? (clientId ?? "") : label! }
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

/// The page of sessions before a cursor (Android's ListSessionsRequest).
struct ListSessionsRequest: Codable {
    let before: SessionCursor
    var limit = 50
    var view = "SESSION_VIEW_BASIC"
}

struct ListSessionsResponse: Codable {
    var sessions: [Session]?
    var next: SessionCursor?
}

// The session page (P2 batch 2): its events (aide.session.v1.SessionEvent, the basic view) and what the owner does
// there.

struct QuestionOption: Codable, Equatable { var label: String?; var description: String? }

struct QuestionItem: Codable, Equatable, Identifiable {
    var id: String
    var header: String?
    var text: String?
    var options: [QuestionOption]?
    var multiSelect: Bool?
    var allowOther: Bool?
    var secret: Bool?
    var optional: Bool?
}

struct FullQuestion: Codable, Equatable {
    var questionId: String?
    var items: [QuestionItem]?
}

struct Answer: Codable, Equatable {
    var itemId: String
    var selected: [String]
    var text: String
}

struct Failure: Codable, Equatable { var kind: String?; var message: String? }
struct UserMessage: Codable, Equatable { var text: String?; var fromName: String? }
struct AgentMessage: Codable, Equatable { var text: String? }
struct AgentDraft: Codable, Equatable { var text: String?; var whole: Bool? }
struct ToolCall: Codable, Equatable { var callId: String?; var kind: String?; var name: String?; var summary: String?; var title: String? }
struct ToolResult: Codable, Equatable { var callId: String?; var summary: String?; var isError: Bool? }
struct TurnCompleted: Codable, Equatable { var result: String?; var isError: Bool?; var failure: Failure? }
struct ErrorEvent: Codable, Equatable { var message: String?; var failure: Failure? }
struct QuestionAsked: Codable, Equatable { var question: FullQuestion? }
struct QuestionResolved: Codable, Equatable { var questionId: String?; var resolution: String? }
struct StatusChanged: Codable, Equatable { var status: String?; var reason: String? }
struct MessageReceived: Codable, Equatable { var fromName: String?; var text: String? }

struct SessionEvent: Codable, Equatable {
    var seq: String?
    var ts: String?
    var status: StatusChanged?
    var userMessage: UserMessage?
    var agentMessage: AgentMessage?
    var agentDraft: AgentDraft?
    var toolCall: ToolCall?
    var toolResult: ToolResult?
    var turnCompleted: TurnCompleted?
    var error: ErrorEvent?
    var questionAsked: QuestionAsked?
    var questionResolved: QuestionResolved?
    var messageReceived: MessageReceived?

    /// protojson writes int64 as a string.
    var number: Int64 { Int64(seq ?? "") ?? 0 }
}

struct StreamSessionEventsRequest: Codable {
    let sessionId: String
    let afterSeq: String
    let follow: Bool
    let view: String
    let partial: Bool
}

struct SessionIdRequest: Codable { let sessionId: String }
struct MarkSessionSeenRequest: Codable { let sessionId: String; let opened: Bool }
struct SessionResponse: Codable { var session: Session? }
struct AnswerQuestionRequest: Codable { let sessionId: String; let questionId: String; let answers: [Answer]; let decline: Bool }
struct SendMessageRequest: Codable { let sessionId: String; let text: String; let clientMessageId: String }

// Assigning work and the account (P2 batch 3).

struct StartSessionBody: Codable {
    let idempotencyKey: String
    let projectId: String
    let agent: String
    let prompt: String
}

struct StartSessionRequest: Codable { let machineId: String; let session: StartSessionBody }

struct GetLoginResponse: Codable { var account: String?; var server: String? }

// The Bot page and its direct conversation (P2 batch 4; ROOMS-DESIGN, 工单 #233).

struct RoomMember: Codable, Equatable { var botKey: String?; var name: String? }

struct Room: Codable, Equatable {
    var roomId: String
    var name: String?
    var hostMachineId: String?
    var members: [RoomMember]?
    var direct: Bool?
    var mode: String?
    var title: String?
}

struct RoomDelivery: Codable, Equatable {
    var botKey: String?
    var state: String?
    var reason: String?
    var reminded: Bool?
    var untaken: Bool?
}

struct RoomMessage: Codable, Equatable, Identifiable {
    var messageId: String
    var from: String?
    var fromName: String?
    var text: String?
    var at: String?
    var deliveries: [RoomDelivery]?
    var system: Bool?
    var lightChat: Bool?

    var id: String { messageId }
    var mine: Bool { from == "owner" && !(system ?? false) }
}

struct OpenDirectRoomRequest: Codable { let clientId: String }
struct OpenDirectRoomResponse: Codable { var room: Room? }
struct ListRoomMessagesRequest: Codable { let machineId: String; let roomId: String; let limit: Int }
struct ListRoomMessagesResponse: Codable { var room: Room?; var messages: [RoomMessage]? }
struct PostRoomMessageRequest: Codable {
    let machineId: String
    let roomId: String
    let text: String
    let idempotencyKey: String
    let lightChat: Bool
    let resendOf: String
}
struct RoomMessageRef: Codable { let machineId: String; let roomId: String; let messageId: String }

struct OpenWakeLinkRequest: Codable { let code: String }
struct WakeProblem: Codable, Equatable { var field: String?; var message: String? }
struct OpenWakeLinkResponse: Codable {
    var clientId: String?
    var name: String?
    var url: String?
    var authorizationHint: String?
    var signingSecretHint: String?
    var problems: [WakeProblem]?
}
struct WakeInfo: Codable, Equatable {
    var name: String?
    var url: String?
    var state: String?
}
struct WakeCheck: Codable, Equatable {
    var ok: Bool?
    var status: Int?
    var reason: String?
    var step: String?
    var target: String?
}
struct SetWakeRequest: Codable {
    let code: String
    var keep: Bool = false
}
struct SetWakeResponse: Codable {
    var wake: WakeInfo?
    var check: WakeCheck?
    var signingSecret: String?
}
