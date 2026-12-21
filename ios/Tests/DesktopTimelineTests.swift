import Foundation
import XCTest
@testable import Ply

final class DesktopTimelineTests: XCTestCase {
    private func calendar(_ zone: String = "UTC") -> Calendar {
        var result = Calendar(identifier: .gregorian)
        result.timeZone = TimeZone(identifier: zone)!
        result.locale = Locale(identifier: "en_US_POSIX")
        return result
    }

    private func date(_ text: String) -> Date {
        ISO8601DateFormatter().date(from: text)!
    }

    private func ms(_ text: String) -> Int64 {
        Int64(date(text).timeIntervalSince1970 * 1000)
    }

    private func session(_ id: String, updated: Int64) -> [String: Any] {
        ["id": id, "title": id, "cwd": "/tmp", "state": "idle", "updated": updated]
    }

    private func status(_ fields: [String: Any]) throws -> Desktop.Status {
        try JSONDecoder().decode(Desktop.Status.self, from: JSONSerialization.data(withJSONObject: fields))
    }

    private func desktop(
        tabs: [[Int]], panes: [Int: [String: Any]], focus: [Int]? = nil,
        sessions: [[String: Any]] = [], history: [[String: Any]]? = nil
    ) throws -> Desktop {
        func tree(_ ids: ArraySlice<Int>) -> [String: Any] {
            if ids.count == 1 { return ["Pane": ids.first!] }
            return ["Split": ["first": ["Pane": ids.first!], "second": tree(ids.dropFirst())]]
        }
        let rows: [[Any]] = tabs.enumerated().map { index, ids in
            ["Tab \(index)", tree(ids[...]), focus?[index] ?? ids[0], false]
        }
        let encodedPanes = Dictionary(uniqueKeysWithValues: panes.map { (String($0.key), $0.value) })
        let data = try JSONSerialization.data(withJSONObject: ["current": 0, "tabs": rows, "panes": encodedPanes])
        var result = try Desktop.decode(String(decoding: data, as: UTF8.self))
        var fields: [String: Any] = ["sessions": sessions]
        if let history { fields["sidebar_history"] = history }
        result.update(try status(fields))
        return result
    }

    private func pane(_ agent: String, project: String? = nil) -> [String: Any] {
        var result: [String: Any] = ["agent": agent, "cwd": project ?? "/tmp"]
        if project != nil { result["project"] = true }
        return result
    }

    func testTimestampPrecedenceAndLegacyFallback() throws {
        let layout = try desktop(
            tabs: [[0], [1], [2], [3], [4], [5]],
            panes: [0: pane("sent"), 1: pane("created"), 2: pane("updated"),
                    3: pane("legacy"), 4: pane("zero"), 5: pane("null")],
            sessions: [session("sent", updated: 999), session("created", updated: 999),
                       session("updated", updated: 999), session("legacy", updated: 40),
                       session("zero", updated: 999), session("null", updated: 999)],
            history: [["id": "sent", "sent": 10, "created": 900, "updated": 999],
                      ["id": "created", "created": 20, "updated": 999],
                      ["id": "updated", "updated": 30],
                      ["id": "zero", "sent": 0, "created": 900, "updated": 999],
                      ["id": "null", "sent": NSNull(), "created": 50, "updated": 999]])
        let sections = layout.tabSections(now: date("2025-05-10T12:00:00Z"), calendar: calendar())
        XCTAssertEqual(sections.flatMap(\.indices), [5, 3, 2, 1, 0, 4])
        XCTAssertFalse(sections.contains { $0.title == "Other tabs" }, "An explicit zero is a timestamp, not missing metadata")
    }

    func testHistoryCanDateUnavailableSessionAndFutureSharesToday() throws {
        let layout = try desktop(tabs: [[0], [1]], panes: [0: pane("future"), 1: pane("today")],
                                 history: [["id": "future", "sent": ms("2025-05-11T12:00:00Z")],
                                           ["id": "today", "created": ms("2025-05-10T09:00:00Z")]])
        let sections = layout.tabSections(now: date("2025-05-10T12:00:00Z"), calendar: calendar())
        XCTAssertEqual(sections.map(\.title), ["Today"])
        XCTAssertEqual(sections.first?.indices, [0, 1])
        XCTAssertNil(layout.session(0))
        let empty = try desktop(tabs: [], panes: [:])
        XCTAssertTrue(empty.tabSections(now: date("2025-05-10T12:00:00Z"), calendar: calendar()).isEmpty)
    }

    func testNewestNestedSplitPaneAndStableWorkspaceTies() throws {
        let layout = try desktop(
            tabs: [[8], [2, 5, 9], [1]],
            panes: [8: pane("tie-first"), 2: pane("focused"), 5: pane("middle"),
                    9: pane("newest"), 1: pane("tie-last")],
            sessions: [session("tie-last", updated: 30), session("newest", updated: 40),
                       session("middle", updated: 20), session("focused", updated: 10),
                       session("tie-first", updated: 30)])
        let sections = layout.tabSections(now: date("2025-05-10T12:00:00Z"), calendar: calendar())
        XCTAssertEqual(sections.flatMap(\.indices), [1, 0, 2])
        XCTAssertEqual(layout.tabs.map(\.id), [8, 2, 1])
        XCTAssertEqual(layout.tabs[1].ids, [2, 5, 9])
        XCTAssertEqual(layout.tabs[1].focus, 2)
        XCTAssertEqual(layout.current, 0)
    }

    func testMacDayBucketsAndNewestFirstWithinSection() throws {
        let timestamps = ["2025-05-09T12:00:00Z", "2025-05-10T08:00:00Z", "2025-05-03T12:00:00Z",
                          "2025-05-08T12:00:00Z", "2025-05-10T10:00:00Z", "2025-05-04T12:00:00Z"]
        let layout = try desktop(
            tabs: timestamps.indices.map { [$0] },
            panes: Dictionary(uniqueKeysWithValues: timestamps.indices.map { ($0, pane("s\($0)")) }),
            sessions: timestamps.enumerated().map { session("s\($0.offset)", updated: ms($0.element)) })
        let sections = layout.tabSections(now: date("2025-05-10T12:00:00Z"), calendar: calendar())
        XCTAssertEqual(sections.map(\.title), ["Today", "Yesterday", "Thursday", "Sunday", "May 3"])
        XCTAssertEqual(sections.map(\.indices), [[4, 1], [0], [3], [5], [2]])
        XCTAssertEqual(Set(sections.map(\.id)).count, sections.count)
    }

    func testLocalMidnightAndTimeZoneRecomputeDaySections() throws {
        let layout = try desktop(tabs: [[0], [1]], panes: [0: pane("before"), 1: pane("after")],
                                 sessions: [session("before", updated: ms("2025-05-10T03:59:00Z")),
                                            session("after", updated: ms("2025-05-10T04:01:00Z"))])
        let now = date("2025-05-10T04:30:00Z")
        let local = layout.tabSections(now: now, calendar: calendar("America/New_York"))
        XCTAssertEqual(local.map(\.title), ["Today", "Yesterday"])
        XCTAssertEqual(local.map(\.indices), [[1], [0]])
        let utc = layout.tabSections(now: now, calendar: calendar())
        XCTAssertEqual(utc.map(\.title), ["Today"])
        XCTAssertEqual(utc.first?.indices, [1, 0])
        let tomorrow = layout.tabSections(now: date("2025-05-11T04:30:00Z"), calendar: calendar("America/New_York"))
        XCTAssertEqual(tomorrow.map(\.title), ["Yesterday", "Friday"])
    }

    func testYesterdayUsesCalendarDaysAcrossBothDSTTransitions() throws {
        // Both elapsed durations are deliberately outside the naive 24...48-hour bucket.
        for (now, sent) in [("2025-03-10T04:30:00Z", "2025-03-09T05:30:00Z"),
                            ("2025-11-03T04:30:00Z", "2025-11-01T04:15:00Z")] {
            let layout = try desktop(tabs: [[0]], panes: [0: pane("s")],
                                     sessions: [session("s", updated: ms(sent))])
            XCTAssertEqual(layout.tabSections(now: date(now), calendar: calendar("America/New_York")).map(\.title),
                           ["Yesterday"], "now=\(now), sent=\(sent)")
        }
    }

    func testProjectFilterUsesFocusedPaneAndRetainsWorkspaceIndices() throws {
        let layout = try desktop(
            tabs: [[0], [1, 2], [3]],
            panes: [0: pane("a", project: "/a"), 1: pane("b", project: "/a"),
                    2: pane("c", project: "/b"), 3: pane("d", project: "/a")],
            focus: [0, 2, 3],
            sessions: [session("a", updated: 10), session("b", updated: 40),
                       session("c", updated: 30), session("d", updated: 20)])
        let now = date("2025-05-10T12:00:00Z")
        XCTAssertEqual(layout.tabSections(project: "/a", now: now, calendar: calendar()).flatMap(\.indices), [2, 0])
        XCTAssertEqual(layout.tabSections(project: "/b", now: now, calendar: calendar()).flatMap(\.indices), [1])
        XCTAssertTrue(layout.tabSections(project: "/missing", now: now, calendar: calendar()).isEmpty)
        XCTAssertEqual(layout.current, 0)
    }

    func testUndatedTabsRemainInStableOtherSectionAndMixedSplitUsesChatDate() throws {
        var plugin = pane("")
        plugin["plugin"] = ["name": "example"]
        var file = pane("")
        file["file"] = "/tmp/file.txt"
        let layout = try desktop(
            tabs: [[0], [1], [2], [3], [4, 5], [6]],
            panes: [0: pane(""), 1: plugin, 2: file, 3: pane("missing"),
                    4: plugin, 5: pane("mixed"), 6: pane("chat")],
            sessions: [session("mixed", updated: 20), session("chat", updated: 10)])
        let sections = layout.tabSections(now: date("2025-05-10T12:00:00Z"), calendar: calendar())
        XCTAssertEqual(sections.flatMap(\.indices), [4, 5, 0, 1, 2, 3])
        XCTAssertEqual(sections.last?.title, "Other tabs")
        XCTAssertEqual(sections.last?.indices, [0, 1, 2, 3])
        XCTAssertTrue(layout.panes[0]?.blank == true)
        XCTAssertEqual(layout.panes[1]?.unavailable, "Plugin")
        XCTAssertNil(layout.session(1))
    }

    func testUnchangedWorkspaceUsesNewSendButNotNewActivityForOrdering() throws {
        let initial = try desktop(tabs: [[0], [1]], panes: [0: pane("a"), 1: pane("b")],
                                  sessions: [session("a", updated: 10), session("b", updated: 20)],
                                  history: [["id": "a", "sent": 10], ["id": "b", "sent": 20]])
        let activity = try status(["workspace_unchanged": true,
                                   "sessions": [session("a", updated: 100), session("b", updated: 20)],
                                   "sidebar_history": [["id": "a", "sent": 10], ["id": "b", "sent": 20]]])
        let refreshed = try XCTUnwrap(activity.layout(previous: initial))
        let now = date("2025-05-10T12:00:00Z")
        XCTAssertEqual(refreshed.tabSections(now: now, calendar: calendar()).flatMap(\.indices), [1, 0])
        let send = try status(["workspace_unchanged": true,
                              "sessions": [session("a", updated: 100), session("b", updated: 20)],
                              "sidebar_history": [["id": "a", "sent": 30], ["id": "b", "sent": 20]]])
        let sent = try XCTUnwrap(send.layout(previous: refreshed))
        XCTAssertEqual(sent.tabSections(now: now, calendar: calendar()).flatMap(\.indices), [0, 1])
        XCTAssertEqual(sent.tabs.map(\.ids), initial.tabs.map(\.ids))
        XCTAssertEqual(sent.current, initial.current)
        // A legacy response must clear prior history rather than retain stale send timestamps.
        let legacy = try status(["workspace_unchanged": true,
                                 "sessions": [session("a", updated: 100), session("b", updated: 200)]])
        let fallback = try XCTUnwrap(legacy.layout(previous: sent))
        XCTAssertEqual(fallback.tabSections(now: now, calendar: calendar()).flatMap(\.indices), [1, 0])
    }
}
