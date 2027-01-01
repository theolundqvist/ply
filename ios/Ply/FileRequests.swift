import SwiftUI
import UniformTypeIdentifiers

/// A file an agent asked the user to fill in. What is entered here goes straight
/// to the host: never into a draft, the transcript cache or a message.
struct FileRequest: Codable, Identifiable, Hashable {
    let id, path: String
    let env: [String]
    let note: String
    let title: String?
    let replace: Bool

    var file: String { (path as NSString).lastPathComponent }
    var summary: String {
        let from = title.map { "\($0) · " } ?? ""
        guard let first = env.first else { return "\(from)Needs \(file) from you" }
        if env.count == 1 { return "\(from)Needs \(first) in \(file)" }
        return "\(from)Needs \(first) and \(env.count - 1) more in \(file)"
    }

    func answer(values: [String: String], text: String) -> [String: Any] {
        var fields: [String: Any] = ["op": "file-fill", "id": id]
        if env.isEmpty {
            fields["text"] = text
        } else {
            fields["env"] = values.filter { env.contains($0.key) }
        }
        return fields
    }
}

struct FileRequestPanel: View {
    let requests: [FileRequest]
    let bridge: SSHBridge
    let done: (FileRequest) -> Void
    @State private var open: FileRequest?

    var body: some View {
        VStack(spacing: 6) {
            ForEach(requests) { request in
                Button { open = request } label: {
                    HStack(spacing: 10) {
                        Circle().fill(Color(rgb: 0xffa64d)).frame(width: 8, height: 8)
                        Text(verbatim: request.summary).foregroundStyle(Color.ink).lineLimit(2)
                            .multilineTextAlignment(.leading)
                        Spacer(minLength: 0)
                        Text("Fill in").fontWeight(.medium).foregroundStyle(Appearance.shared.accent.color)
                    }
                    .font(.subheadline)
                    .padding(.horizontal, 14).frame(minHeight: 44)
                    .background(Color.surface, in: RoundedRectangle(cornerRadius: 14))
                    .contentShape(Rectangle())
                }.buttonStyle(.plain)
            }
        }
        .padding(.horizontal, 12).padding(.top, 6)
        .sheet(item: $open) { request in
            FileRequestForm(request: request, bridge: bridge) { done(request) }
        }
    }
}

struct FileRequestForm: View {
    let request: FileRequest
    let bridge: SSHBridge
    let done: () -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var values: [String: String] = [:]
    @State private var text = ""
    @State private var file: ChatUpload?
    @State private var sent = 0
    @State private var revealed = false
    @State private var choosing = false
    @State private var busy = false
    @State private var error: String?

    private var ready: Bool {
        if request.env.isEmpty { return file != nil || !text.isEmpty }
        return values.values.contains { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    if !request.note.isEmpty { Text(verbatim: request.note) }
                    Text(verbatim: request.path).font(.footnote.monospaced()).foregroundStyle(.secondary)
                }
                if request.env.isEmpty { contents } else { variables }
                if let error {
                    Section { Text(verbatim: error).foregroundStyle(.orange) }
                }
                Section {
                    Button("Decline", role: .destructive, action: decline)
                } footer: {
                    Text("Saved on the host. The contents stay out of the chat, but programs on the host, including agents, can read the file.")
                }
            }
            .disabled(busy)
            .navigationTitle("Fill in \(request.file)").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Later") { dismiss() }.disabled(busy)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if busy { ProgressView() } else { Button("Save", action: save).disabled(!ready) }
                }
            }
        }
        .interactiveDismissDisabled(busy || ready)
        .fileImporter(isPresented: $choosing, allowedContentTypes: [.data], onCompletion: choose)
    }

    private var variables: some View {
        Section {
            ForEach(request.env, id: \.self) { name in
                VStack(alignment: .leading, spacing: 6) {
                    Text(verbatim: name).font(.caption.monospaced()).foregroundStyle(.secondary)
                    HStack {
                        field(name)
                        // A secure field drops line breaks, so pasting into it would damage keys that have them.
                        PasteButton(payloadType: String.self) { strings in
                            Task { @MainActor in values[name] = strings.first }
                        }
                        .labelStyle(.iconOnly).buttonBorderShape(.capsule).tint(Color.dim)
                    }
                }
            }
            Toggle("Show values", isOn: $revealed)
        } footer: {
            Text("Blank values are left unchanged.")
        }
    }

    @ViewBuilder private func field(_ name: String) -> some View {
        let value = Binding(get: { values[name] ?? "" }, set: { values[name] = $0 })
        Group {
            if revealed {
                TextField("Value", text: value, axis: .vertical).lineLimit(1...4)
            } else {
                SecureField("Value", text: value)
            }
        }
        .font(.body.monospaced()).textInputAutocapitalization(.never).autocorrectionDisabled()
        // Not an account password: don't offer to save or fill one.
        .textContentType(.oneTimeCode)
    }

    private var contents: some View {
        Section {
            if let file {
                HStack {
                    Label { Text(verbatim: file.name).lineLimit(1).truncationMode(.middle) } icon: { Image(systemName: "doc") }
                    Spacer(minLength: 0)
                    Text(size(file)).font(.footnote).monospacedDigit().foregroundStyle(.secondary)
                }
                Button("Remove file", role: .destructive) { self.file = nil }
            } else {
                TextEditor(text: $text).font(.footnote.monospaced()).frame(minHeight: 160)
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
                    .accessibilityLabel("Contents")
                Button("Choose file…", systemImage: "paperclip") { choosing = true }
            }
        } header: {
            Text("Paste text or choose a file")
        } footer: {
            if request.replace { Text("An existing file will be replaced.") }
        }
    }

    private func size(_ file: ChatUpload) -> String {
        let total = ByteCountFormatter.string(fromByteCount: Int64(file.size), countStyle: .binary)
        guard busy, sent > 0 else { return total }
        return ByteCountFormatter.string(fromByteCount: Int64(sent), countStyle: .binary) + " / " + total
    }

    private func choose(_ result: Result<URL, Error>) {
        error = nil
        do {
            let url = try result.get()
            guard url.startAccessingSecurityScopedResource() else { throw Problem("Cannot read file.") }
            defer { url.stopAccessingSecurityScopedResource() }
            file = try ChatUpload(file: url)
        } catch { self.error = error.localizedDescription }
    }

    private func save() {
        send {
            var fields = request.answer(values: values, text: text)
            if let file {
                let saved = try await file.send(exchange: { try await bridge.call($0) }) { sent = $0 }
                fields["text"] = nil
                fields["upload"] = saved.path
                fields["name"] = file.name
            }
            return fields
        }
    }

    private func decline() {
        send { ["op": "file-decline", "id": request.id] }
    }

    private func send(_ prepare: @escaping @MainActor () async throws -> [String: Any]) {
        busy = true; error = nil; sent = 0
        Task { @MainActor in
            defer { busy = false }
            do {
                struct Reply: Decodable { let state: String }
                let fields = try await prepare()
                let _: Reply = try await bridge.call(fields)
                dismiss()
                done()
            } catch { self.error = error.localizedDescription }
        }
    }
}
