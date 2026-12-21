import XCTest
@testable import Ply

final class ProtocolTests: XCTestCase {
    func testNewPaneKeepsItsTabThroughRetryAndDesktopSave() throws {
        let suite = UUID().uuidString
        let store = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { store.removePersistentDomain(forName: suite) }
        let layout = try Desktop.decode(#"""
        {"current":0,"tabs":[["Work",{"Pane":0},0,false],["Work",{"Pane":-1},-1,false]],
         "panes":{"0":{"agent":"","cwd":"/tmp"},"-1":{"agent":"abc12345","cwd":"/tmp"}}}
        """#)
        func draft(_ split: PaneSplit? = nil, pane: Int? = nil) -> ChatDraft {
            ChatDraft(server: Server(), agent: nil, pane: pane, split: split, cwd: "/tmp", project: nil, store: store)
        }
        let split = draft(layout.splitTarget(layout.tabs[1]))
        split.input = "Start here"
        let first = try split.begin(model: "astra", effort: "high", steer: false)
        XCTAssertEqual(first.request["mobile_tab"] as? [String: String], ["split": "abc12345"])
        XCTAssertTrue(draft().input.isEmpty)
        let blank = draft(layout.splitTarget(layout.tabs[0]))
        blank.input = "Split, don't fill"
        let next = try blank.begin(model: "astra", effort: "high", steer: false)
        XCTAssertEqual(next.request["mobile_tab"] as? [String: Int], ["split": 0])
        XCTAssertNil(draft(pane: 0).pending)
        let saved = try Desktop.decode(#"""
        {"current":0,"tabs":[["Renamed",{"Split":{"first":{"Pane":7},"second":{"Pane":8}}},8,false]],
         "panes":{"7":{"agent":"abc12345","cwd":"/tmp"},"8":{"agent":"def67890","cwd":"/tmp"}}}
        """#)
        let tab = try XCTUnwrap(saved.successor(of: layout.tabs[1], in: layout))
        XCTAssertEqual(tab.name, "Renamed")
        let retry = try draft(saved.splitTarget(tab)).begin(model: "sol", effort: "low", steer: true)
        XCTAssertEqual(retry.request as NSDictionary, first.request as NSDictionary)
    }

    func testTypingThroughFirstSendAndRetryKeepsSeparateDrafts() throws {
        let suite = UUID().uuidString
        let store = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { store.removePersistentDomain(forName: suite) }
        func draft(_ agent: String? = nil) -> ChatDraft {
            ChatDraft(server: Server(), agent: agent, pane: nil, cwd: "/tmp", project: nil, store: store)
        }
        let first = draft()
        first.input = "Start"
        let sent = try first.begin(model: "astra", effort: "high", steer: true)
        XCTAssertEqual(first.input, "")
        first.input = "Next"
        let restored = draft()
        XCTAssertEqual(restored.input, "Next")
        let retry = try restored.begin(model: "sol", effort: "low", steer: false)
        XCTAssertEqual(retry.request as NSDictionary, sent.request as NSDictionary)
        XCTAssertEqual(retry.text, "Start")
        let session = draft("session")
        restored.clearPending(delivered: true, into: session)
        XCTAssertEqual(draft().input, "")
        XCTAssertEqual(draft("session").input, "Next")
        _ = try session.begin(model: "astra", effort: "high", steer: true)
        session.input = "Still typing"
        session.clearPending(delivered: false)
        XCTAssertEqual(draft("session").input, "Next\nStill typing")
        _ = try session.begin(model: "astra", effort: "high", steer: true)
        session.input = "Another"
        session.clearPending(delivered: true)
        XCTAssertEqual(draft("session").input, "Another")
    }

    func testAttachmentDraftSurvivesNavigationAndRetryButNotDelivery() throws {
        let suite = UUID().uuidString
        let store = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { store.removePersistentDomain(forName: suite) }
        func draft(_ path: String, agent: String? = nil) -> ChatDraft {
            ChatDraft(server: Server(), agent: agent, pane: nil, cwd: path, project: path, store: store)
        }
        let file = FileRef(path: "/media/map", source: nil, name: "atlas.html", mime: "text/html")
        draft("/north").files = [file]
        XCTAssertTrue(draft("/south").files.isEmpty)
        let restored = draft("/north")
        XCTAssertEqual(restored.files, [file])
        restored.text = "Review"
        let first = try restored.begin(model: "astra", effort: "high", steer: true)
        let retry = try draft("/north").begin(model: "sol", effort: "low", steer: false)
        XCTAssertEqual(retry.key, first.key)
        XCTAssertEqual(retry.attachments, [file])
        draft("/north").clearPending(delivered: false)
        XCTAssertEqual(draft("/north").text, "Review")
        XCTAssertEqual(draft("/north").files, [file])
        let next = try draft("/north").begin(model: "sol", effort: "low", steer: false)
        XCTAssertNotEqual(next.key, retry.key)
        draft("/north", agent: "new").text = "Follow-up"
        draft("/north").clearPending(delivered: true)
        XCTAssertTrue(draft("/north").files.isEmpty)
        XCTAssertTrue(draft("/north").text.isEmpty)
        XCTAssertNil(draft("/north").pending)
        XCTAssertEqual(draft("/north", agent: "new").text, "Follow-up")
    }

    func testSplitTabSurfacesQuestionAndPreservesUnreadUntilSeen() throws {
        var desktop = try Desktop.decode(#"{"current":0,"tabs":[["Routes",{"Split":{"first":{"Pane":1},"second":{"Pane":2}}},1,false]],"panes":{"1":{"agent":"x","cwd":"/"},"2":{"agent":"y","cwd":"/"}},"reads":{"baseline":10}}"#)
        let status = #"{"sessions":[{"id":"x","title":"Run","state":"running","cwd":"/","updated":4},{"id":"y","title":"Check","state":"idle","cwd":"/","updated":5,"notice":14,"inferred":"waiting_user"}]}"#
        desktop.update(try JSONDecoder().decode(Desktop.Status.self, from: Data(status.utf8)))
        let signal = desktop.signal(desktop.tabs[0], seen: [:])
        XCTAssertEqual(signal.kind, .waiting)
        XCTAssertTrue(signal.unread)
        XCTAssertFalse(desktop.signal(2, seen: ["y":14]).unread)
        XCTAssertEqual(desktop.signal(2, seen: ["y":14]).kind, .waiting)
    }

    func testWaitingAlertSettingsAreScopedToTheTrustedServer() throws {
        let suite = UUID().uuidString
        let store = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { store.removePersistentDomain(forName: suite) }
        var server = Server()
        server.host = "example.test"
        server.hostKey = "first"
        let device = AlertSettings.installation(for: server, defaults: store)
        XCTAssertEqual(device.count, 32)
        XCTAssertTrue(device.allSatisfy { $0.isHexDigit })
        XCTAssertEqual(device, AlertSettings.installation(for: server, defaults: store))
        server.hostKey = "second"
        XCTAssertNotEqual(device, AlertSettings.installation(for: server, defaults: store))
        let enabled = try JSONDecoder().decode(AlertSettings.self, from: Data(#"{"available":true,"minutes":5}"#.utf8))
        XCTAssertEqual(enabled.minutes, 5)
        XCTAssertNil(enabled.automatic)
        let pings = try JSONDecoder().decode(AlertSettings.self, from: Data(#"{"available":true,"minutes":1,"automatic":false}"#.utf8))
        XCTAssertEqual(pings.automatic, false)
        let off = try JSONDecoder().decode(AlertSettings.self, from: Data(#"{"available":false,"minutes":null}"#.utf8))
        XCTAssertNil(off.minutes)
        XCTAssertFalse(off.available)
    }

    func testAgentPingsSetupDoesNotRequireAutomaticAlertsOrAnExistingSubscription() throws {
        let topic = "com.example.ply"
        let available = AlertSettings(available: true, minutes: nil, automatic: false)
        XCTAssertNil(available.setupIssue(topic: topic))
        let mismatch = AlertSettings(available: false, minutes: nil, automatic: false)
        XCTAssertTrue(try XCTUnwrap(mismatch.setupIssue(topic: topic)).contains(topic))
        XCTAssertNotNil(AlertSettings(available: true, minutes: nil, automatic: nil).setupIssue(topic: topic))
    }

    func testWindowAndLiveTail() throws {
        let initial = #"{"sessions":[],"head":{"a":15},"older":{"a":true},"events":{"a":[{"seq":8,"kind":"user","body":"hello","data":[]},{"seq":9,"kind":"shell","body":"pwd","tool_id":"t"},{"seq":12,"kind":"delta","body":"One"}]}}"#
        let tail = #"{"sessions":[],"events":{"a":[{"seq":15,"kind":"delta","body":"duplicate"},{"seq":16,"kind":"delta","body":" two"},{"seq":18,"kind":"shell_end","body":"","tool_id":"t","tool_ms":45}]}}"#
        let final = #"{"sessions":[],"events":{"a":[{"seq":20,"kind":"assistant","body":"One two."},{"seq":21,"kind":"end","body":""}]}}"#
        var transcript = Transcript()
        for json in [initial, tail, tail] {
            transcript.apply(try JSONDecoder().decode(Snapshot.self, from: Data(json.utf8)), for: "a")
        }
        XCTAssertEqual(transcript.stream.map(\.body), ["One two"])
        XCTAssertEqual(transcript.events.last?.tool_ms, 45)
        transcript.apply(try JSONDecoder().decode(Snapshot.self, from: Data(final.utf8)), for: "a")
        XCTAssertTrue(transcript.stream.isEmpty)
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

extension ProtocolTests {
    func testDesktop() throws {
        let text = #"""
        {"current":1,"tabs":[["One",{"Pane":9},9,false],["Tools",{"Split":{"first":{"Pane":7},"second":{"Split":{"first":{"Pane":3},"second":{"Pane":2}}}}},3,true]],
        "projects":{"/code":{"name":"Codebase","icon":"C"},"/other":{"name":"Other"}},
        "panes":{"9":{"agent":"x","cwd":"/tmp"},"7":{"agent":"y","cwd":"/code"},"3":{"agent":"z","cwd":"/code","project":true},"2":{"agent":"","cwd":"/code","plugin":{"unknown":true}}}}
        """#
        var desktop = try Desktop.decode(text)
        XCTAssertEqual(desktop.tabs.map(\.ids), [[9], [7, 3, 2]])
        XCTAssertEqual(desktop.project(desktop.tabs[1]), "/code")
        XCTAssertEqual(desktop.catalog["/code"]?.name, "Codebase")
        XCTAssertEqual(desktop.catalog["/other"]?.name, "Other")
        XCTAssertEqual(desktop.opened, ["x": .max, "y": .max, "z": .max])
        XCTAssertEqual(desktop.panes[2]?.unavailable, "Plugin")
        let status = #"{"sessions":[{"id":"y","title":"Running","state":"running","cwd":"/code","updated":10}]}"#
        desktop.update(try JSONDecoder().decode(Desktop.Status.self, from: Data(status.utf8)))
        XCTAssertEqual(desktop.session(7)?.id, "y")
        XCTAssertNil(desktop.session(2))
        XCTAssertThrowsError(try Desktop.decode(text.replacingOccurrences(of: "\"Pane\":7", with: "\"Pane\":3")))
    }

    func testPhonePlacementSurvivesRetryAndExcludesNonChatPanes() throws {
        let desktop = try Desktop.decode(#"""
        {"current":0,"tabs":[["Blank",{"Pane":0},0,false],["Work",{"Split":{"first":{"Pane":9},"second":{"Pane":7}}},7,false]],
        "panes":{"0":{"agent":"","cwd":"/tmp"},"9":{"agent":"","cwd":"/tmp","instructions":{}},"7":{"agent":"","cwd":"/tmp","job":"shell"}}}
        """#)
        XCTAssertEqual(desktop.panes.filter { $0.value.blank }.map(\.key), [0])
        XCTAssertTrue(desktop.opened.isEmpty)
        var spawn = Delivery(key: "stable", agent: nil, text: "hello", cwd: "/tmp", model: "astra", effort: "high", steer: false, attachments: [])
        XCTAssertEqual(spawn.request["mobile_tab"] as? String, "new")
        spawn.pane = 0
        let retry = try JSONDecoder().decode(Delivery.self, from: JSONEncoder().encode(spawn))
        XCTAssertEqual(retry.request["mobile_tab"] as? Int, 0)
        XCTAssertEqual(retry.request["op"] as? String, "spawn")
    }

    func testToolGroups() throws {
        var transcript = Transcript()
        let initial = #"{"sessions":[],"events":{"a":[{"seq":2,"kind":"tool_call","body":"test"},{"seq":3,"kind":"assistant","body":"done"},{"seq":4,"kind":"shell","body":"ls"}]}}"#
        let older = #"{"events":[{"seq":1,"kind":"shell","body":"pwd"}]}"#
        let live = #"{"sessions":[],"events":{"a":[{"seq":5,"kind":"media","body":""},{"seq":6,"kind":"shell","body":"date"}]}}"#
        transcript.apply(try JSONDecoder().decode(Snapshot.self, from: Data(initial.utf8)), for: "a")
        transcript.prepend(try JSONDecoder().decode(History.self, from: Data(older.utf8)))
        transcript.apply(try JSONDecoder().decode(Snapshot.self, from: Data(live.utf8)), for: "a")
        let rows = transcript.rows(.grouped)
        XCTAssertEqual(rows.map(\.id), [1, 3, 4, 5])
        XCTAssertEqual(rows.map { $0.work.map(\.seq) }, [[1, 2], [], [4, 6], []])
    }
}

extension ProtocolTests {
    func testPluginSourceAndReplies() throws {
        let layout = try Desktop.decode(#"{"tabs":[["P",{"Pane":1},1,false]],"current":0,"panes":{"1":{"agent":"","cwd":"/","plugin":{"name":"sessions","state":null}}}}"#)
        XCTAssertEqual(layout.panes[1]?.source?.name, "sessions")
        XCTAssertTrue(layout.opened.isEmpty)
        XCTAssertThrowsError(try PluginSource(["name":"../bad", "state":0] as [String: Any]))
        XCTAssertNil(try PluginRender.decode(Data(#"{"ok":null}"#.utf8)))
        func decode(_ node: String) throws -> PluginRender? {
            try PluginRender.decode(Data(#"{"ok":{"revision":"a","view":{"version":1,"title":"Test","root":\#(node),"state":42}}}"#.utf8))
        }
        let view = try decode(#"{"kind":"column","children":[{"kind":"text","action":"toggle"}]}"#)
        XCTAssertEqual(view?.root.children?.first?.action, "toggle")
        XCTAssertEqual(view?.state as? Int, 42)
        XCTAssertNil(try decode(#"{"kind":"text","link":"file:///tmp"}"#)?.root.url)
        XCTAssertThrowsError(try decode(#"{"kind":"text","link":"https://example.com","action":"tap"}"#))
        let deep = (0..<10).reduce(#"{"kind":"text"}"#) { child, _ in #"{"kind":"row","children":[\#(child)]}"# }
        XCTAssertThrowsError(try decode(deep))
    }

    func testCockpitMediaMarkdown() throws {
        let body = """
        <!-- ![hidden](https://github.com/user-attachments/assets/aa-22) -->
        <p align="center"><img width="400" alt="x" src="https://github.com/user-attachments/assets/aa-11"></p>

        | Before | After |
        | --- | --- |
        | ![](https://private-user-images.githubusercontent.com/1/a.png?jwt=t) | <img src='https://raw.githubusercontent.com/o/r/main/b.png'> |

          https://github.com/user-attachments/assets/0f-9e

        ```html
        <img src="https://github.com/user-attachments/assets/cc">
        ```
        ![badge](https://img.shields.io/badge/x)
        """
        let blocks = MarkdownBlock.parse(CockpitMedia.markdown(body))
        let urls = blocks.flatMap { [$0.text] + $0.rows.flatMap { $0 } }.flatMap { text in text.runs.compactMap { $0.imageURL } }
        XCTAssertEqual(urls.map(\.absoluteString), [
            "https://github.com/user-attachments/assets/aa-11",
            "https://private-user-images.githubusercontent.com/1/a.png?jwt=t",
            "https://raw.githubusercontent.com/o/r/main/b.png",
            "https://github.com/user-attachments/assets/0f-9e",
            "https://img.shields.io/badge/x",
        ])
        XCTAssertEqual(urls.map(CockpitMedia.supports), [true, true, true, true, false])
        XCTAssertTrue(blocks.contains { block in
            if case .code = block.kind { return String(block.text.characters).contains("<img src=") }
            return false
        })
    }

    func testMarkdownTaskListCheckboxes() throws {
        let body = """
        <details>
        <summary>Low risk (2)</summary>

        - [ ] **[FEAT]** #24080 (@moritzcodes), adds `one-time-code-actions`
        - [x] **[FEAT]** #24056 (@moritzcodes)
        - [X]   Uppercase checked
          - [ ] Nested unchecked
          - [x] Nested checked
        - Regular bullet
        - [ ]
        - [x] Multi-paragraph

          [ ] Continuation paragraph
        - [ ]no space
        - `[ ]` inline code
        - **[ ]** bold
        - [[x]](https://example.com) linked
        - > [ ] Quoted inside list

        > - [ ] Task inside quote

        1. [x] Ordered task

        [ ] Plain paragraph
        </details>
        """
        let blocks = MarkdownBlock.parse(CockpitMedia.markdown(body))
        func find(_ substring: String) throws -> MarkdownBlock {
            try XCTUnwrap(blocks.first { String($0.text.characters).contains(substring) }, "Missing \(substring)")
        }

        let feat1 = try find("#24080")
        XCTAssertEqual(feat1.checked, false)
        XCTAssertNil(feat1.marker)
        XCTAssertEqual(feat1.depth, 1)
        XCTAssertTrue(String(feat1.text.characters).hasPrefix("[FEAT] #24080"))
        XCTAssertEqual(feat1.text.runs.first?.inlinePresentationIntent?.contains(.stronglyEmphasized), true)

        let feat2 = try find("#24056")
        XCTAssertEqual(feat2.checked, true)
        XCTAssertNil(feat2.marker)

        let upper = try find("Uppercase checked")
        XCTAssertEqual(upper.checked, true)
        XCTAssertEqual(String(upper.text.characters), "Uppercase checked")

        let nestedUnchecked = try find("Nested unchecked")
        XCTAssertEqual(nestedUnchecked.checked, false)
        XCTAssertEqual(nestedUnchecked.depth, 2)

        let nestedChecked = try find("Nested checked")
        XCTAssertEqual(nestedChecked.checked, true)
        XCTAssertEqual(nestedChecked.depth, 2)

        let bullet = try find("Regular bullet")
        XCTAssertNil(bullet.checked)
        XCTAssertEqual(bullet.marker, "•")

        XCTAssertTrue(blocks.contains { $0.depth == 1 && $0.checked == false && $0.text.characters.isEmpty })

        let continuation = try find("Continuation paragraph")
        XCTAssertNil(continuation.checked)
        XCTAssertNil(continuation.marker)
        XCTAssertTrue(String(continuation.text.characters).hasPrefix("[ ] "))

        for literal in ["[ ]no space", "inline code", "bold", "linked", "Quoted inside list", "Plain paragraph"] {
            let block = try find(literal)
            XCTAssertNil(block.checked, literal)
        }

        let quotedTask = try find("Task inside quote")
        XCTAssertEqual(quotedTask.checked, false)
        XCTAssertTrue(quotedTask.quoted)
        XCTAssertEqual(String(quotedTask.text.characters), "Task inside quote")

        let orderedTask = try find("Ordered task")
        XCTAssertEqual(orderedTask.checked, true)
        XCTAssertNil(orderedTask.marker)
    }
}
