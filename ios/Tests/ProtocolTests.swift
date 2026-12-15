import XCTest
@testable import Plywake

final class ProtocolTests: XCTestCase {
    func testWindowAndLiveTail() throws {
        let initial = #"{"sessions":[],"head":{"a":15},"older":{"a":true},"events":{"a":[{"seq":8,"kind":"user","body":"hello","data":[]},{"seq":9,"kind":"shell","body":"pwd","tool_id":"t"},{"seq":12,"kind":"delta","body":"One"}]}}"#
        let tail = #"{"sessions":[],"events":{"a":[{"seq":15,"kind":"delta","body":"duplicate"},{"seq":16,"kind":"delta","body":" two"},{"seq":18,"kind":"shell_end","body":"","tool_id":"t","tool_ms":45}]}}"#
        let final = #"{"sessions":[],"events":{"a":[{"seq":20,"kind":"assistant","body":"One two."},{"seq":21,"kind":"end","body":""}]}}"#
        var transcript = Transcript()
        for json in [initial, tail, tail] {
            transcript.apply(try JSONDecoder().decode(Snapshot.self, from: Data(json.utf8)), for: "a")
        }
        XCTAssertEqual(transcript.stream, "One two")
        XCTAssertEqual(transcript.events.last?.tool_ms, 45)
        transcript.apply(try JSONDecoder().decode(Snapshot.self, from: Data(final.utf8)), for: "a")
        XCTAssertEqual(transcript.stream, "")
        XCTAssertEqual(transcript.events.map(\.seq), [8, 9, 20])
        XCTAssertTrue(transcript.older)
        XCTAssertEqual(transcript.cursor, 21)
    }

    func testRetryReusesReceiptAndFiles() throws {
        let file = FileRef(path: "/media/abc.png", source: nil, name: "abc.png", mime: "image/png")
        let send = Delivery(key: "stable", agent: "a", text: "--stop", cwd: "/tmp", model: "astra", effort: "auto", steer: false, attachments: [file])
        let retry = try JSONDecoder().decode(Delivery.self, from: JSONEncoder().encode(send))
        XCTAssertEqual(retry.request as NSDictionary, send.request as NSDictionary)
        XCTAssertEqual(retry.request["args"] as? [String], ["a", "--queue", "--", "--stop"])
        XCTAssertThrowsError(try retry.validate(.init(id: "b", key: "stable", accepted: true)))
        XCTAssertThrowsError(try retry.validate(.init(id: "a", key: "other", accepted: true)))
        XCTAssertEqual(try retry.validate(.init(id: "a", key: "stable", accepted: true)), "a")
    }

    func testLiveBridge() async throws {
        guard Server.preset.host == "127.0.0.1" else { throw XCTSkip("Needs a paired loopback test server") }
        let bridge = SSHBridge(server: .preset)
        let info = try await bridge.hello()
        XCTAssertFalse(info.models.enabled.isEmpty)
        let page = try await bridge.sessions(query: "", parent: nil)
        let id = try XCTUnwrap(page.rows.first?.id)
        var transcript = Transcript()
        transcript.apply(try await bridge.snapshot(id, after: 0), for: id)
        let cursor = transcript.cursor
        XCTAssertGreaterThan(cursor, 0)
        transcript.apply(try await bridge.snapshot(id, after: cursor), for: id)
        XCTAssertGreaterThanOrEqual(transcript.cursor, cursor)
        if let tool = transcript.events.first(where: { $0.tool }) {
            let _: History = try await bridge.call(["op": "transcript", "agent": id, "tool": tool.seq])
        }
    }
}
