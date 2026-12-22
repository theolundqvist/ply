import XCTest
@testable import Ply

final class ToolViewTests: XCTestCase {
    private let turn = [
        #"{"seq":1,"kind":"user","body":"Ship it","data":[{"path":"/m/spec.png"}]}"#,
        #"{"seq":2,"kind":"assistant","body":"Checking","calls":1}"#,
        #"{"seq":3,"kind":"shell","body":"ls","tool_id":"s"}"#,
        #"{"seq":4,"kind":"media","body":"chart.png","data":{"path":"/m/chart.png"}}"#,
        #"{"seq":5,"kind":"tool_call","body":"read","tool_id":"r"}"#,
        #"{"seq":6,"kind":"user","body":"done","sender":"Job"}"#,
        #"{"seq":7,"kind":"assistant","body":"Halfway","calls":1,"previous_reply":2}"#,
        #"{"seq":8,"kind":"shell","body":"make","tool_id":"m"}"#,
        #"{"seq":9,"kind":"assistant","body":"Shipped","previous_reply":7}"#,
        #"{"seq":10,"kind":"end","body":"","previous_reply":9}"#,
        #"{"seq":11,"kind":"error","body":"Late failure"}"#,
    ]

    private func apply(_ events: some Sequence<String>, to transcript: inout Transcript) throws {
        let json = #"{"sessions":[],"events":{"a":["# + events.joined(separator: ",") + "]}}"
        transcript.apply(try JSONDecoder().decode(Snapshot.self, from: Data(json.utf8)), for: "a")
    }

    private func shape(_ rows: [Transcript.Row]) -> [[Int64]] {
        rows.map { $0.work.isEmpty ? [$0.event.seq] : $0.work.map(\.seq) }
    }

    func testEachLevelFoldsOnlyItsOwnWork() throws {
        var t = Transcript()
        try apply(turn, to: &t)
        for view in [ToolView.full, .inputs, .calls] {
            XCTAssertEqual(shape(t.rows(view)), [[1], [2], [3], [4], [5], [6], [7], [8], [9], [11]])
        }
        XCTAssertEqual(shape(t.rows(.grouped)), [[1], [2], [3, 5], [4], [6], [7], [8], [9], [11]])
        XCTAssertEqual(shape(t.rows(.quiet)), [[1], [2, 3, 5, 6, 7, 8], [4], [9], [11]])
        let answers = t.rows(.answers)
        XCTAssertEqual(shape(answers), [[1], [2, 3, 5, 6, 7, 8], [4], [9], [11]])
        XCTAssertEqual(answers[1].summary, "3 tool calls · 2 updates · 1 job wake")
    }

    func testQuietFoldsAgentMessagesWithToolCalls() throws {
        var t = Transcript()
        try apply(turn.prefix(5) + [#"{"seq":6,"kind":"user","body":"Review done","sender":"Build review"}"#], to: &t)
        let rows = t.rows(.quiet)
        XCTAssertEqual(shape(rows), [[1], [2, 3, 5, 6], [4]])
        XCTAssertEqual(rows[1].summary, "2 tool calls · 1 update · 1 agent message")
    }

    func testLiveNoteBelongsToCurrentRunAndClearsOnReply() throws {
        func session(_ state: String, _ started: Int) throws -> Session {
            let json = #"{"id":"a","title":"A","state":"\#(state)","cwd":"/","updated":20,"started":\#(started)}"#
            return try JSONDecoder().decode(Session.self, from: Data(json.utf8))
        }
        let active = try session("running", 10)
        var t = Transcript()
        try apply([
            #"{"seq":1,"kind":"assistant","time":10,"body":"Checking","reply_phase":"progress"}"#,
            #"{"seq":2,"kind":"shell","time":11,"body":"test"}"#
        ], to: &t)
        XCTAssertEqual(t.liveProgress(.answers, session: active)?.body, "Checking")
        XCTAssertEqual(t.liveProgress(.quiet, session: active)?.body, "Checking")
        XCTAssertNil(t.liveProgress(.answers, session: try session("idle", 10)))
        XCTAssertNil(t.liveProgress(.answers, session: try session("running", 12)))
        try apply([#"{"seq":3,"time":12,"kind":"delta","body":"Testing","reply_phase":"progress"}"#], to: &t)
        XCTAssertEqual(t.liveProgress(.answers, session: active)?.body, "Testing")
        try apply([#"{"seq":4,"time":13,"kind":"delta","body":"Done","reply_phase":"reply"}"#], to: &t)
        XCTAssertNil(t.liveProgress(.answers, session: active))
        XCTAssertEqual(t.visibleStream(.answers).map(\.body), ["Done"])
    }

    func testQuietFoldsProgressOnlyOnceItLeavesTheLiveSlot() throws {
        let session = Session.livePlaceholder(id: "a", title: "A", cwd: "/", started: 10, parent: nil)
        var t = Transcript()
        let rows = Transcript.Rows()
        try apply([#"{"seq":1,"time":10,"kind":"assistant","body":"Found it","reply_phase":"progress"}"#], to: &t)
        let live = t.liveProgress(.quiet, session: session)
        XCTAssertEqual(live?.body, "Found it")
        XCTAssertTrue(rows(t, .quiet, live: live?.seq).isEmpty)
        // Stopping without another event must invalidate the rows cache too.
        XCTAssertEqual(rows(t, .quiet, live: nil).first?.work.map(\.seq), [1])
        try apply([#"{"seq":2,"time":11,"kind":"assistant","body":"Found it","reply_phase":"reply"}"#], to: &t)
        XCTAssertNil(t.liveProgress(.quiet, session: session))
        let finished = rows(t, .quiet, live: nil)
        XCTAssertEqual(finished.first?.work.map(\.seq), [1])
        XCTAssertEqual(finished.filter { $0.work.isEmpty }.map(\.event.seq), [2])
        XCTAssertEqual(shape(t.rows(.answers)), [[2]])
    }

    func testReplySurvivesContinuedWorkAndMixedStreaming() throws {
        var t = Transcript()
        try apply([
            #"{"seq":1,"kind":"delta","body":"Looking","reply_phase":"progress"}"#,
            #"{"seq":2,"kind":"delta","body":"It is ","reply_phase":"reply"}"#,
            #"{"seq":3,"kind":"delta","body":"online.","reply_phase":"reply"}"#,
            #"{"seq":4,"kind":"delta","body":"Testing","reply_phase":"progress"}"#
        ], to: &t)
        XCTAssertEqual(t.visibleStream(.answers).map(\.body), ["It is online."])
        XCTAssertEqual(t.visibleStream(.quiet).map(\.body), ["It is online."])
        XCTAssertEqual(t.visibleStream(.grouped).map(\.body), ["Looking", "It is online.", "Testing"])
        try apply([
            #"{"seq":5,"kind":"assistant","body":"It is online.","calls":1,"reply_phase":"reply"}"#,
            #"{"seq":6,"kind":"shell","body":"test"}"#,
            #"{"seq":7,"kind":"assistant","body":"Testing","reply_phase":"progress","previous_reply":5}"#,
            #"{"seq":8,"kind":"end","body":"","previous_reply":7}"#
        ], to: &t)
        XCTAssertTrue(t.stream.isEmpty)
        XCTAssertEqual(t.rows(.answers).filter { $0.work.isEmpty }.map(\.event.body), ["It is online."])
    }

    func testLevelsPersistAsDefaultAndPerChatOverride() throws {
        let suite = UUID().uuidString
        let store = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { store.removePersistentDomain(forName: suite) }
        let tools = ToolVisibility(store: store)
        XCTAssertEqual(tools.level(for: "a"), .quiet)
        tools.defaultLevel = .answers
        tools.chats["a"] = .full
        let restored = ToolVisibility(store: store)
        XCTAssertEqual(restored.level(for: "a"), .full)
        XCTAssertEqual(restored.level(for: "b"), .answers)
        XCTAssertEqual(restored.level(for: nil), .answers)
        restored.chats["a"] = nil
        XCTAssertEqual(ToolVisibility(store: store).level(for: "a"), .answers)
    }
}
