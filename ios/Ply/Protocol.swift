import Foundation

// The Rust daemon owns sessions, search, transcript windows, inference, tool
// execution and delivery receipts. This client never writes the Mac's workspace.
struct Hello: Decodable {
    struct Models: Decodable {
        let enabled: [String]
        let `default`: String
        let models: [String: String]?
    }
    let `protocol`: Int
    let cwd: String
    let models: Models
}

struct Session: Decodable, Identifiable, Hashable {
    let id: String
    let title: String
    let cwd: String
    let state: String
    let updated: Int64
    let model, effort, resolved_effort, activity, snippet: String?
    let notice: Int64?
    var running: Bool { state == "running" }
    var project: String { URL(fileURLWithPath: cwd).lastPathComponent }
    var date: Date { Date(timeIntervalSince1970: Double(updated) / 1000) }
}

struct DirectoryPage: Decodable {
    struct Cursor: Decodable { let id: String; let updated: Int64 }
    let rows: [Session]
    let next: Cursor?
}

struct FileRef: Codable, Hashable {
    let path: String
    let source, name, mime: String?
    var label: String { URL(fileURLWithPath: name ?? source ?? path).lastPathComponent }
}

enum MediaCell: Decodable {
    case text(String), file(FileRef)
    init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if let text = try? container.decode(String.self) { self = .text(text) }
        else { self = .file(try container.decode(FileRef.self)) }
    }
}

enum Media: Decodable {
    case files([FileRef]), table([[MediaCell]])

    init(from decoder: Decoder) throws {
        struct Table: Decodable { let table: [[MediaCell]] }
        let value = try decoder.singleValueContainer()
        if let files = try? value.decode([FileRef].self) { self = .files(files) }
        else if let file = try? value.decode(FileRef.self) { self = .files([file]) }
        else { self = .table((try? value.decode(Table.self).table) ?? []) }
    }
}

struct Event: Decodable, Identifiable {
    let seq: Int64
    let kind, body: String
    let sender, tool_id: String?
    let tool_index: Int?
    let tool_started: Int64?
    var tool_ms: Int?
    let data: Media?
    var id: Int64 { seq }
    var tool: Bool { kind == "shell" || kind == "tool_call" }
}

struct Snapshot: Decodable {
    struct Children: Decodable { let count: Int; let running: [String] }
    struct Usage: Decodable { let agent: String; let tokens: Int?; let usd: Double? }
    let sessions: [Session]
    let events: [String: [Event]]
    let head: [String: Int64]?
    let older: [String: Bool]?
    let queued: [String: [String]]?
    let children: [String: Children]?
    let usage: [Usage]?
}

struct History: Decodable {
    let events: [Event]
    let older: Bool?
}

struct Transcript {
    private(set) var cursor: Int64 = 0
    private(set) var older = false
    private(set) var events: [Event] = []
    private(set) var stream = ""

    mutating func apply(_ snapshot: Snapshot, for id: String) {
        if cursor == 0 { older = snapshot.older?[id] ?? false }
        for event in snapshot.events[id] ?? [] where event.seq > cursor {
            cursor = event.seq
            switch event.kind {
            case "delta": stream += event.body
            case "end": stream = ""
            case "assistant", "error":
                stream = ""
                if !event.body.isEmpty && event.body != "NO_REPLY" { events.append(event) }
            case "shell_end", "tool_result":
                if let i = events.lastIndex(where: { $0.tool && $0.tool_id == event.tool_id && $0.tool_index == event.tool_index }) {
                    events[i].tool_ms = event.tool_ms
                }
            case "output": break // Fetch output only when its disclosure opens.
            default: events.append(event)
            }
        }
        // The first window elides old tool output and already includes the current delta.
        if let head = snapshot.head?[id] { cursor = max(cursor, head) }
    }

    mutating func prepend(_ page: History) {
        let first = events.first?.seq ?? Int64.max
        events.insert(contentsOf: page.events.filter { $0.seq < first && $0.kind != "delta" && $0.body != "NO_REPLY" }, at: 0)
        older = page.older ?? false
    }
}

struct Delivery: Codable {
    let key: String
    let agent: String?
    let text, cwd, model, effort: String
    let steer: Bool
    let attachments: [FileRef]

    var request: [String: Any] {
        var fields: [String: Any] = ["key": key]
        if let agent {
            fields["op"] = "send"
            fields["args"] = [agent, steer ? "--steer" : "--queue", "--", text]
        } else {
            fields["op"] = "spawn"
            fields["cwd"] = cwd
            fields["args"] = ["-m", model, "-e", effort, "--", text]
        }
        if !attachments.isEmpty {
            fields["attachments"] = attachments.map { ["path": $0.path, "name": $0.label, "mime": $0.mime ?? "application/octet-stream"] }
        }
        return fields
    }

    struct Receipt: Decodable { let id, key: String; let accepted: Bool }
    func validate(_ receipt: Receipt) throws -> String {
        guard receipt.accepted, receipt.key == key, !receipt.id.isEmpty, agent == nil || agent == receipt.id
        else { throw Problem("Missing delivery receipt. Retry with the same message ID.") }
        return receipt.id
    }
}

private struct Envelope<T: Decodable>: Decodable {
    let ok: T?
    let error: String?
}

extension SSHBridge {
    func call<T: Decodable>(_ fields: [String: Any]) async throws -> T {
        var data = try JSONSerialization.data(withJSONObject: fields)
        data.append(10)
        let reply = try await request(data)
        let envelope = try JSONDecoder().decode(Envelope<T>.self, from: reply)
        if let error = envelope.error { throw Problem(error) }
        guard let value = envelope.ok else { throw Problem("Invalid response from Ply.") }
        return value
    }

    func hello() async throws -> Hello {
        let info: Hello = try await call(["op": "hello"])
        guard info.protocol == 1 else { throw Problem("Unsupported Ply protocol.") }
        return info
    }

    func sessions(query: String, parent: String?, after: DirectoryPage.Cursor? = nil) async throws -> DirectoryPage {
        var request: [String: Any] = ["op": "sessions", "query": query, "limit": 50]
        request["parent"] = parent
        if let after { request["after"] = ["id": after.id, "updated": after.updated] as [String: Any] }
        return try await call(request)
    }

    func snapshot(_ id: String, after cursor: Int64) async throws -> Snapshot {
        try await call(["op": "desktop", "opened": [id: cursor], "windowed": true, "children": [id]])
    }

    func command(_ op: String, _ args: [String]) async throws {
        struct Result: Decodable {}
        let _: Result = try await call(["op": op, "args": args])
    }

    func upload(name: String, bytes: Data) async throws -> FileRef {
        struct Chunk: Decodable { let token, path, name, mime: String?; let offset: Int? }
        var offset = 0, token: String?
        repeat {
            let end = min(offset + 384 * 1024, bytes.count)
            var fields: [String: Any] = ["op": "upload", "name": name, "offset": offset,
                                         "base64": bytes[offset..<end].base64EncodedString(), "final": end == bytes.count]
            fields["token"] = token
            let reply: Chunk = try await call(fields)
            if end == bytes.count, let path = reply.path {
                return FileRef(path: path, source: nil, name: reply.name, mime: reply.mime)
            }
            guard reply.offset == end, let next = reply.token else { throw Problem("Invalid upload cursor.") }
            token = next
            offset = end
        } while offset < bytes.count
        throw Problem("Missing upload receipt.")
    }

    func download(_ file: FileRef) async throws -> URL {
        struct Chunk: Decodable { let offset, size: Int; let base64: String }
        var bytes = Data(), size: Int?
        repeat {
            let chunk: Chunk = try await call(["op": "media", "path": file.path, "offset": bytes.count])
            guard chunk.size <= 64 * 1024 * 1024 else { throw Problem("Preview is larger than 64 MB.") }
            guard size == nil || size == chunk.size, let part = Data(base64Encoded: chunk.base64),
                  chunk.offset == bytes.count + part.count, chunk.offset <= chunk.size,
                  !part.isEmpty || chunk.offset == chunk.size else { throw Problem("Invalid download cursor.") }
            size = chunk.size
            bytes.append(part)
        } while bytes.count != size
        let directory = URL.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        let url = directory.appending(component: file.label)
        try bytes.write(to: url, options: .completeFileProtection)
        return url
    }
}

extension Transcript {
    struct Row: Identifiable {
        let event: Event
        var tools: [Event]
        var id: Int64 { event.seq }
    }

    // Group after merging pages so a run spanning a page boundary stays one row.
    var rows: [Row] {
        var result: [Row] = []
        var group: Int?
        for event in events {
            if event.tool, let group {
                result[group].tools.append(event)
                continue
            }
            // Media stays visible without splitting a run of commands.
            if event.kind != "media" { group = event.tool ? result.count : nil }
            result.append(Row(event: event, tools: event.tool ? [event] : []))
        }
        return result
    }
}
