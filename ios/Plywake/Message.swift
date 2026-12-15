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
                        Text(event.body).foregroundStyle(Color.ply)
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
            } else if event.kind == "user" {
                if let sender = event.sender { Text(sender).font(.caption).foregroundStyle(.secondary) }
                Text(event.body).textSelection(.enabled).padding(12)
                    .background(Color.ply.opacity(0.13), in: RoundedRectangle(cornerRadius: 16))
                    .frame(maxWidth: .infinity, alignment: .trailing)
            } else if !event.body.isEmpty {
                Text((try? AttributedString(markdown: event.body, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(event.body))
                    .foregroundStyle(event.kind == "error" ? Color.orange : .primary)
                    .textSelection(.enabled).lineSpacing(3)
            }
            if let rows = event.data?.rows, !rows.isEmpty {
                ScrollView(.horizontal) {
                    Grid(alignment: .leading) {
                        ForEach(rows.indices, id: \.self) { i in
                            GridRow {
                                ForEach(rows[i].indices, id: \.self) { j in
                                    switch rows[i][j] {
                                    case .text(let s): Text(s).bold(i == 0)
                                    case .file(let f): Button(f.label, systemImage: "paperclip") { open(f) }
                                    }
                                }
                            }
                        }
                    }.font(.subheadline)
                }
            }
        }.contextMenu { Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = event.body } }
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
