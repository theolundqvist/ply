import CryptoKit
import Foundation

struct DiskCache {
    let directory: URL
    let limit: Int

    init(_ path: String, limit: Int = .max, root: URL = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]) {
        directory = root.appending(path: path)
        self.limit = limit
    }

    static func key(_ parts: String...) -> String {
        SHA256.hash(data: Data(parts.joined(separator: "\n").utf8)).prefix(16).map { String(format: "%02x", $0) }.joined()
    }

    func read(_ name: String) -> Data? {
        let url = directory.appending(path: name)
        guard let data = try? Data(contentsOf: url) else { return nil }
        if limit < .max { try? FileManager.default.setAttributes([.modificationDate: Date()], ofItemAtPath: url.path) }
        return data
    }

    func write(_ data: Data?, as name: String) {
        let url = directory.appending(path: name)
        guard let data else { try? FileManager.default.removeItem(at: url); return }
        guard (try? Data(contentsOf: url)) != data else { return }
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            try data.write(to: url, options: [.atomic, .completeFileProtection])
        } catch { return }
        guard limit < .max, let files = try? FileManager.default.contentsOfDirectory(
            at: directory, includingPropertiesForKeys: [.contentModificationDateKey]), files.count > limit else { return }
        let dated = files.map { ($0, (try? $0.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast) }
        for (old, _) in dated.sorted(by: { $0.1 < $1.1 }).prefix(files.count - limit) { try? FileManager.default.removeItem(at: old) }
    }
}

struct LaunchCache {
    let files: DiskCache

    init(_ server: Server, root: URL? = nil) {
        let path = "launch-" + DiskCache.key(server.address, server.hostKey)
        files = root.map { DiskCache(path, root: $0) } ?? DiskCache(path)
    }

    var chats: DiskCache { DiskCache("chats", limit: 15, root: files.directory) }
    var hello: Hello? { load("hello.json") }

    var desktop: Desktop? {
        guard let saved: [String: String] = load("workspace.json"), let text = saved["layout"],
              var layout = try? Desktop.decode(text) else { return nil }
        layout.hash = saved["hash"]
        if let reply = files.read("status.json"), let status: Desktop.Status = try? SSHBridge.decode(reply) {
            layout.update(status)
        }
        return layout
    }

    func load<T: Decodable>(_ name: String) -> T? {
        files.read(name).flatMap { try? JSONDecoder().decode(T.self, from: $0) }
    }

    func save<T: Encodable>(_ value: T?, as name: String) {
        let encoder = JSONEncoder()
        encoder.outputFormatting = .sortedKeys
        files.write(value.flatMap { try? encoder.encode($0) }, as: name)
    }

    func save(desktop status: Desktop.Status, reply: Data) {
        if !status.unchanged { save(status.workspace.map { ["hash": status.hash ?? "", "layout": $0] }, as: "workspace.json") }
        files.write(reply, as: "status.json")
    }
}

struct TranscriptCache {
    private var entries: [String: Transcript] = [:]
    private var recent: [String] = []
    let limit: Int
    let disk: DiskCache?

    init(limit: Int = 20, disk: DiskCache? = nil) {
        self.limit = limit
        self.disk = disk
    }

    private static func file(_ agent: String) -> String {
        (agent.addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? agent) + ".json"
    }

    func cached(_ agent: String) -> Transcript? { entries[agent] }

    static func read(_ agent: String, from disk: DiskCache) -> Transcript? {
        disk.read(file(agent)).flatMap { try? JSONDecoder().decode(Transcript.self, from: $0) }
    }

    subscript(agent: String) -> Transcript? {
        mutating get {
            if let hit = entries[agent] { return hit }
            guard let disk, let saved = Self.read(agent, from: disk) else { return nil }
            remember(saved, for: agent)
            return saved
        }
        set {
            guard let newValue else {
                recent.removeAll { $0 == agent }
                entries[agent] = nil
                return
            }
            let previous = entries[agent]
            remember(newValue, for: agent)
            guard let disk, previous?.storageKey != newValue.storageKey else { return }
            let name = Self.file(agent)
            Self.writes.async { disk.write(try? JSONEncoder().encode(newValue), as: name) }
        }
    }

    static let writes = DispatchQueue(label: "Ply.transcripts", qos: .utility)

    mutating func remember(_ transcript: Transcript, for agent: String) {
        recent.removeAll { $0 == agent }
        entries[agent] = transcript
        recent.append(agent)
        if recent.count > limit { entries[recent.removeFirst()] = nil }
    }
}
