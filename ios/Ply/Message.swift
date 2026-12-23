import SwiftUI

extension Event {
    @MainActor var richText: some View {
        RichText(source: body).equatable().opacity(progress ? 0.7 : 1)
    }
}

struct Message: View {
    let event: Event
    let view: ToolView
    let agent: String
    let bridge: SSHBridge
    let open: (FileRef) -> Void
    @State private var expanded: Bool
    @State private var output: String?
    @State private var input: String?
    @State private var showVersions = false
    @State private var versions: [Version] = []
    @State private var versionError: String?
    private struct Version: Decodable {
        let body: String
        let folded: Bool
    }
    private struct Versions: Decodable { let versions: [Version] }

    init(event: Event, view: ToolView, agent: String, bridge: SSHBridge, open: @escaping (FileRef) -> Void) {
        self.event = event; self.view = view; self.agent = agent; self.bridge = bridge; self.open = open
        _expanded = State(initialValue: view == .full)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if event.tool {
                DisclosureGroup(isExpanded: $expanded) {
                    VStack(alignment: .leading, spacing: 8) {
                        if view != .inputs { Text(input ?? event.body).foregroundStyle(Color(rgb: 0x00ff88)) }
                        Text(output ?? "Loading output…")
                    }.font(.caption.monospaced()).textSelection(.enabled)
                } label: {
                    HStack {
                        Image(systemName: "terminal")
                        if view == .inputs { Text(input ?? event.body) } else { Text(event.body.prefix(120)).lineLimit(1) }
                        Spacer()
                        if let ms = event.tool_ms { Text("\(ms)ms") }
                    }.font(.caption.monospaced()).foregroundStyle(.secondary)
                }
                .onChange(of: view) { _, level in expanded = level == .full }
                .task(id: "\(expanded)-\(view == .inputs)-\(event.tool_ms ?? -1)") {
                    guard expanded || view == .inputs && event.clipped == true && input == nil else { return }
                    do {
                        let result = try await tool()
                        if event.clipped == true { input = result.input }
                        let body = result.events.map(\.body).joined()
                        output = body.isEmpty ? "No output" : body
                    } catch { output = error.localizedDescription }
                }
            } else if let sender = event.sender {
                VStack(alignment: .leading, spacing: 6) {
                    Label("IPC · \(sender)", systemImage: "arrow.triangle.branch")
                        .font(.caption.weight(.semibold)).foregroundStyle(Color.dim)
                    contents
                }
                .padding(11).background(Color.surface, in: RoundedRectangle(cornerRadius: 10))
            } else if event.kind == "user" {
                contents
                    .padding(.horizontal, 14).padding(.vertical, 10)
                    .background(Color(rgb: 0x303030), in: RoundedRectangle(cornerRadius: 19, style: .continuous))
                    .containerRelativeFrame(.horizontal, alignment: .trailing) { width, _ in width * 0.84 }
                    .frame(maxWidth: .infinity, alignment: .trailing)
            } else if event.folded == true {
                DisclosureGroup("Earlier update") {
                    VStack(alignment: .leading, spacing: 6) { revisedContents }
                        .frame(maxWidth: .infinity, alignment: .leading)
                }.tint(Color.dim)
            } else {
                revisedContents
            }
        }.frame(maxWidth: .infinity, alignment: .leading).contextMenu {
            if !event.body.isEmpty {
                Button("Copy", systemImage: "doc.on.doc") {
                    guard event.clipped == true && input == nil else {
                        UIPasteboard.general.string = input ?? event.body
                        return
                    }
                    Task { UIPasteboard.general.string = (try? await tool().input) ?? event.body }
                }
            }
        }
    }

    private func tool() async throws -> History {
        try await bridge.call(["op": "transcript", "agent": agent, "tool": event.seq])
    }

    @ViewBuilder private var revisedContents: some View {
        contents
        if let revision = event.revision, revision > 0 {
            Button(showVersions ? "Hide history" : "Show edit history") { showVersions.toggle() }
                .font(.caption).foregroundStyle(Color.dim)
            if showVersions {
                VStack(alignment: .leading, spacing: 8) {
                    if let versionError { Text(versionError) }
                    else if versions.isEmpty { ProgressView() }
                    ForEach(versions.indices, id: \.self) { index in
                        let version = versions[index]
                        Text((index == 0 ? "Original" : "Version \(index + 1)") + (version.folded ? " · folded" : ""))
                            .font(.caption.bold()).foregroundStyle(Color.dim)
                        Text(verbatim: version.body).font(.subheadline).textSelection(.enabled)
                    }
                }
                .padding(10).background(Color.surface, in: RoundedRectangle(cornerRadius: 8))
                .task(id: revision) {
                    versionError = nil
                    do {
                        let result: Versions = try await bridge.call(["op":"revision-history", "agent":agent, "seq":event.seq])
                        if !Task.isCancelled { versions = result.versions }
                    } catch { if !Task.isCancelled { versionError = error.localizedDescription } }
                }
                .onDisappear { versions = [] }
            }
        }
    }

    private var contents: some View {
        VStack(alignment: .leading, spacing: 8) {
            if event.kind == "error" {
                Text(verbatim: event.body).font(.subheadline.monospaced())
                    .foregroundStyle(Color(rgb: 0xff9285)).textSelection(.enabled)
            } else if showsBody {
                event.richText
            }
            switch event.data {
            case .files(let files):
                ForEach(files.indices, id: \.self) { index in
                    Attachment(file: files[index], bridge: bridge,
                               placement: event.kind == "user" && event.sender == nil ? .human : .media, open: open)
                }
            case .table(let rows):
                if let columns = rows.lazy.map(\.count).max(), columns > 0 {
                    MessageTable(rows: rows.count, columns: columns) { row, column in
                        if rows[row].indices.contains(column) {
                            switch rows[row][column] {
                            case .text(let text): Text(verbatim: text).textSelection(.enabled)
                            case .file(let file): Attachment(file: file, bridge: bridge, placement: .cell, open: open)
                            }
                        }
                    }
                }
            case nil: EmptyView()
            }
        }
    }

    private var showsBody: Bool {
        if event.kind == "media", case .files(let files) = event.data, files.first?.path == event.body { return false }
        return !event.body.isEmpty
    }
}

struct ModelPicker: View {
    @Environment(Workspace.self) private var workspace
    @Environment(\.dismiss) private var dismiss
    @State var model: String
    @State var effort: String
    let save: (String, String) async throws -> Void
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Form {
                if let catalog = workspace.hello?.models {
                    Picker("Model", selection: $model) {
                        ForEach(catalog.enabled, id: \.self) { key in Text(catalog.models?[key] ?? key).tag(key) }
                    }.pickerStyle(.inline)
                }
                Picker("Effort", selection: $effort) {
                    ForEach(["auto", "low", "medium", "high", "xhigh"], id: \.self) { Text($0.capitalized).tag($0) }
                }
                if let error { Text(error).foregroundStyle(.orange) }
            }.navigationTitle("Model and effort").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        Task {
                            do { try await save(model, effort); dismiss() }
                            catch { self.error = error.localizedDescription }
                        }
                    }
                }
            }
        }.presentationDetents([.medium, .large])
    }
}

struct TranscriptRow: View {
    let row: Transcript.Row
    let view: ToolView
    let agent: String
    let bridge: SSHBridge
    let open: (FileRef) -> Void
    @State private var expanded = false

    var body: some View {
        if row.work.isEmpty {
            Message(event: row.event, view: view, agent: agent, bridge: bridge, open: open)
        } else {
            VStack(alignment: .leading, spacing: 10) {
                Button { expanded.toggle() } label: {
                    HStack(spacing: 8) {
                        Image(systemName: expanded ? "chevron.down" : "chevron.right").font(.caption2)
                        Text(row.summary)
                        Spacer()
                    }.font(.subheadline).foregroundStyle(Color.dim)
                        .frame(minHeight: 32).contentShape(Rectangle())
                }.buttonStyle(.plain)
                if expanded {
                    ForEach(row.work) { event in
                        Message(event: event, view: .calls, agent: agent, bridge: bridge, open: open)
                    }.padding(.leading, 14)
                }
            }.onChange(of: view) { expanded = false }
        }
    }
}
