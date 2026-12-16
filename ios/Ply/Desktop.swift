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
    private struct Reads: Decodable { let baseline: Int64?; let seen: [String: Int64]? }
    private let reads: Reads?
    private var sessions: [String: Session] = [:]
    private var indicators: [String: Indicator] = [:]
    private enum CodingKeys: CodingKey { case tabs, panes, current, projects, reads }

    struct Indicator: Decodable {
        let state, runtime: String
        let updated: Int64
        let notice: Int64?
    }
    struct Status: Decodable {
        let sessions: [Session]
        let indicators: [String: Indicator]?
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

    func session(_ id: Int) -> Session? {
        guard let pane = panes[id], pane.unavailable == nil else { return nil }
        return sessions[pane.agent]
    }

    func unread(_ id: Int, seen: [String: Int64]) -> Bool {
        guard let item = session(id), let notice = indicators[item.id]?.notice,
              let desktopCursor = reads?.seen?[item.id] ?? reads?.baseline else { return false }
        return notice > max(desktopCursor, seen[item.id] ?? 0)
    }

    func state(_ id: Int) -> String {
        guard let item = session(id) else { return "" }
        guard !["error", "interrupted", "killed", "killing"].contains(item.state),
              let hint = indicators[item.id], hint.runtime == item.state,
              item.running || hint.updated == item.updated else { return item.state }
        return hint.state
    }

    var opened: [String: Int64] {
        // Metadata only: no transcript reads, placements or desktop commands.
        var opened: [String: Int64] = [:]
        for pane in panes.values where !pane.agent.isEmpty && pane.unavailable == nil { opened[pane.agent] = .max }
        return opened
    }

    mutating func update(_ status: Status) {
        sessions = Dictionary(status.sessions.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        indicators = status.indicators ?? [:]
    }
}

extension SSHBridge {
    func desktop() async throws -> Desktop? {
        struct Reply: Decodable { let ok, error: String? }
        let reply = try JSONDecoder().decode(Reply.self, from: await request(Data("{\"op\":\"workspace\",\"mobile\":true}\n".utf8)))
        if let error = reply.error { throw Problem(error) }
        guard let text = reply.ok else { return nil }
        var layout = try Desktop.decode(text)
        let opened = layout.opened
        if !opened.isEmpty {
            let status: Desktop.Status = try await call(["op": "desktop", "opened": opened, "indicators": [String]()])
            layout.update(status)
        }
        return layout
    }
}
