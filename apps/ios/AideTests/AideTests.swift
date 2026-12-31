import XCTest
@testable import Aide

/// The iPhone app's logic (工单 #232 P2), as the Android app's unit tests check theirs: the core's messages as protojson
/// writes them, the world they make, the home page's groups, Connect's framing and errors, and what is never shown.
final class WorldTests: XCTestCase {
    private func decode<T: Decodable>(_ json: String, as: T.Type) throws -> T {
        try ConnectClient.decoder.decode(T.self, from: Data(json.utf8))
    }

    func testWatchMakesTheWorld() throws {
        let first = try decode("""
        {"reset":true,"status":{"initialized":true,"relayConnected":true,"version":"0.2.25"},
         "machines":[{"machineId":"m1","machineName":"workstation","online":true}],
         "projects":[{"machineId":"m1","projectId":"p1","name":"Aide"}],
         "sessions":[
           {"sessionId":"s1","machineId":"m1","projectId":"p1","agent":"claude","status":"SESSION_STATUS_RUNNING","title":"修 bug","updatedAt":"2026-12-01T10:00:00Z"},
           {"sessionId":"s2","machineId":"m1","projectId":"p1","agent":"claude","status":"SESSION_STATUS_IDLE","title":"问一句","updatedAt":"2026-12-01T09:00:00Z","progress":{"pendingQuestion":{"questionId":"q1"}}},
           {"sessionId":"s3","machineId":"m1","projectId":"p1","status":"SESSION_STATUS_IDLE","updatedAt":"2026-12-01T08:00:00Z"},
           {"sessionId":"s4","machineId":"m1","projectId":"p1","status":"SESSION_STATUS_ARCHIVED","updatedAt":"2026-12-01T11:00:00Z"}],
         "workVersion":"12"}
        """, as: WatchResponse.self)
        var w = World().apply(first)
        XCTAssertTrue(w.watched)
        XCTAssertTrue(w.status.isInitialized)
        XCTAssertEqual(w.projectTitle("m1", "p1"), "Aide")
        XCTAssertEqual(w.machineName("m1"), "workstation")
        var g = w.groups
        XCTAssertEqual(g.needsYou.map(\.sessionId), ["s2"])
        XCTAssertEqual(g.working.map(\.sessionId), ["s1"])
        XCTAssertEqual(g.recent.map(\.sessionId), ["s3"]) // archived: not on the home page

        // A change: one finishes, one is deleted.
        let next = try decode("""
        {"sessions":[{"sessionId":"s1","machineId":"m1","projectId":"p1","status":"SESSION_STATUS_IDLE","updatedAt":"2026-12-01T12:00:00Z"}],
         "deletedSessionIds":["s3"]}
        """, as: WatchResponse.self)
        w = w.apply(next)
        g = w.groups
        XCTAssertEqual(g.working.count, 0)
        XCTAssertEqual(g.recent.map(\.sessionId), ["s1"])
        XCTAssertEqual(w.status.version, "0.2.25") // kept when a message has none
    }

    /// Older sessions come a page at a time, and a whole world said again keeps them (its first page has only the newest).
    func testOlderSessions() throws {
        func session(_ id: String, _ hour: String, _ machine: String = "m1") -> Session {
            Session(sessionId: id, machineId: machine, status: SessionStatus.idle, updatedAt: "2026-12-01T\(hour):00:00Z")
        }
        func whole(_ owner: String, _ machines: [String], _ sessions: [Session], _ next: SessionCursor?) -> WatchResponse {
            WatchResponse(reset: true, status: GetStatusResponse(ownerId: owner), machines: machines.map { Machine(machineId: $0) }, sessions: sessions, next: next)
        }
        let next = SessionCursor(updatedAt: "2026-12-01T10:00:00Z", sessionId: "s2")
        var w = World().apply(whole("o1", ["m1", "m2"], [session("s3", "11"), session("s2", "10")], next))
        XCTAssertEqual(w.next, next)
        w = w.apply(WatchResponse(sessions: [session("s1", "12")])) // changed while the page was on its way
        let page = ListSessionsResponse(sessions: [session("s1", "09"), session("s0", "08"), session("t0", "07", "m2")], next: nil)
        w = w.with(page)
        XCTAssertNil(w.next)
        XCTAssertEqual(w.groups.recent.map(\.sessionId), ["s1", "s3", "s2", "s0", "t0"])

        // Said again: s3 is gone, m2 was removed, and the older page is there still.
        let again = w.apply(whole("o1", ["m1"], [session("s1", "12"), session("s2", "10")], next))
        XCTAssertEqual(again.groups.recent.map(\.sessionId), ["s1", "s2", "s0"])
        XCTAssertEqual(again.next, next)
        // Everything there is, or another owner's: nothing is kept.
        XCTAssertEqual(w.apply(whole("o1", ["m1"], [session("s1", "12")], nil)).sessions.count, 1)
        XCTAssertEqual(w.apply(whole("o2", ["m1"], [session("s1", "12")], next)).sessions.count, 1)
    }

    func testGroupsFollowASessionPutIn() {
        var w = World()
        XCTAssertTrue(w.groups.working.isEmpty)
        w.sessions["s1"] = Session(sessionId: "s1", status: SessionStatus.running, updatedAt: "2026-12-01T10:00:00Z") // a task just started
        XCTAssertEqual(w.groups.working.map(\.sessionId), ["s1"])
        w.sessions["s1"] = nil
        XCTAssertTrue(w.groups.working.isEmpty)
    }

    func testNotLoggedIn() throws {
        let w = World().apply(try decode(#"{"reset":true,"status":{}}"#, as: WatchResponse.self))
        XCTAssertFalse(w.status.isInitialized)
        XCTAssertTrue(w.watched)
    }

    func testAgo() {
        let now = parseTime("2026-12-01T12:00:00Z")!
        XCTAssertFalse(agoText("2026-12-01T11:55:00.123Z", now: now).isEmpty)
        XCTAssertEqual(agoText(nil, now: now), "")
    }

    func testFailedIdleTurnAndDateSorting() throws {
        let w = World().apply(try decode("""
        {"reset":true,"status":{"initialized":true,"removed":true,"signedOut":false},
         "sessions":[
           {"sessionId":"s_whole","status":"SESSION_STATUS_IDLE","updatedAt":"2026-12-01T10:00:00Z"},
           {"sessionId":"s_frac","status":"SESSION_STATUS_IDLE","updatedAt":"2026-12-01T10:00:00.500Z"},
           {"sessionId":"s_fail","status":"SESSION_STATUS_IDLE","updatedAt":"2026-12-01T09:00:00Z","progress":{"lastFailure":{"kind":"FAILURE_KIND_QUOTA"}}},
           {"sessionId":"s_int","status":"SESSION_STATUS_IDLE","updatedAt":"2026-12-01T08:00:00Z","progress":{"lastFailure":{"kind":"FAILURE_KIND_INTERRUPTED"}}}
         ]}
        """, as: WatchResponse.self))
        XCTAssertTrue(w.status.isRemoved)
        let g = w.groups
        XCTAssertEqual(g.needsYou.map(\.sessionId), ["s_fail"])
        XCTAssertEqual(g.recent.map(\.sessionId), ["s_frac", "s_whole", "s_int"])
        XCTAssertTrue(World.turnFailed(w.sessions["s_fail"]!))
        XCTAssertFalse(World.turnFailed(w.sessions["s_int"]!))
    }

    func testRemovedMachineDropsSessions() throws {
        var w = World().apply(try decode("""
        {"reset":true,"status":{"initialized":true},
         "machines":[{"machineId":"m1","machineName":"a"},{"machineId":"m2","machineName":"b"}],
         "sessions":[
           {"sessionId":"s1","machineId":"m1","status":"SESSION_STATUS_IDLE","updatedAt":"2026-12-01T10:00:00Z"},
           {"sessionId":"s2","machineId":"m2","status":"SESSION_STATUS_IDLE","updatedAt":"2026-12-01T10:00:00Z"}
         ]}
        """, as: WatchResponse.self))
        w = w.apply(try decode("""
        {"removedMachineIds":["m1"]}
        """, as: WatchResponse.self))
        XCTAssertEqual(w.machines.map(\.machineId), ["m2"])
        XCTAssertEqual(Array(w.sessions.keys), ["s2"])
    }
}

final class ConnectTests: XCTestCase {
    func testEnvelopes() {
        let a = ConnectClient.envelope(flags: 0, payload: Data(#"{"a":1}"#.utf8))
        let b = ConnectClient.envelope(flags: 2, payload: Data("{}".utf8))
        var buf = a + b.prefix(3)
        let first = ConnectClient.nextEnvelope(&buf)
        XCTAssertEqual(first?.0, 0)
        XCTAssertEqual(first.map { String(decoding: $0.1, as: UTF8.self) }, #"{"a":1}"#)
        XCTAssertNil(ConnectClient.nextEnvelope(&buf)) // not all come yet
        buf += b.dropFirst(3)
        XCTAssertEqual(ConnectClient.nextEnvelope(&buf)?.0, 2)
        XCTAssertTrue(buf.isEmpty)
    }

    func testErrors() {
        let e = ConnectClient.error(from: Data("""
        {"code":"failed_precondition","message":"no room r1 here","details":[{"type":"aide.local.v1.ErrorReason","value":"x","debug":{"reason":"room_not_found","args":{"room":"r1"}}}]}
        """.utf8))
        XCTAssertEqual(e?.code, "failed_precondition")
        XCTAssertEqual(e?.reason, "room_not_found")
        XCTAssertEqual(e?.args["room"], "r1")
        XCTAssertEqual(ConnectClient.endError(Data(#"{"error":{"code":"unavailable","message":"x"}}"#.utf8))?.code, "unavailable")
        XCTAssertNil(ConnectClient.endError(Data("{}".utf8)))
    }

    /// 工单 #235: the core's internal text is never what the person reads.
    func testInternalTextNotShown() {
        XCTAssertTrue(looksInternal("c_wmexon2lzsr2bmydpo3n4uka has no inbox yet"))
        XCTAssertTrue(looksInternal("session s_1a2b3c4d_01j9xyz1234567890 failed"))
        XCTAssertTrue(looksInternal("sending: dial tcp 192.0.2.1:443: i/o timeout"))
        XCTAssertFalse(looksInternal("session s_1 has a turn in progress (running)"))
        XCTAssertFalse(humanError(ApiError(code: "internal", message: "c_wmexon2lzsr2bmydpo3n4uka has no inbox yet")).contains("c_"))
        XCTAssertEqual(humanError(ApiError(code: "failed_precondition", message: "no project p1 here")), "no project p1 here")
        XCTAssertNotEqual(humanError(ApiError(code: "permission_denied", message: "forbidden")), humanError(ApiError(code: "permission_denied", message: "forbidden"), forLogin: true))
        XCTAssertFalse(humanError(ApiError(code: "unavailable", message: "raw", reason: "no_host_online")).contains("raw"))
    }
}

/// What is tried again after its answer was lost keeps its id, so the machine does not take it twice.
final class SendKeyTests: XCTestCase {
    func testKeptUntilTaken() {
        var key = SendKey()
        let first = key.of("修一下登录")
        XCTAssertFalse(first.isEmpty)
        XCTAssertEqual(key.of("修一下登录"), first) // sent again as it was
        key.taken()
        XCTAssertNotEqual(key.of("修一下登录"), first) // said once more: a new message
    }

    func testAnotherTextIsAnotherMessage() {
        var key = SendKey()
        let first = key.of("m1", "p1", "claude", "修一下登录")
        XCTAssertNotEqual(key.of("m1", "p1", "claude", "修一下登录页"), first)
        XCTAssertNotEqual(key.of("m1", "p1", "codex", "修一下登录"), first)
    }
}

/// The session page's conversation (P2 batch 2): a reply grows as it is written and is then the written one, tools
/// get how they went, a question waits until resolved, failures are words, and events seen already are not again.
final class TimelineTests: XCTestCase {
    private func ev(_ json: String) throws -> SessionEvent {
        try ConnectClient.decoder.decode(SessionEvent.self, from: Data(json.utf8))
    }

    func testConversation() throws {
        var t = Timeline()
        t.add(try ev(#"{"seq":"1","userMessage":{"text":"修一下登录"}}"#))
        t.add(try ev(#"{"seq":"2","agentDraft":{"text":"好的，"}}"#))
        t.add(try ev(#"{"seq":"3","agentDraft":{"text":"我看看"}}"#))
        XCTAssertEqual(t.items.count, 2)
        if case let .agent(_, text, writing) = t.items[1] { XCTAssertEqual(text, "好的，我看看"); XCTAssertTrue(writing) } else { XCTFail() }
        t.add(try ev(#"{"seq":"4","agentMessage":{"text":"好的，我看看。"}}"#))
        if case let .agent(_, text, writing) = t.items[1] { XCTAssertEqual(text, "好的，我看看。"); XCTAssertFalse(writing) } else { XCTFail() }
        t.add(try ev(#"{"seq":"5","toolCall":{"callId":"c1","name":"Read","summary":"login.go"}}"#))
        t.add(try ev(#"{"seq":"6","toolResult":{"callId":"c1","summary":"120 lines","isError":false}}"#))
        if case let .tool(_, title, result, failed) = t.items[2] {
            XCTAssertEqual(title, "Read · login.go"); XCTAssertEqual(result, "120 lines"); XCTAssertFalse(failed)
        } else { XCTFail() }
        t.add(try ev(#"{"seq":"7","questionAsked":{"question":{"questionId":"q1","items":[{"id":"i1","text":"用哪个？","options":[{"label":"A"},{"label":"B"}]}]}}}"#))
        XCTAssertEqual(t.question?.questionId, "q1")
        t.add(try ev(#"{"seq":"8","questionResolved":{"questionId":"q1","resolution":"answered"}}"#))
        XCTAssertNil(t.question)
        t.add(try ev(#"{"seq":"9","turnCompleted":{"isError":true,"failure":{"kind":"FAILURE_KIND_QUOTA","message":"429 quota exceeded"}}}"#))
        if case let .note(_, text, bad) = t.items.last! { XCTAssertEqual(text, failureWords(Failure(kind: "FAILURE_KIND_QUOTA"))); XCTAssertTrue(bad); XCTAssertFalse(text.contains("429")) } else { XCTFail() }
        let n = t.items.count
        t.add(try ev(#"{"seq":"4","agentMessage":{"text":"again"}}"#)) // seen already
        XCTAssertEqual(t.items.count, n)
        XCTAssertEqual(t.lastSeq, 9)
    }

    /// A turn cut short in a tool call (工单 #323): what the call did is not known, and is not shown as done.
    func testCutShortInATool() throws {
        var t = Timeline()
        t.add(try ev(#"{"seq":"1","status":{"reason":"dsh_by_itself"}}"#))
        if case let .note(_, text, bad) = t.items[0] { XCTAssertTrue(text.contains("ACP")); XCTAssertFalse(bad) } else { XCTFail() }
        t.add(try ev(#"{"seq":"2","toolCall":{"callId":"c1","name":"bash","summary":"make"}}"#))
        t.add(try ev(#"{"seq":"3","toolResult":{"callId":"c1","summary":"ok"}}"#))
        t.add(try ev(#"{"seq":"4","toolCall":{"callId":"c2","name":"bash","summary":"make install"}}"#))
        t.add(try ev(#"{"seq":"5","turnCompleted":{"isError":true,"failure":{"kind":"FAILURE_KIND_AGENT_CRASHED"}}}"#))
        let results = t.items.compactMap { item -> String? in if case let .tool(_, _, result, _) = item { return result } else { return nil } }
        XCTAssertEqual(results.first, "ok")
        XCTAssertTrue(["Result unknown", "结果未知"].contains(results.last ?? ""))
    }

    func testDraftFinalizationAndQuestionQueue() throws {
        var t = Timeline()
        t.add(try ev(#"{"seq":"1","agentDraft":{"text":"part 1"}}"#))
        t.add(try ev(#"{"seq":"2","toolCall":{"callId":"c1","name":"Bash","summary":"ls"}}"#))
        if case let .agent(_, text, writing) = t.items[0] {
            XCTAssertEqual(text, "part 1")
            XCTAssertFalse(writing)
        } else { XCTFail() }
        t.add(try ev(#"{"seq":"3","agentDraft":{"text":"part 2"}}"#))
        t.add(try ev(#"{"seq":"4","turnCompleted":{"isError":false}}"#))
        if case let .agent(_, text, writing) = t.items[2] {
            XCTAssertEqual(text, "part 2")
            XCTAssertFalse(writing)
        } else { XCTFail() }
        t.add(try ev(#"{"seq":"5","questionAsked":{"question":{"questionId":"q1","items":[]}}}"#))
        t.add(try ev(#"{"seq":"6","questionAsked":{"question":{"questionId":"q2","items":[]}}}"#))
        XCTAssertEqual(t.question?.questionId, "q1")
        t.add(try ev(#"{"seq":"7","questionResolved":{"questionId":"q1"}}"#))
        XCTAssertEqual(t.question?.questionId, "q2")
        // Stale snapshot (seq 4 < lastSeq 7) must not wipe live pending question q2.
        t.syncPending(nil, snapshotSeq: 4)
        XCTAssertEqual(t.question?.questionId, "q2")
        // Up-to-date snapshot (seq 7 >= lastSeq 7) with nil pending clears stale question.
        t.syncPending(nil, snapshotSeq: 7)
        XCTAssertNil(t.question)
    }

    func testSetWakeResponseDecoding() throws {
        let res = try ConnectClient.decoder.decode(SetWakeResponse.self, from: Data("""
        {"wake":{"name":"hermes","url":"https://hook.example/a","state":"on"},
         "check":{"ok":false,"status":401,"reason":"unauthorized","step":"http","target":"hook.example"},
         "signingSecret":"whsec_test123"}
        """.utf8))
        XCTAssertEqual(res.wake?.name, "hermes")
        XCTAssertEqual(res.check?.ok, false)
        XCTAssertEqual(res.check?.status, 401)
        XCTAssertEqual(res.signingSecret, "whsec_test123")
    }
}

/// A conversation is kept at its end while the reader is there, and only then (as the Android app's FollowEndTest).
final class FollowEndTests: XCTestCase {
    func testLeftWhereTheReaderScrolledBack() {
        let end = FollowEnd()
        end.moved(top: 0, below: -300) // a few rows
        end.moved(top: 0, below: 900) // many come at once: to the end with them
        XCTAssertTrue(end.on)
        end.moved(top: -884, below: 16)
        end.moved(top: -884, below: 60) // a reply grows
        XCTAssertTrue(end.on)
        end.moved(top: -928, below: 16)
        end.moved(top: -700, below: 244) // scrolled back
        XCTAssertFalse(end.on)
        end.moved(top: -700, below: 400) // it grows on
        end.moved(top: -800, below: 300) // on the way down, not there yet
        XCTAssertFalse(end.on)
        end.moved(top: -1084, below: 16)
        XCTAssertTrue(end.on)
    }

    func testOwnMessageGoesToTheEnd() {
        let end = FollowEnd()
        end.moved(top: -500, below: 16)
        end.moved(top: -100, below: 416)
        XCTAssertFalse(end.on)
        end.resume()
        XCTAssertTrue(end.on)
    }
}

/// The Bot page (P2 batch 4): who is a personal agent, a delivery in words (never a raw reason, 工单 #235), and which
/// of the owner's messages can be sent again or taken back (工单 #233).
final class BotTests: XCTestCase {
    func testPersonalAgents() {
        let cs = [
            Client(grantId: "g1", clientId: "c1", label: "Hermes Agent", online: true),
            Client(grantId: "g2", clientId: "c2", label: "Claude on workstation"),
            Client(grantId: "g3", clientId: "c3", label: "client@workstation"),
            Client(grantId: "g4", clientId: "c4", label: "Muse", category: "personal"),
            Client(grantId: "g5", clientId: "c5", label: "Codex", category: "local"),
            Client(grantId: "g6", clientId: "c6", label: "OpenClaw", revoked: true),
        ]
        XCTAssertEqual(personalAgents(cs, machineNames: ["workstation"]).map(\.clientId), ["c1", "c4"])
    }

    func testDeliveries() {
        let raw = deliveryWords(RoomDelivery(state: "ROOM_DELIVERY_STATE_FAILED", reason: "c_wmexon2lzsr2bmydpo3n4uka has no inbox yet"), name: "Hermes")
        XCTAssertTrue(raw.bad)
        XCTAssertFalse(raw.text.contains("c_"))
        let words = "没送到 Hermes：它那边的 Aide 还收不了消息（多半要更新）。更新后可以重发。"
        XCTAssertEqual(deliveryWords(RoomDelivery(state: "ROOM_DELIVERY_STATE_FAILED", reason: words), name: "Hermes").text, words)
        XCTAssertFalse(deliveryWords(RoomDelivery(state: "ROOM_DELIVERY_STATE_REPLIED"), name: "Hermes").bad)

        let failed = RoomMessage(messageId: "m1", from: "owner", deliveries: [RoomDelivery(state: "ROOM_DELIVERY_STATE_FAILED")])
        XCTAssertTrue(reachedNobody(failed))
        XCTAssertTrue(resendable(failed))
        let half = RoomMessage(messageId: "m2", from: "owner", deliveries: [RoomDelivery(state: "ROOM_DELIVERY_STATE_FAILED"), RoomDelivery(state: "ROOM_DELIVERY_STATE_SENT")])
        XCTAssertFalse(reachedNobody(half))
        XCTAssertTrue(resendable(half))
        XCTAssertFalse(reachedNobody(RoomMessage(messageId: "m3", from: "c:c1", deliveries: [RoomDelivery(state: "ROOM_DELIVERY_STATE_FAILED")])))
    }
}

/// The iPad's columns (P3, design/232-ipad): the inspector beside a session only where the conversation keeps its room.
final class PadTests: XCTestCase {
    func testInspector() {
        XCTAssertTrue(PadLayout.inspectorShown(width: 1366 - 240 - 340)) // 12.9" landscape: detail 786
        XCTAssertFalse(PadLayout.inspectorShown(width: 834 - 340))         // portrait: two columns, no inspector
        XCTAssertEqual(PadRoot.Section.allCases.map { String($0.key.character) }, ["1", "2", "3", "4", "5"])
    }
}

/// The Motion switch: on for who never touched it, unless the phone asks for less; the owner's own choice rules.
final class MotionTests: XCTestCase {
    func testWhoRules() {
        XCTAssertTrue(Motion.on(chosen: nil, reduced: false))
        XCTAssertFalse(Motion.on(chosen: nil, reduced: true))
        XCTAssertTrue(Motion.on(chosen: true, reduced: true))
        XCTAssertFalse(Motion.on(chosen: false, reduced: false))
    }
}
