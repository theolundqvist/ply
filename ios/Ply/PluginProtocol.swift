import Foundation

private func checkShape(_ value: Any, depth: Int, remaining: inout Int) throws {
    guard depth > 0, remaining > 0 else { throw Problem("Plugin data too complex.") }
    remaining -= 1
    if let object = value as? [String: Any] {
        for child in object.values { try checkShape(child, depth: depth - 1, remaining: &remaining) }
    } else if let array = value as? [Any] {
        for child in array { try checkShape(child, depth: depth - 1, remaining: &remaining) }
    }
}

private func checkedState(_ value: Any) throws -> Any {
    var remaining = 4096
    try checkShape(value, depth: 16, remaining: &remaining)
    guard try JSONSerialization.data(withJSONObject: value, options: [.fragmentsAllowed, .withoutEscapingSlashes]).count <= 65536
    else { throw Problem("Plugin state too large.") }
    return value
}

struct PluginSource {
    let name: String
    let state: Any

    static func link(_ url: URL) -> (String,String)? {
        let raw = url.absoluteString
        guard let match = raw.wholeMatch(of: #/ply:\/\/plugin\/([a-z0-9][a-z0-9_-]{0,63})\/([a-zA-Z0-9._~-]{1,1024})/#),
              match.2 != ".", match.2 != ".." else { return nil }
        return (String(match.1),String(match.2))
    }

    init(installed name: String, resource: String? = nil) {
        self.name = name
        if let resource { state = ["resource":resource] }
        else { state = NSNull() }
    }

    init(_ raw: Any?) throws {
        guard let object = raw as? [String: Any], let name = object["name"] as? String,
              name.utf8.count <= 64, name.wholeMatch(of: #/[a-z0-9][a-z0-9_-]*/#) != nil,
              let state = object["state"] else { throw Problem("Invalid plugin source.") }
        self.name = name
        self.state = try checkedState(state)
    }
}

struct PluginNode: Decodable {
    enum Kind: String, Decodable { case row, column, text }
    let kind: Kind
    let text, id, action, link, color, bg: String?
    let grow, truncate, bold: Bool?
    let gap, pad, size: UInt16?
    let children: [PluginNode]?

    var url: URL? {
        guard let link, let url = URL(string: link), let scheme = url.scheme?.lowercased(),
              ["https", "http"].contains(scheme), url.host != nil else { return nil }
        return url
    }

    func validate() throws {
        var total = 0, entry = 0, bytes = 0
        func visit(_ node: PluginNode, depth: Int) throws {
            if depth == 2 && kind == .column { entry = 0 }
            total += 1
            entry += 1
            let text = node.text ?? ""
            bytes += text.utf8.count
            guard total <= 10000, depth <= 10, entry <= 256, bytes <= 262144,
                  text.utf8.count <= 8192, !text.contains("\0"),
                  node.kind != .text || node.children?.isEmpty != false,
                  node.link == nil || (node.action == nil && (node.link?.utf8.count ?? 0) <= 4096),
                  node.action.map({ (1...1024).contains($0.utf8.count) }) ?? true
            else { throw Problem("Invalid plugin layout.") }
            for child in node.children ?? [] { try visit(child, depth: depth + 1) }
        }
        try visit(self, depth: 1)
    }
}

struct PluginRender {
    let revision, title: String
    let root: PluginNode
    let state: Any

    static func decode(_ data: Data) throws -> PluginRender? {
        guard data.count <= 2 * 1024 * 1024,
              let reply = try JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { throw Problem("Invalid plugin response.") }
        if let message = reply["error"] as? String { throw Problem(String(message.prefix(512))) }
        if reply["ok"] is NSNull { return nil }
        guard let result = reply["ok"] as? [String: Any], let revision = result["revision"] as? String,
              revision.utf8.count <= 128, let view = result["view"] as? [String: Any],
              view["version"] as? Int == 1, let title = view["title"] as? String,
              title.utf8.count <= 512, !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              title.rangeOfCharacter(from: .controlCharacters) == nil,
              let tree = view["root"] as? [String: Any] else { throw Problem("Invalid plugin view.") }
        var remaining = 65536
        try checkShape(view, depth: 24, remaining: &remaining)
        let root = try JSONDecoder().decode(PluginNode.self, from: JSONSerialization.data(withJSONObject: tree))
        try root.validate()
        return PluginRender(revision: revision, title: title, root: root, state: try checkedState(view["state"] ?? NSNull()))
    }
}

extension SSHBridge {
    func renderPlugin(_ source: PluginSource, previous: PluginRender?, compact: Bool, action: String?) async throws -> PluginRender? {
        var fields: [String: Any] = ["op": "plugin-render", "plugin": source.name,
                                     "state": previous?.state ?? source.state, "viewport": compact ? "compact" : "regular"]
        fields["revision"] = previous?.revision
        fields["action"] = action
        var line = try JSONSerialization.data(withJSONObject: fields)
        line.append(10)
        return try PluginRender.decode(await request(line))
    }
}
