import XCTest
@testable import Ply

final class SyncTests: XCTestCase {
    private let layout = #"{"current":0,"tabs":[["Work",{"Pane":0},0,false]],"panes":{"0":{"agent":"abc12345","cwd":"/tmp"}}}"#

    private func reply(_ workspace: String?) throws -> Data {
        var ok: [String: Any] = ["sessions": [["id": "abc12345", "title": "Fix tabs", "cwd": "/tmp", "state": "running", "updated": 5]],
                                 "indicators": ["abc12345": ["state": "waiting_user", "runtime": "running", "updated": 5]],
                                 "events": [String: Any]()]
        if let workspace { ok["workspace"] = workspace }
        return try JSONSerialization.data(withJSONObject: ["ok": ok])
    }

    func testOneReplyCarriesLayoutAndStatus() throws {
        let status: Desktop.Status = try SSHBridge.decode(reply(layout))
        XCTAssertTrue(status.synced)
        let desktop = try XCTUnwrap(status.layout(previous: nil))
        XCTAssertEqual(desktop.tabs.map(\.name), ["Work"])
        XCTAssertEqual(desktop.session(0)?.title, "Fix tabs")
        XCTAssertEqual(desktop.signal(0, seen: [:]).kind, .waiting)
        XCTAssertEqual(try Desktop.restore(reply(layout))?.session(0)?.title, "Fix tabs")
    }

    func testOlderHostsOmitTheLayoutButUnsavedDesktopsSendNull() throws {
        let legacy: Desktop.Status = try SSHBridge.decode(reply(nil))
        XCTAssertFalse(legacy.synced)
        let unsaved: Desktop.Status = try SSHBridge.decode(Data(#"{"ok":{"sessions":[],"workspace":null}}"#.utf8))
        XCTAssertTrue(unsaved.synced)
        XCTAssertNil(try unsaved.layout(previous: nil))
    }

    func testLaunchCacheIsPerServer() throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let mac = Server(host: "mac", port: 22, user: "theo", hostKey: "ssh-ed25519 A")
        var other = mac
        other.hostKey = "ssh-ed25519 B"
        let hello = try JSONDecoder().decode(Hello.self, from: Data(#"{"protocol":1,"cwd":"/srv","models":{"enabled":["astra"],"default":"astra"},"plugins":["pr-cockpit"]}"#.utf8))
        LaunchCache(mac, root: root).save(hello: hello)
        LaunchCache(mac, root: root).save(desktop: try reply(layout))
        let cached = LaunchCache(mac, root: root)
        XCTAssertEqual(cached.hello?.cwd, "/srv")
        XCTAssertEqual(cached.hello?.plugins, ["pr-cockpit"])
        XCTAssertEqual(try cached.desktop.flatMap(Desktop.restore)?.tabs.count, 1)
        XCTAssertNil(LaunchCache(other, root: root).hello)
        XCTAssertNil(LaunchCache(other, root: root).desktop)
    }

    func testTranscriptCacheKeepsTheMostRecentChats() {
        var cache = TranscriptCache(limit: 2)
        cache["a"] = Transcript()
        cache["b"] = Transcript()
        cache["a"] = Transcript()
        cache["c"] = Transcript()
        XCTAssertNotNil(cache["a"])
        XCTAssertNil(cache["b"])
        XCTAssertNotNil(cache["c"])
        cache["a"] = nil
        cache["d"] = Transcript()
        XCTAssertNotNil(cache["c"])
        XCTAssertNotNil(cache["d"])
    }

    private final class Box: @unchecked Sendable {
        var ran = false
        var released = false
    }

    func testCancelledQueuedRequestNeverRuns() async throws {
        let lane = SerialLane("test")
        let gate = DispatchSemaphore(value: 0)
        let started = expectation(description: "first request is on the wire")
        let box = Box()
        let first = Task { try await lane.run { () -> Int in started.fulfill(); gate.wait(); return 1 } }
        await fulfillment(of: [started], timeout: 2)
        let queued = Task { try await lane.run { () -> Int in box.ran = true; return 2 } }
        try await Task.sleep(for: .milliseconds(50))
        DispatchQueue.global().asyncAfter(deadline: .now() + 1) { box.released = true; gate.signal() }
        queued.cancel()
        do { _ = try await queued.value; XCTFail("expected cancellation") } catch is CancellationError {}
        XCTAssertFalse(box.released)
        let value = try await first.value
        XCTAssertEqual(value, 1)
        let next = try await lane.run { 3 }
        XCTAssertEqual(next, 3)
        XCTAssertFalse(box.ran)
    }

    func testCancellingAnInFlightRequestReturnsImmediately() async throws {
        let lane = SerialLane("test")
        let gate = DispatchSemaphore(value: 0)
        let started = expectation(description: "request is on the wire")
        let box = Box()
        let slow = Task { try await lane.run { () -> Int in started.fulfill(); gate.wait(); return 1 } }
        await fulfillment(of: [started], timeout: 2)
        DispatchQueue.global().asyncAfter(deadline: .now() + 1) { box.released = true; gate.signal() }
        slow.cancel()
        do { _ = try await slow.value; XCTFail("expected cancellation") } catch is CancellationError {}
        XCTAssertFalse(box.released)
        let next = try await lane.run { 2 }
        XCTAssertEqual(next, 2)
        XCTAssertTrue(box.released)
    }
}
