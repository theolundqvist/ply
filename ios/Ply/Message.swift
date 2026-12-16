import SwiftUI

struct Message: View {
    let event: Event
    let agent: String
    let bridge: SSHBridge
    let open: (FileRef) -> Void
    @State private var expanded = false
    @State private var output: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if event.tool {
                DisclosureGroup(isExpanded: $expanded) {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(event.body).foregroundStyle(Color(rgb: 0x00ff88))
                        Text(output ?? "Loading output…")
                    }.font(.caption.monospaced()).textSelection(.enabled)
                } label: {
                    HStack {
                        Image(systemName: "terminal")
                        Text(event.body.prefix(120)).lineLimit(1)
                        Spacer()
                        if let ms = event.tool_ms { Text("\(ms)ms") }
                    }.font(.caption.monospaced()).foregroundStyle(.secondary)
                }
                .task(id: "\(expanded)-\(event.tool_ms ?? -1)") {
                    guard expanded else { return }
                    do {
                        let result: History = try await bridge.call(["op": "transcript", "agent": agent, "tool": event.seq])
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
                    .padding(.horizontal, 12).padding(.vertical, 8)
                    .background(Color(rgb: 0x303030), in: RoundedRectangle(cornerRadius: 12))
                    .containerRelativeFrame(.horizontal, alignment: .trailing) { width, _ in width * 0.84 }
                    .frame(maxWidth: .infinity, alignment: .trailing)
            } else {
                contents
            }
        }.contextMenu {
            if !event.body.isEmpty {
                Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = event.body }
            }
        }
    }

    private var contents: some View {
        VStack(alignment: .leading, spacing: 8) {
            if event.kind == "error" {
                Text(verbatim: event.body).font(.subheadline.monospaced())
                    .foregroundStyle(Color(rgb: 0xff9285)).textSelection(.enabled)
            } else if !event.body.isEmpty {
                RichText(source: event.body).equatable()
            }
            switch event.data {
            case .files(let files):
                ForEach(files.indices, id: \.self) { index in
                    attachment(files[index])
                        .padding(.horizontal, 12)
                        .background(Color.white.opacity(0.06), in: RoundedRectangle(cornerRadius: 10))
                }
            case .table(let rows):
                if let columns = rows.lazy.map(\.count).max(), columns > 0 {
                    MessageTable(rows: rows.count, columns: columns) { row, column in
                        if rows[row].indices.contains(column) {
                            switch rows[row][column] {
                            case .text(let text): Text(verbatim: text).textSelection(.enabled)
                            case .file(let file): attachment(file)
                            }
                        }
                    }
                }
            case nil: EmptyView()
            }
        }
    }

    private func attachment(_ file: FileRef) -> some View {
        Button { open(file) } label: {
            Label(file.label, systemImage: "paperclip")
                .font(.subheadline.weight(.medium)).foregroundStyle(Color.messageLink)
                .frame(minHeight: 40, alignment: .leading).contentShape(Rectangle())
        }.buttonStyle(.plain)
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
    let agent: String
    let bridge: SSHBridge
    let open: (FileRef) -> Void
    @State private var expanded = false

    var body: some View {
        if row.tools.isEmpty {
            Message(event: row.event, agent: agent, bridge: bridge, open: open)
        } else {
            VStack(alignment: .leading, spacing: 10) {
                Button { expanded.toggle() } label: {
                    HStack(spacing: 8) {
                        Image(systemName: expanded ? "chevron.down" : "chevron.right").font(.caption2)
                        Text(row.tools.count == 1 ? "1 tool call" : "\(row.tools.count) tool calls")
                        Spacer()
                    }.font(.subheadline.monospaced()).foregroundStyle(Color.dim)
                        .frame(minHeight: 32).contentShape(Rectangle())
                }.buttonStyle(.plain)
                if expanded {
                    ForEach(row.tools) { tool in
                        Message(event: tool, agent: agent, bridge: bridge, open: open)
                    }.padding(.leading, 14)
                }
            }
        }
    }
}
