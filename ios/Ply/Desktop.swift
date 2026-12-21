import Foundation

// Mirror ui/src/workspace.rs. Decode only navigation metadata, never drafts,
// attachment buffers or the desktop's scroll position.
struct Desktop: Decodable {
    struct Project: Decodable {
        let name: String
        var icon: String?
        var logo: String?
    }

    struct Pane: Decodable {
        let agent, cwd: String
        let project: Bool?
        let model, effort, pane_cwd, job, dashboard, file, import_source: String?
        var source: PluginSource? = nil
        private enum CodingKeys: String, CodingKey {
            case agent, cwd, project, model, effort, pane_cwd, job, dashboard, file, import_source, plugin, instructions
        }
        private let plugin, instructions: Presence?
        private struct Presence: Decodable { init(from decoder: Decoder) {} }

        var unavailable: String? {
            if let file { return (file as NSString).lastPathComponent }
            if dashboard != nil { return "Dashboard" }
            if job != nil { return "Terminal" }
            if import_source != nil { return "Import" }
            if instructions != nil { return "Instructions" }
            if agent.isEmpty && plugin != nil { return "Plugin" }
            return nil
        }
        var blank: Bool { agent.isEmpty && unavailable == nil }
    }

    struct Tab: Decodable, Identifiable {
        let name: String
        let ids: [Int]
        let focus: Int
        let zoom: Bool
        var id: Int { ids[0] }

        // Serde tuple: [title, Layout, focused pane, zoom]. Walk in the same
        // order as Layout::order, independent of dictionary or session order.
        init(from decoder: Decoder) throws {
            var tuple = try decoder.unkeyedContainer()
            name = try tuple.decode(String.self)
            ids = try tuple.decode(Layout.self).ids
            focus = try tuple.decode(Int.self)
            zoom = try tuple.decode(Bool.self)
            guard ids.contains(focus) else { throw Problem("Invalid tab focus.") }
        }

        private struct Layout: Decodable {
            let ids: [Int]
            enum Key: String, CodingKey { case Pane, Split, first, second }
            init(from decoder: Decoder) throws {
                guard decoder.codingPath.count < 128 else { throw Problem("Layout is too deep.") }
                let node = try decoder.container(keyedBy: Key.self)
                if let id = try node.decodeIfPresent(Int.self, forKey: .Pane) {
                    ids = [id]
                } else {
                    let split = try node.nestedContainer(keyedBy: Key.self, forKey: .Split)
                    ids = try split.decode(Layout.self, forKey: .first).ids + split.decode(Layout.self, forKey: .second).ids
                }
            }
        }
    }

    let tabs: [Tab]
    private(set) var panes: [Int: Pane]
    let current: Int
    private let projects: [String: Project]?
    struct Reads: Decodable, Equatable { let baseline: Int64?; let seen: [String: Int64]? }
    let reads: Reads?
    var hash: String?
    private var sessions: [String: Session] = [:]
    private var tabHistory: [String: TabHistory] = [:]
    private var indicators: [String: Indicator] = [:]
    private var children: [String: Snapshot.Children] = [:]
    private enum CodingKeys: CodingKey { case tabs, panes, current, projects, reads }

    struct Indicator: Decodable {
        let state, runtime: String
        let updated: Int64
        let notice: Int64?
    }
    struct TabHistory: Decodable {
        let id: String
        let sent, created, updated: Int64?
        var timestamp: Int64? { sent ?? created ?? updated }
    }

    struct Status: Decodable {
        let sessions: [Session]
        let indicators: [String: Indicator]?
        let children: [String: Snapshot.Children]?
        let tabHistory: [TabHistory]?
        let workspace, hash: String?
        let unchanged: Bool
        let synced: Bool
        private enum CodingKeys: String, CodingKey {
            case sessions, indicators, children, workspace, hash = "workspace_hash", unchanged = "workspace_unchanged"
            case tabHistory = "sidebar_history"
        }

        init(from decoder: Decoder) throws {
            let fields = try decoder.container(keyedBy: CodingKeys.self)
            sessions = try fields.decode([Session].self, forKey: .sessions)
            indicators = try fields.decodeIfPresent([String: Indicator].self, forKey: .indicators)
            children = try fields.decodeIfPresent([String: Snapshot.Children].self, forKey: .children)
            tabHistory = try fields.decodeIfPresent([TabHistory].self, forKey: .tabHistory)
            workspace = try fields.decodeIfPresent(String.self, forKey: .workspace)
            hash = try fields.decodeIfPresent(String.self, forKey: .hash)
            unchanged = try fields.decodeIfPresent(Bool.self, forKey: .unchanged) ?? false
            synced = unchanged || fields.contains(.workspace)
        }

        func layout(previous: Desktop?) throws -> Desktop? {
            guard var layout = try unchanged ? previous : workspace.map(Desktop.decode) else { return nil }
            layout.hash = hash
            layout.update(self, previous: previous)
            return layout
        }
    }

    static func decode(_ text: String) throws -> Desktop {
        let data = Data(text.utf8)
        var result = try JSONDecoder().decode(Self.self, from: data)
        let ids = result.tabs.flatMap(\.ids)
        guard ids.count == result.panes.count, Set(ids) == Set(result.panes.keys), ids.count <= 1024 else {
            throw Problem("Invalid workspace panes.")
        }
        // Preserve arbitrary JSON state without converting integers to Double.
        let plugins = ids.filter { result.panes[$0]?.unavailable == "Plugin" }
        if !plugins.isEmpty, let raw = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
           let panes = raw["panes"] as? [String: [String: Any]] {
            for id in plugins {
                result.panes[id]?.source = try? PluginSource(panes[String(id)]?["plugin"])
            }
        }
        return result
    }

    var catalog: [String: Project] {
        var all = projects ?? [:]
        for pane in panes.values where pane.project == true && all[pane.cwd] == nil {
            all[pane.cwd] = Project(name: URL(fileURLWithPath: pane.cwd).lastPathComponent)
        }
        return all
    }

    func project(_ tab: Tab) -> String? {
        guard let pane = panes[tab.focus], pane.project == true else { return nil }
        return pane.cwd
    }

    // Tabs have no persistent ID. A desktop save also replaces temporary
    // phone pane IDs, so match those by session when following the open tab.
    func successor(of tab: Tab, in previous: Desktop) -> Tab? {
        let old = Set(tab.ids)
        let pending = Set(tab.ids.filter { $0 < 0 }.compactMap { previous.panes[$0]?.agent })
        let matches = tabs.map { candidate in
            let count = candidate.ids.filter { id in
                old.contains(id) || pending.contains(panes[id]?.agent ?? "")
            }.count
            return (candidate, count)
        }
        guard let best = matches.max(by: { $0.1 < $1.1 }), best.1 > 0 else { return nil }
        return best.0
    }

    func splitTarget(_ tab: Tab) -> PaneSplit {
        for id in tab.ids {
            if let agent = panes[id]?.agent, !agent.isEmpty { return PaneSplit(pane: id, agent: agent) }
        }
        return PaneSplit(pane: tab.id, agent: nil)
    }

    func session(_ id: Int) -> Session? {
        guard let pane = panes[id], pane.unavailable == nil else { return nil }
        return sessions[pane.agent]
    }

    struct TabSection: Identifiable {
        let id, title: String
        var indices: [Int]
    }

    /// The Mac rail orders by the latest human send, not streaming/background activity.
    /// Keep this a presentation projection: workspace indices, focus and pane order stay intact.
    func tabSections(project: String? = nil, now: Date = Date(), calendar: Calendar = .current) -> [TabSection] {
        let visible = tabs.indices.filter { project == nil || self.project(tabs[$0]) == project }
        let dated = visible.map { index -> (index: Int, timestamp: Int64?) in
            let timestamp = tabs[index].ids.compactMap { id -> Int64? in
                guard let pane = panes[id], pane.unavailable == nil, !pane.agent.isEmpty else { return nil }
                return tabHistory[pane.agent]?.timestamp ?? sessions[pane.agent]?.updated
            }.max()
            return (index, timestamp)
        }.sorted { lhs, rhs in
            switch (lhs.timestamp, rhs.timestamp) {
            case let (a?, b?) where a != b: return a > b
            case (_?, nil): return true
            case (nil, _?): return false
            default: return lhs.index < rhs.index
            }
        }
        let today = calendar.startOfDay(for: now)
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.calendar = calendar
        formatter.timeZone = calendar.timeZone
        var sections: [TabSection] = []
        for item in dated {
            let id: String
            let title: String
            if let timestamp = item.timestamp {
                let date = Date(timeIntervalSince1970: Double(timestamp) / 1000)
                let day = date >= today ? today : calendar.startOfDay(for: date)
                id = "day:\(day.timeIntervalSince1970)"
                let age = calendar.dateComponents([.day], from: day, to: today).day ?? 0
                switch age {
                case ...0: title = "Today"
                case 1: title = "Yesterday"
                default:
                    formatter.dateFormat = age < 7 ? "EEEE" : "MMM d"
                    title = formatter.string(from: day)
                }
            } else {
                // Non-chat panes have no persisted send time; don't invent a date on each refresh.
                id = "undated"
                title = "Other tabs"
            }
            if sections.last?.id == id {
                sections[sections.count - 1].indices.append(item.index)
            } else {
                sections.append(TabSection(id: id, title: title, indices: [item.index]))
            }
        }
        return sections
    }

    struct Signal {
        enum Kind: Int { case waiting, error, working, done, other, idle, stopped }
        let kind: Kind
        let unread: Bool

        var tabPriority: Int { (kind == .stopped ? Kind.idle : kind).rawValue }

        init(_ item: Session?, reads: Reads?, seen: [String: Int64], hint: Indicator? = nil) {
            guard let item else { kind = .idle; unread = false; return }
            let cursor = reads?.seen?[item.id] ?? reads?.baseline
            let notice = max(item.notice ?? 0, hint?.notice ?? 0)
            unread = notice > max(cursor ?? 0, seen[item.id] ?? cursor ?? .max)

            var inferred = item.inferred
            if let hint, hint.runtime == item.state, item.running || hint.updated == item.updated {
                inferred = hint.state
            }
            switch (item.state, inferred) {
            case ("interrupted", _), ("killed", _), ("killing", _): kind = .stopped
            case ("error", _), (_, "erroring"): kind = .error
            case (_, "waiting_user"): kind = .waiting
            case (_, "waiting_other"): kind = .other
            case ("running", _), (_, "working"): kind = .working
            default: kind = unread ? .done : .idle
            }
        }
    }

    func signal(_ id: Int, seen: [String: Int64]) -> Signal {
        let item = session(id)
        return Signal(item, reads: reads, seen: seen, hint: item.flatMap { indicators[$0.id] })
    }

    func signal(_ tab: Tab, seen: [String: Int64]) -> Signal {
        tab.ids.dropFirst().reduce(signal(tab.id, seen: seen)) { best, id in
            let candidate = signal(id, seen: seen)
            return candidate.tabPriority < best.tabPriority ? candidate : best
        }
    }

    struct SubagentSummary: Equatable {
        let count: Int
        let working: Bool
    }

    static func workingChild(_ group: Snapshot.Children?, indicators: [String: Indicator]?) -> Bool {
        guard let group else { return false }
        return group.running.contains { id in
            let hint = indicators?[id]
            let inferred = hint?.runtime == "running" ? hint?.state : nil
            switch inferred {
            case "erroring", "waiting_user", "waiting_other": return false
            default: return true
            }
        }
    }

    func childrenGroup(for agent: String) -> Snapshot.Children? { children[agent] }
    func indicator(for agent: String) -> Indicator? { indicators[agent] }

    func subagents(for agent: String) -> SubagentSummary {
        guard let group = children[agent], group.count > 0 else { return SubagentSummary(count: 0, working: false) }
        return SubagentSummary(count: group.count, working: Self.workingChild(group, indicators: indicators))
    }

    func subagents(_ id: Int) -> SubagentSummary {
        guard let pane = panes[id], pane.unavailable == nil, !pane.agent.isEmpty else {
            return SubagentSummary(count: 0, working: false)
        }
        return subagents(for: pane.agent)
    }

    func subagents(_ tab: Tab) -> SubagentSummary {
        var seen = Set<String>()
        var count = 0
        var working = false
        for id in tab.ids {
            guard let pane = panes[id], pane.unavailable == nil, !pane.agent.isEmpty,
                  seen.insert(pane.agent).inserted else { continue }
            let summary = subagents(for: pane.agent)
            count += summary.count
            working = working || summary.working
        }
        return SubagentSummary(count: count, working: working)
    }

    var runningChildren: [String] {
        var seen = Set<String>()
        var ids: [String] = []
        for group in children.values {
            for id in group.running where seen.insert(id).inserted { ids.append(id) }
        }
        return ids
    }

    var opened: [String: Int64] {
        // Metadata only: no transcript reads, placements or desktop commands.
        var opened: [String: Int64] = [:]
        for pane in panes.values where !pane.agent.isEmpty && pane.unavailable == nil { opened[pane.agent] = .max }
        return opened
    }

    mutating func update(_ status: Status, previous: Desktop? = nil) {
        sessions = Dictionary(status.sessions.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        tabHistory = Dictionary((status.tabHistory ?? []).map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        indicators = status.indicators ?? [:]
        if let incoming = status.children { children = incoming }
        else if let previous { children = previous.children }
        // The host can return a partial indicator batch while refreshing its cache.
        if let previous {
            for item in status.sessions where indicators[item.id] == nil {
                if let hint = previous.indicators[item.id], hint.runtime == item.state, hint.updated == item.updated {
                    indicators[item.id] = hint
                }
            }
            for group in children.values {
                for id in group.running where indicators[id] == nil {
                    if let hint = previous.indicators[id], hint.runtime == "running" {
                        indicators[id] = hint
                    }
                }
            }
        }
    }
}

extension SSHBridge {
    func desktop(previous: Desktop?) async throws -> Desktop? {
        var fields: [String: Any] = ["op": "desktop", "mobile_workspace": true, "mobile_children": true, "usage": false, "sidebar_history": true,
                                     "opened": previous?.opened ?? [:],
                                     "children": Array((previous?.opened ?? [:]).keys),
                                     "indicators": previous?.runningChildren ?? []]
        fields["workspace_hash"] = previous?.hash
        let reply = try await request(Self.line(fields), retryStale: true, fastResume: true)
        let status: Desktop.Status = try Self.decode(reply)
        guard status.synced else { return try await legacyDesktop(previous: previous) }
        let layout = try status.layout(previous: previous)
        LaunchCache(server).save(desktop: status, reply: reply)
        return layout
    }

    private func legacyDesktop(previous: Desktop?) async throws -> Desktop? {
        struct Reply: Decodable { let ok, error: String? }
        let reply = try JSONDecoder().decode(Reply.self, from: await request(Data("{\"op\":\"workspace\",\"mobile\":true}\n".utf8), retryStale: true, fastResume: true))
        if let error = reply.error { throw Problem(error) }
        guard let text = reply.ok else { return nil }
        var layout = try Desktop.decode(text)
        let opened = layout.opened
        if !opened.isEmpty {
            let status: Desktop.Status = try await call(["op": "desktop", "opened": opened,
                                                         "children": Array(opened.keys),
                                                         "indicators": previous?.runningChildren ?? [],
                                                         "usage": false, "sidebar_history": true], retryStale: true, fastResume: true)
            layout.update(status, previous: previous)
        }
        return layout
    }
}
