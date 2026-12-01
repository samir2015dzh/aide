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
        XCTAssertTrue(looksInternal("sending: dial tcp 10.0.0.1:443: i/o timeout"))
        XCTAssertFalse(looksInternal("session s_1 has a turn in progress (running)"))
        XCTAssertFalse(humanError(ApiError(code: "internal", message: "c_wmexon2lzsr2bmydpo3n4uka has no inbox yet")).contains("c_"))
        XCTAssertEqual(humanError(ApiError(code: "failed_precondition", message: "no project p1 here")), "no project p1 here")
    }
}
