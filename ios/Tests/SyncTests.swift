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

    private func status(_ json: String) throws -> Desktop.Status {
        try SSHBridge.decode(Data(json.utf8))
    }

    private var root: URL {
        let url = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        addTeardownBlock { try? FileManager.default.removeItem(at: url) }
        return url
    }

    private func inode(_ url: URL) throws -> Int {
        try XCTUnwrap(FileManager.default.attributesOfItem(atPath: url.path)[.systemFileNumber] as? Int)
    }

    func testOneReplyCarriesLayoutAndStatus() throws {
        let status: Desktop.Status = try SSHBridge.decode(reply(layout))
        XCTAssertTrue(status.synced)
        let desktop = try XCTUnwrap(status.layout(previous: nil))
        XCTAssertEqual(desktop.tabs.map(\.name), ["Work"])
        XCTAssertEqual(desktop.session(0)?.title, "Fix tabs")
        XCTAssertEqual(desktop.signal(0, seen: [:]).kind, .waiting)
    }

    func testSubagentCountsAndWorkingDotMatchDesktopSemantics() throws {
        let splitLayout = #"{"current":0,"tabs":[["Work",{"Split":{"horizontal":true,"ratio":0.5,"first":{"Pane":0},"second":{"Pane":1}}},0,false]],"panes":{"0":{"agent":"p1","cwd":"/tmp"},"1":{"agent":"p2","cwd":"/tmp"}}}"#
        let json = #"{"ok":{"sessions":[{"id":"p1","title":"Main","cwd":"/tmp","state":"idle","updated":5},{"id":"p2","title":"Side","cwd":"/tmp","state":"idle","updated":5}],"children":{"p1":{"count":2,"running":["c1"]},"p2":{"count":1,"running":["c2","c3"]}},"indicators":{"c1":{"state":"waiting_other","runtime":"running","updated":5},"c2":{"state":"waiting_user","runtime":"idle","updated":4},"c3":{"state":"waiting_other","runtime":"running","updated":5}},"workspace":"\#(splitLayout.replacingOccurrences(of: "\"", with: "\\\""))","workspace_hash":"h2"}}"#
        let desktop = try XCTUnwrap(try status(json).layout(previous: nil))
        XCTAssertEqual(desktop.subagents(0), Desktop.SubagentSummary(count: 2, working: false))
        XCTAssertEqual(desktop.subagents(1), Desktop.SubagentSummary(count: 1, working: true))
        XCTAssertEqual(desktop.subagents(desktop.tabs[0]), Desktop.SubagentSummary(count: 3, working: true))
        XCTAssertEqual(Set(desktop.runningChildren), Set(["c1", "c2", "c3"]))
        let cleared = try status(#"{"ok":{"sessions":[],"children":{},"workspace_hash":"h2","workspace_unchanged":true}}"#)
        let next = try XCTUnwrap(cleared.layout(previous: desktop))
        XCTAssertEqual(next.subagents(0), Desktop.SubagentSummary(count: 0, working: false))
    }

    func testLiveActivityFormattingMatchesDesktop() throws {
        let payload = Data(#"{"subagents":[{"id":"a1","name":"Opus","task":"  Fix\n\tbug  ","started":1000}],"tools":[{"name":"Job","task":"cargo test","started":2000}],"waiting_for":["Opus","Astra"]}"#.utf8)
        let activity = try JSONDecoder().decode(LiveActivity.self, from: payload)
        XCTAssertFalse(activity.isEmpty)
        XCTAssertEqual(activity.runningSubagents.first?.summary, "Fix  bug")
        XCTAssertEqual(activity.waitingText, "Waiting for Opus and Astra")
        let duplicate = try JSONDecoder().decode(LiveActivity.self, from: Data(#"{"waiting_for":["Opus","Opus"]}"#.utf8))
        XCTAssertEqual(duplicate.waitingText, "Waiting for 2 subagents")
        let single = try JSONDecoder().decode(LiveActivity.self, from: Data(#"{"waiting_for":["Astra"]}"#.utf8))
        XCTAssertEqual(single.waitingText, "Waiting for Astra")
        XCTAssertEqual(LiveActivity.elapsed(42), "42s")
        XCTAssertEqual(LiveActivity.elapsed(125), "2m 5s")
        XCTAssertEqual(LiveActivity.elapsed(3661), "1h 1m 1s")
    }

    func testOlderHostsOmitTheLayoutButUnsavedDesktopsSendNull() throws {
        let legacy: Desktop.Status = try SSHBridge.decode(reply(nil))
        XCTAssertFalse(legacy.synced)
        let unsaved = try status(#"{"ok":{"sessions":[],"workspace":null,"workspace_hash":null}}"#)
        XCTAssertTrue(unsaved.synced)
        XCTAssertNil(try unsaved.layout(previous: nil))
    }

    func testUnchangedWorkspaceReusesThePreviousLayoutWithFreshStatus() throws {
        let first = try status(#"{"ok":{"sessions":[],"workspace_hash":"h1","workspace":"{\"current\":0,\"tabs\":[[\"Work\",{\"Pane\":0},0,false]],\"panes\":{\"0\":{\"agent\":\"abc12345\",\"cwd\":\"/tmp\"}}}"}}"#)
        let previous = try XCTUnwrap(first.layout(previous: nil))
        XCTAssertEqual(previous.hash, "h1")
        let poll = try status(#"{"ok":{"sessions":[{"id":"abc12345","title":"Renamed","cwd":"/tmp","state":"idle","updated":9}],"workspace_hash":"h1","workspace_unchanged":true}}"#)
        XCTAssertTrue(poll.synced)
        let next = try XCTUnwrap(poll.layout(previous: previous))
        XCTAssertEqual(next.tabs.map(\.name), ["Work"])
        XCTAssertEqual(next.session(0)?.title, "Renamed")
        XCTAssertEqual(next.hash, "h1")
    }

    func testLaunchCacheIsPerServerAndSkipsUnchangedWrites() throws {
        let root = root
        let mac = Server(host: "mac", port: 22, user: "theo", hostKey: "ssh-ed25519 A")
        var other = mac
        other.hostKey = "ssh-ed25519 B"
        let hello = try JSONDecoder().decode(Hello.self, from: Data(#"{"protocol":1,"cwd":"/srv","models":{"enabled":["astra"],"default":"astra"},"plugins":["pr-cockpit"]}"#.utf8))
        let cache = LaunchCache(mac, root: root)
        cache.save(hello, as: "hello.json")
        var full = try JSONSerialization.jsonObject(with: reply(layout)) as! [String: [String: Any]]
        full["ok"]!["workspace_hash"] = "h1"
        let changed = try JSONSerialization.data(withJSONObject: full)
        cache.save(desktop: try SSHBridge.decode(changed), reply: changed)
        let workspace = cache.files.directory.appending(path: "workspace.json")
        let status = cache.files.directory.appending(path: "status.json")
        let saved = (try inode(workspace), try inode(status))
        let same = Data(#"{"ok":{"sessions":[{"id":"abc12345","title":"Fix tabs","cwd":"/tmp","state":"idle","updated":5}],"workspace_hash":"h1","workspace_unchanged":true}}"#.utf8)
        cache.save(desktop: try SSHBridge.decode(same), reply: same)
        XCTAssertEqual(try inode(workspace), saved.0)
        XCTAssertNotEqual(try inode(status), saved.1)
        let written = try inode(status)
        cache.save(desktop: try SSHBridge.decode(same), reply: same)
        XCTAssertEqual(try inode(status), written)
        let restored = LaunchCache(mac, root: root)
        XCTAssertEqual(restored.hello?.plugins, ["pr-cockpit"])
        let desktop = try XCTUnwrap(restored.desktop)
        XCTAssertEqual(desktop.hash, "h1")
        XCTAssertEqual(desktop.signal(0, seen: [:]).kind, .idle)
        XCTAssertEqual(desktop.session(0)?.title, "Fix tabs")
        XCTAssertNil(LaunchCache(other, root: root).hello)
        XCTAssertNil(LaunchCache(other, root: root).desktop)
    }

    private func transcript(_ seqs: [Int64], from base: Transcript = Transcript()) throws -> Transcript {
        var result = base
        let events = seqs.map { #"{"seq":\#($0),"kind":"user","body":"message \#($0)"}"# }.joined(separator: ",")
        result.apply(try JSONDecoder().decode(Snapshot.self, from: Data(#"{"sessions":[],"events":{"a":[\#(events)]}}"#.utf8)), for: "a")
        return result
    }

    func testTranscriptsPersistAcrossLaunchesAndEvictTheOldest() throws {
        let disk = DiskCache("chats", limit: 2, root: root)
        var cache = TranscriptCache(disk: disk)
        for agent in ["one", "two", "three"] {
            cache[agent] = try transcript([1, 2])
            TranscriptCache.writes.sync {}
            Thread.sleep(forTimeInterval: 0.02)
        }
        let file = disk.directory.appending(path: "three.json")
        let written = try inode(file)
        cache["three"] = try transcript([], from: cache["three"]!)
        TranscriptCache.writes.sync {}
        XCTAssertEqual(try inode(file), written)
        cache["three"] = try transcript([3], from: cache["three"]!)
        TranscriptCache.writes.sync {}
        XCTAssertNotEqual(try inode(file), written)
        let reset = try inode(file)
        cache["three"] = try transcript([10, 11, 12])
        TranscriptCache.writes.sync {}
        XCTAssertNotEqual(try inode(file), reset)
        var relaunched = TranscriptCache(disk: disk)
        XCTAssertNil(relaunched["one"])
        XCTAssertEqual(relaunched["two"]?.events.map(\.body), ["message 1", "message 2"])
        XCTAssertEqual(relaunched["three"]?.cursor, 12)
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

    private final class Link: BridgeLink, @unchecked Sendable {
        var isActive = true
        var fails = false
        var closed = false
        var onExchange: (() -> Void)?
        var lines: [String] = []
        var timeouts: [Int64] = []

        func exchange(_ line: Data, timeout: Int64) throws -> Data {
            lines.append(String(decoding: line, as: UTF8.self))
            timeouts.append(timeout)
            onExchange?()
            if fails || closed { throw Problem("SSH disconnected.") }
            return line
        }

        func close() { closed = true }
    }

    private final class Links: @unchecked Sendable {
        var opened: [Link] = []
    }

    func testOnlyReadsReconnectOnceWhenAReusedConnectionFails() async throws {
        let links = Links()
        let bridge = SSHBridge(server: Server()) { _ in
            let link = Link()
            links.opened.append(link)
            return link
        }
        _ = try await bridge.request(Data("warm".utf8))
        links.opened[0].fails = true
        let read = try await bridge.request(Data("read".utf8), retryStale: true)
        XCTAssertEqual(String(decoding: read, as: UTF8.self), "read")
        XCTAssertEqual(links.opened.count, 2)
        XCTAssertEqual(links.opened[0].lines, ["warm", "read"])
        XCTAssertEqual(links.opened[1].lines, ["read"])
        links.opened[1].fails = true
        do { _ = try await bridge.request(Data("send".utf8)); XCTFail("mutations never retry") } catch {}
        XCTAssertEqual(links.opened.count, 2)
        XCTAssertEqual(links.opened[1].lines, ["read", "send"])
    }

    func testFirstReadAfterResumeFailsFastThenNormalTimeoutsReturn() async throws {
        let links = Links()
        let bridge = SSHBridge(server: Server()) { _ in
            let link = Link()
            links.opened.append(link)
            return link
        }
        _ = try await bridge.request(Data("warm".utf8), retryStale: true, fastResume: true)
        bridge.markResumed()
        _ = try await bridge.request(Data("poll".utf8), retryStale: true, fastResume: true)
        _ = try await bridge.request(Data("poll".utf8), retryStale: true, fastResume: true)
        bridge.markResumed()
        _ = try await bridge.request(Data("slow".utf8), retryStale: true)
        XCTAssertEqual(links.opened[0].timeouts, [20, 4, 20, 20])
        links.opened[0].onExchange = { bridge.dropConnection() }
        let afterMove = try await bridge.request(Data("moved".utf8), retryStale: true, fastResume: true)
        XCTAssertTrue(links.opened[0].closed)
        XCTAssertEqual(String(decoding: afterMove, as: UTF8.self), "moved")
        XCTAssertEqual(links.opened.count, 2)
        links.opened[1].onExchange = { bridge.disconnect() }
        do { _ = try await bridge.request(Data("after-disconnect".utf8), retryStale: true); XCTFail("disconnect cancels retries") } catch {}
        XCTAssertTrue(links.opened[1].closed)
        XCTAssertEqual(links.opened.count, 2)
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
