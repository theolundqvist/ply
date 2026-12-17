import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

@MainActor @Observable
final class ComposerUpload {
    private var selection: UUID?
    private var task: Task<Void, Never>?
    private(set) var preparation: Progress?
    private(set) var name = ""
    private(set) var total = 0
    private(set) var sent = 0
    var active: Bool { preparation != nil || task != nil }
    var error: String?

    func cancel() {
        selection = nil
        preparation?.cancel()
        preparation = nil
        task?.cancel()
        task = nil
    }

    func select(_ item: PhotosPickerItem, draft: ChatDraft, bridge: SSHBridge) {
        guard !active else { return }
        error = nil
        name = item.supportedContentTypes.contains { $0.conforms(to: .movie) } ? "Preparing video…" : "Preparing photo…"
        total = 0
        let id = UUID()
        selection = id
        preparation = item.loadTransferable(type: ChatUpload.self) { [weak self] result in
            Task { @MainActor in
                guard let self, self.selection == id, self.preparation != nil else { return }
                self.preparation = nil
                do {
                    guard let file = try result.get() else { throw Problem("Cannot read photo or video.") }
                    self.start(draft, bridge: bridge) { file }
                } catch { self.error = error.localizedDescription }
            }
        }
    }

    func select(_ url: URL, draft: ChatDraft, bridge: SSHBridge) {
        guard !active else { return }
        name = "Preparing file…"
        guard url.startAccessingSecurityScopedResource() else { error = "Cannot read file."; return }
        start(draft, bridge: bridge, scoped: url) { try ChatUpload(file: url) }
    }

    private func start(_ draft: ChatDraft, bridge: SSHBridge, scoped: URL? = nil,
                       read: @escaping @Sendable () throws -> ChatUpload) {
        error = nil
        total = 0
        sent = 0
        task = Task {
            defer {
                scoped?.stopAccessingSecurityScopedResource()
                if !Task.isCancelled { task = nil }
            }
            do {
                let file = try await Task.detached(priority: .userInitiated, operation: read).value
                try Task.checkCancellation()
                name = file.name
                total = file.size
                let ref = try await file.send(exchange: { try await bridge.call($0) }) { offset in
                    if !Task.isCancelled { self.sent = offset }
                }
                try Task.checkCancellation()
                bridge.rememberPhoto(file, as: ref)
                draft.attach(ref)
            } catch {
                if !Task.isCancelled { self.error = error.localizedDescription }
            }
        }
    }
}

struct ComposerAttachments: View {
    let draft: ChatDraft
    let upload: ComposerUpload
    let bridge: SSHBridge
    let open: (FileRef) -> Void

    var body: some View {
        if upload.active {
            HStack(spacing: 8) {
                VStack(alignment: .leading, spacing: 5) {
                    HStack {
                        Text(verbatim: upload.name).lineLimit(1).truncationMode(.middle)
                        Spacer(minLength: 0)
                        if upload.total > 0 {
                            Text("\(size(upload.sent)) / \(size(upload.total))").monospacedDigit().foregroundStyle(.secondary)
                        }
                    }.font(.caption)
                    if let progress = upload.preparation {
                        ProgressView(progress).labelsHidden().progressViewStyle(.linear)
                    } else if upload.total > 0 {
                        ProgressView(value: Double(upload.sent), total: Double(upload.total)).accessibilityLabel("Uploading")
                    }
                }
                Button { upload.cancel() } label: {
                    Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary)
                        .frame(width: 44, height: 44).contentShape(Rectangle())
                }.buttonStyle(.plain).accessibilityLabel("Cancel upload")
            }.padding(.leading, 8)
        }
        if !draft.files.isEmpty {
            ScrollView(.horizontal) {
                LazyHStack(spacing: 10) {
                    ForEach(Array(draft.files.enumerated()), id: \.element.path) { index, file in
                        HStack(spacing: 0) {
                            Text("#\(index + 1)").font(.caption.weight(.medium)).monospacedDigit()
                                .foregroundStyle(.secondary).padding(.horizontal, 7)
                            Attachment(file: file, bridge: bridge, placement: .composer, open: open)
                            if draft.pending == nil {
                                Button { draft.remove(file) } label: {
                                    Image(systemName: "xmark.circle.fill").frame(width: 38, height: 44).contentShape(Rectangle())
                                }.accessibilityLabel("Remove \(file.label)").foregroundStyle(.secondary)
                            }
                        }.padding(4).background(Color.white.opacity(0.07), in: RoundedRectangle(cornerRadius: 14))
                    }
                }
            }
            .frame(height: draft.files.contains { $0.imageExtension != nil } ? 72 : 52)
            .scrollIndicators(.hidden).scrollBounceBehavior(.basedOnSize, axes: .horizontal)
        }
    }

    private func size(_ bytes: Int) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .binary)
    }
}
