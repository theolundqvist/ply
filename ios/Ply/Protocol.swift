import Foundation

// The Rust daemon owns sessions, search, transcript windows, inference, tool
// execution and delivery receipts. This client never writes the Mac's workspace.
struct Hello: Codable {
    struct Models: Codable {
        let enabled: [String]
        let `default`: String
        let models: [String: String]?
    }
    let `protocol`: Int
    let cwd: String
    let models: Models
    let plugins: [String]?
}

struct Session: Codable, Identifiable, Hashable {
    let id: String
    let title: String
    let cwd: String
    let state: String
    let updated: Int64
    let started: Int64?
    let model, effort, resolved_effort, activity, snippet, parent: String?
    let handoff, handoff_effort: String?
    let handoff_seq: Int64?
    let next_check: Int64?
    let notice: Int64?
    let inferred: String?
    var running: Bool { state == "running" }
    var project: String { URL(fileURLWithPath: cwd).lastPathComponent }
    var date: Date { Date(timeIntervalSince1970: Double(updated) / 1000) }

    static func livePlaceholder(id: String, title: String, cwd: String, started: Int64, parent: String?) -> Session {
        Session(id: id, title: title, cwd: cwd, state: "running", updated: started, started: started,
                model: nil, effort: nil, resolved_effort: nil, activity: nil, snippet: nil, parent: parent,
                handoff: nil, handoff_effort: nil, handoff_seq: nil, next_check: nil, notice: nil, inferred: nil)
    }
}

struct DirectoryPage: Codable {
    struct Cursor: Codable { let id: String; let updated: Int64 }
    let rows: [Session]
    let next: Cursor?
}

struct FileRef: Codable, Hashable {
    let path: String
    let source, name, mime: String?
    var data: String?

    var html: Bool {
        let type = mime?.split(separator: ";").first?.trimmingCharacters(in: .whitespaces).lowercased()
        if type == "text/html" { return true }
        guard type == nil || type == "application/octet-stream" else { return false }
        return ["html", "htm"].contains(((name ?? source ?? path) as NSString).pathExtension.lowercased())
    }
    var imageExtension: String? {
        switch mime?.split(separator: ";", maxSplits: 1).first?.lowercased() {
        case "image/png": return "png"
        case "image/jpeg", "image/jpg": return "jpg"
        case "image/gif": return "gif"
        case "image/webp": return "webp"
        case "image/svg+xml": return "svg"
        case nil, "application/octet-stream":
            let ext = ((name ?? source ?? path) as NSString).pathExtension.lowercased()
            return ["png", "jpg", "jpeg", "gif", "webp", "svg"].contains(ext) ? ext : nil
        default: return nil
        }
    }

    var label: String {
        let file = name ?? source ?? path
        let label = file.isEmpty ? "Attachment" : URL(fileURLWithPath: file).lastPathComponent
        if html && !["htm", "html"].contains((label as NSString).pathExtension.lowercased()) { return "\(label).html" }
        if (label as NSString).pathExtension.isEmpty, let ext = imageExtension { return "\(label).\(ext)" }
        return label
    }
}

extension FileRef {
    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: CodingKeys.self)
        data = try fields.decodeIfPresent(String.self, forKey: .data)
        if data != nil {
            path = try fields.decodeIfPresent(String.self, forKey: .path) ?? ""
        } else {
            path = try fields.decode(String.self, forKey: .path)
        }
        source = try fields.decodeIfPresent(String.self, forKey: .source)
        name = try fields.decodeIfPresent(String.self, forKey: .name)
        mime = try fields.decodeIfPresent(String.self, forKey: .mime)
    }
}

enum MediaCell: Codable {
    case text(String), file(FileRef)
    init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if let text = try? container.decode(String.self) { self = .text(text) }
        else { self = .file(try container.decode(FileRef.self)) }
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .text(let text): try container.encode(text)
        case .file(let file): try container.encode(file)
        }
    }
}

enum Media: Codable {
    case files([FileRef]), table([[MediaCell]])
    private struct Table: Codable { let table: [[MediaCell]] }

    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .files(let files): try container.encode(files)
        case .table(let rows): try container.encode(Table(table: rows))
        }
    }

    init(from decoder: Decoder) throws {
        let value = try decoder.singleValueContainer()
        if let files = try? value.decode([FileRef].self) { self = .files(files) }
        else if let file = try? value.decode(FileRef.self) { self = .files([file]) }
        else { self = .table((try? value.decode(Table.self).table) ?? []) }
    }
}

struct Event: Codable, Identifiable {
    let seq: Int64
    let time: Int64?
    let kind: String
    var body: String
    var revision: Int64?
    var folded: Bool?
    var reply_phase: String?
    let calls: Int?
    let previous_reply: Int64?
    let sender, tool_id: String?
    let tool_index: Int?
    let tool_started: Int64?
    var tool_ms: Int?
    var clipped: Bool?
    let data: Media?
    var id: Int64 { seq }
    var tool: Bool { kind == "shell" || kind == "tool_call" }
    var hasText: Bool { !body.allSatisfy(\.isWhitespace) }
    var silent: Bool {
        (kind == "assistant" || kind == "error" || kind == "delta") && (!hasText || (reply_phase != "reply" && body == "NO_REPLY"))
    }
}

struct ReplyChange: Decodable {
    let seq, revision: Int64
    let body: String
    let folded: Bool
}

struct LiveActivity: Decodable, Equatable {
    struct Item: Decodable, Equatable {
        let id: String?
        let name: String
        let task: String
        let started: Int64

        var summary: String {
            task.trimmingCharacters(in: .whitespacesAndNewlines)
                .replacingOccurrences(of: "\r", with: " ")
                .replacingOccurrences(of: "\n", with: " ")
                .replacingOccurrences(of: "\t", with: " ")
        }
    }

    let subagents: [Item]?
    let tools: [Item]?
    let waiting_for: [String]?

    var runningSubagents: [Item] { subagents ?? [] }
    var runningTools: [Item] { tools ?? [] }
    var isEmpty: Bool { runningSubagents.isEmpty && runningTools.isEmpty }

    var waitingText: String? {
        guard let names = waiting_for, !names.isEmpty else { return nil }
        if names.count == 1 { return "Waiting for \(names[0])" }
        if names.count == 2 && names[0] != names[1] { return "Waiting for \(names[0]) and \(names[1])" }
        return "Waiting for \(names.count) subagents"
    }

    static func elapsed(_ seconds: Int) -> String {
        let s = max(0, seconds)
        if s < 60 { return "\(s)s" }
        if s < 3600 { return "\(s / 60)m \(s % 60)s" }
        return "\(s / 3600)h \(s / 60 % 60)m \(s % 60)s"
    }
}

struct Snapshot: Decodable {
    struct Children: Decodable, Equatable {
        let count: Int
        let running: [String]
        static let empty = Children(count: 0, running: [])
    }
    let sessions: [Session]
    let indicators: [String: Desktop.Indicator]?
    let events: [String: [Event]]
    let head: [String: Int64]?
    let older: [String: Bool]?
    let queued: [String: [String]]?
    let queue_seqs: [String: [Int64?]]?
    let edits: [String: [ReplyChange]]?
    let edit_head: [String: Int64]?
    let children: [String: Children]?
    let live_activity: [String: LiveActivity]?
    let file_requests: [String: [FileRequest]]?
}

struct History: Decodable {
    let events: [Event]
    let edit_head: Int64?
    let older: Bool?
    let input: String?
}

struct Transcript: Codable {
    private(set) var version = UUID()
    private(set) var cursor: Int64 = 0
    private(set) var editHead: Int64?
    private(set) var before: Int64?
    private(set) var events: [Event] = []
    private(set) var stream: [Event] = []
    private(set) var windowStart: Int64 = 0
    static let pageSize = 200
    var older: Bool { before != nil }
    var storageKey: [Int64?] { [events.first?.seq, events.last?.seq, Int64(events.count), editHead, before] }

    mutating func apply(_ snapshot: Snapshot, for id: String) {
        version = UUID()
        let incoming = snapshot.events[id] ?? []
        if cursor == 0, snapshot.older?[id] == true {
            windowStart = incoming.first?.seq ?? (snapshot.head?[id] ?? 0) + 1
            before = windowStart
        }
        for event in incoming where event.seq > cursor {
            cursor = event.seq
            if let previous = event.previous_reply,
               let i = events.lastIndex(where: { $0.seq == previous }), events[i].reply_phase == nil {
                events[i].reply_phase = event.kind == "end" ? "final" : "progress"
            }
            switch event.kind {
            case "delta":
                guard !event.body.isEmpty else { continue }
                if let last = stream.indices.last, stream[last].reply_phase == event.reply_phase {
                    stream[last].body += event.body
                } else {
                    stream.append(event)
                }
            case "end": stream = []
            case "assistant", "error":
                stream = []
                if !event.silent { events.append(event) }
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
        if let head = snapshot.edit_head?[id] { editHead = head }
        if let changes = snapshot.edits?[id] {
            for change in changes {
                guard let i = events.lastIndex(where: { $0.seq == change.seq && $0.kind == "assistant" }),
                      change.revision > (events[i].revision ?? 0) else { continue }
                events[i].body = change.body
                events[i].revision = change.revision
                events[i].folded = change.folded
            }
        }
    }

    mutating func prepend(_ page: History) {
        version = UUID()
        let boundary = before ?? events.first?.seq ?? Int64.max
        guard let first = page.events.first?.seq, first < boundary else { before = nil; return }
        before = page.older == true ? first : nil
        events.insert(contentsOf: page.events.lazy.filter {
            $0.seq < boundary && $0.kind != "delta" && !$0.silent
        }, at: 0)
    }
}

// Prefer the session ID: phone-only panes have temporary negative IDs until
// the desktop saves the layout. Non-chat tabs have a real pane ID instead.
struct PaneSplit: Codable, Hashable {
    let pane: Int
    let agent: String?
    var draftSlot: String { agent.map { "split:agent:\($0)" } ?? "split:pane:\(pane)" }
    var target: [String: Any] { ["split": agent.map { $0 as Any } ?? pane] }
}

struct Delivery: Codable {
    let key: String
    let agent: String?
    var pane: Int?
    var split: PaneSplit?
    var clear: String?
    var project: Bool?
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
            if let clear { fields["mobile_tab"] = ["clear": clear] }
            else if let split { fields["mobile_tab"] = split.target }
            else { fields["mobile_tab"] = pane.map { $0 as Any } ?? "new" }
            if project == true { fields["mobile_project"] = true }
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
    func call<T: Decodable>(_ fields: [String: Any], retryStale: Bool = false, fastResume: Bool = false) async throws -> T {
        try Self.decode(await request(Self.line(fields), retryStale: retryStale, fastResume: fastResume))
    }

    static func line(_ fields: [String: Any]) throws -> Data {
        var data = try JSONSerialization.data(withJSONObject: fields)
        data.append(10)
        return data
    }

    static func decode<T: Decodable>(_ reply: Data) throws -> T {
        let envelope = try JSONDecoder().decode(Envelope<T>.self, from: reply)
        if let error = envelope.error { throw Problem(error) }
        guard let value = envelope.ok else { throw Problem("Invalid response from Ply.") }
        return value
    }

    func hello() async throws -> Hello {
        let info: Hello = try await call(["op": "hello", "plugins": true], retryStale: true, fastResume: true)
        guard info.protocol == 1 else { throw Problem("Unsupported Ply protocol.") }
        return info
    }

    func sessions(query: String, parent: String?, after: DirectoryPage.Cursor? = nil) async throws -> DirectoryPage {
        let term = query.trimmingCharacters(in: .whitespacesAndNewlines)
        let search = (1...2).contains(term.unicodeScalars.count) ? "title:\(term)" : term
        var request: [String: Any] = ["op": "sessions", "query": search, "grouped": parent == nil, "limit": 50, "steps": false]
        request["parent"] = parent
        if let after { request["after"] = ["id": after.id, "updated": after.updated] as [String: Any] }
        return try await call(request, retryStale: true, fastResume: true)
    }

    func snapshot(_ id: String, after cursor: Int64, editHead: Int64? = nil) async throws -> Snapshot {
        var request: [String: Any] = ["op": "desktop", "opened": [id: cursor], "windowed": true, "tool_previews": true, "children": [id],
                                      "mobile_children": true, "indicators": [] as [String], "live_activity": true, "file_requests": true, "usage": false]
        if let editHead { request["edit_after"] = [id: editHead] }
        return try await call(request, retryStale: true, fastResume: true)
    }

    func command(_ op: String, _ args: [String]) async throws {
        struct Result: Decodable {}
        let _: Result = try await call(["op": op, "args": args])
    }

    func rememberPhoto(_ upload: ChatUpload, as file: FileRef) {
        guard let data = upload.photoJPEG, data.count <= uploadedPhotos.totalCostLimit, !file.path.isEmpty else { return }
        uploadedPhotos.setObject(data as NSData, forKey: file.path as NSString, cost: data.count)
    }

    func mediaBytes(_ file: FileRef, limitMB: Int) async throws -> Data {
        try Task.checkCancellation()
        if let encoded = file.data {
            let limit = limitMB * 1024 * 1024
            guard encoded.utf8.count <= (limit + 2) / 3 * 4 else { throw Problem("Preview is larger than \(limitMB) MB.") }
            guard let data = Data(base64Encoded: encoded), data.count <= limit else { throw Problem("Invalid attachment.") }
            return data
        }
        if let photo = uploadedPhotos.object(forKey: file.path as NSString) {
            guard photo.length <= limitMB * 1024 * 1024 else { throw Problem("Preview is larger than \(limitMB) MB.") }
            return photo as Data
        }
        return try await chunks(["op": "media", "path": file.path], limitMB: limitMB).data
    }

    func chunks(_ fields: [String: Any], limitMB: Int, writingTo output: FileHandle? = nil) async throws -> (data: Data, mime: String?, kind: String?) {
        struct Chunk: Decodable { let offset, size: Int; let base64: String; let mime, kind: String? }
        let limit = limitMB * 1024 * 1024
        var bytes = Data(), offset = 0, size: Int?, mime: String?, kind: String?
        repeat {
            var request = fields
            request["offset"] = offset
            let chunk: Chunk = try await call(request)
            try Task.checkCancellation()
            guard chunk.size <= limit else { throw Problem("Preview is larger than \(limitMB) MB.") }
            guard size == nil || size == chunk.size, let part = Data(base64Encoded: chunk.base64),
                  chunk.offset == offset + part.count, chunk.offset <= chunk.size,
                  !part.isEmpty || chunk.offset == chunk.size else { throw Problem("Invalid download cursor.") }
            if size == nil {
                (mime, kind) = (chunk.mime, chunk.kind)
                if output == nil {
                    if chunk.offset == chunk.size { return (part, mime, kind) }
                    bytes.reserveCapacity(chunk.size)
                }
                size = chunk.size
            }
            if let output { try output.write(contentsOf: part) } else { bytes.append(part) }
            offset = chunk.offset
        } while offset != size
        return (bytes, mime, kind)
    }

    func download(_ file: FileRef) async throws -> URL {
        let directory = URL.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        let url = directory.appending(component: file.label)
        do {
            if file.data != nil || uploadedPhotos.object(forKey: file.path as NSString) != nil {
                let bytes = try await mediaBytes(file, limitMB: 64)
                try bytes.write(to: url, options: .completeFileProtection)
            } else {
                try Data().write(to: url, options: .completeFileProtection)
                let handle = try FileHandle(forWritingTo: url)
                defer { try? handle.close() }
                _ = try await chunks(["op": "media", "path": file.path], limitMB: ChatUpload.limitMB, writingTo: handle)
            }
            return url
        } catch {
            try? FileManager.default.removeItem(at: directory)
            throw error
        }
    }
}
