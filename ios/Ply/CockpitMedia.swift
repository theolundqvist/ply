import QuickLook
import SwiftUI
import UniformTypeIdentifiers

extension EnvironmentValues {
    @Entry var cockpitMedia: SSHBridge? = nil
}

struct CockpitMedia: View {
    let url: URL
    let bridge: SSHBridge
    @State private var still: UIImage?
    @State private var kind: String?
    @State private var problem: String?
    @State private var opening = false
    @State private var preview: URL?

    static func supports(_ url: URL) -> Bool {
        url.scheme == "https" && url.user == nil && url.port == nil
            && ["github.com", "private-user-images.githubusercontent.com", "raw.githubusercontent.com"].contains(url.host()?.lowercased())
    }

    static func markdown(_ body: String) -> String {
        var fence: Substring?
        return body.replacing(#/<!--[\s\S]*?-->/#, with: "").split(separator: "\n", omittingEmptySubsequences: false).map { raw in
            let start = raw.drop { $0 == " " }
            if let open = fence {
                if start.hasPrefix(open) { fence = nil }
                return String(raw)
            }
            if let marker = start.prefixMatch(of: #/`{3,}|~{3,}/#) {
                fence = marker.output
                return String(raw)
            }
            var line = String(raw)
            line.replace(#/<(?:img|video)\b[^>]*?\bsrc\s*=\s*["']([^"']+)["'][^>]*>/#.ignoresCase()) { "![media](\($0.1))" }
            line.replace(#/<\/video>|<\/?(?:p|div|picture)\b[^>]*>/#.ignoresCase(), with: "")
            line.replace("![](", with: "![media](")
            if let match = line.wholeMatch(of: #/[ \t]*(https:\/\/github\.com\/user-attachments\/assets\/[0-9a-f-]+)[ \t]*/#) {
                line = "![media](\(match.1))"
            }
            return line
        }.joined(separator: "\n")
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Button { Task { await open() } } label: {
                ZStack {
                    if let still {
                        Image(uiImage: still).resizable().scaledToFit()
                            .frame(maxWidth: min(still.size.width, 600), maxHeight: 420, alignment: .leading)
                        if kind == "video" || kind == "gif" {
                            Image(systemName: "play.circle.fill").font(.system(size: 44)).foregroundStyle(Color.white, Color.black.opacity(0.55))
                        }
                    } else {
                        Color.white.opacity(0.06).frame(idealWidth: 320, maxWidth: 320).frame(height: 180)
                            .overlay { if problem == nil { ProgressView() } else { Label("Open original", systemImage: "arrow.up.right.square") } }
                    }
                    if opening { ProgressView().padding(10).background(Color.black.opacity(0.55), in: Circle()) }
                }.clipShape(RoundedRectangle(cornerRadius: 8))
            }
            .buttonStyle(.plain).disabled(opening || (still == nil && problem == nil))
            .accessibilityLabel(still == nil ? "Open original" : kind == "video" ? "Play video" : "Open image")
            if let problem { Text(verbatim: problem).font(.caption).foregroundStyle(.secondary) }
        }
        .task(id: url) { if still == nil { await load() } }
        .quickLookPreview($preview)
        .onChange(of: preview) { old, _ in
            if let old { try? FileManager.default.removeItem(at: old.deletingLastPathComponent()) }
        }
    }

    private final class Still {
        let image: UIImage
        let kind: String?
        init(_ image: UIImage, _ kind: String?) {
            self.image = image
            self.kind = kind
        }
    }

    private static let stills: NSCache<NSString, Still> = {
        let cache = NSCache<NSString, Still>()
        cache.countLimit = 64
        return cache
    }()
    private static let disk = DiskCache("cockpit-media", limit: 150)

    private func load() async {
        problem = nil
        let name = DiskCache.key(bridge.server.address, bridge.server.hostKey, url.absoluteString)
        if let hit = Self.stills.object(forKey: name as NSString) { return show(hit) }
        let disk = Self.disk
        if let saved = await Task.detached(operation: { disk.read(name) }).value,
           let split = saved.firstIndex(of: 10), let image = UIImage(data: saved[(split + 1)...]) {
            return show(Still(image, split == saved.startIndex ? nil : String(decoding: saved[..<split], as: UTF8.self)), as: name)
        }
        do {
            let result = try await bridge.chunks(["op": "pull-request-media", "url": url.absoluteString, "as": "still"], limitMB: 8)
            guard let image = UIImage(data: result.data) else { throw Problem("Unsupported media.") }
            show(Still(image, result.kind), as: name)
            let blob = Data((result.kind ?? "").utf8) + [10] + result.data
            Task.detached { disk.write(blob, as: name) }
        } catch {
            if !Task.isCancelled { problem = "Preview unavailable." }
        }
    }

    private func show(_ entry: Still, as name: String? = nil) {
        if let name { Self.stills.setObject(entry, forKey: name as NSString) }
        still = entry.image
        kind = entry.kind
    }

    private func open() async {
        opening = true
        defer { opening = false }
        do {
            var request: [String: Any] = ["op": "pull-request-media", "url": url.absoluteString]
            if kind == "video" { request["as"] = "video" }
            let file = try await bridge.chunks(request, limitMB: 64)
            guard let mime = file.mime, let type = UTType(mimeType: mime),
                  type.conforms(to: .image) || type.conforms(to: .movie),
                  let ext = type.preferredFilenameExtension else { throw Problem("Unsupported media.") }
            let directory = URL.temporaryDirectory.appending(path: UUID().uuidString)
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
            let target = directory.appending(component: "media.\(ext)")
            try file.data.write(to: target, options: .completeFileProtection)
            if still != nil { problem = nil }
            preview = target
        } catch {
            if !Task.isCancelled { problem = error.localizedDescription }
        }
    }
}

struct MediaText: View {
    let text: AttributedString
    var style = UIFont.TextStyle.body
    var limit: CGFloat = 330
    @Environment(\.cockpitMedia) private var bridge
    @Environment(\.dynamicTypeSize) private var typeSize

    private enum Part { case text(AttributedString), media(URL) }

    private var parts: [Part] {
        var parts: [Part] = [], pending = AttributedString()
        for run in text.runs {
            if let url = run.imageURL, CockpitMedia.supports(url) {
                if !pending.characters.allSatisfy(\.isWhitespace) { parts.append(.text(pending)) }
                else if case .media(let previous)? = parts.last, previous == url { continue }
                pending = AttributedString()
                parts.append(.media(url))
            } else {
                pending.append(text[run.range])
            }
        }
        if !pending.characters.allSatisfy(\.isWhitespace) { parts.append(.text(pending)) }
        return parts
    }

    var body: some View {
        let _ = typeSize // Formulas are drawn at the current text size.
        if let bridge, text.runs.contains(where: { $0.imageURL.map(CockpitMedia.supports) == true }) {
            let parts = parts
            VStack(alignment: .leading, spacing: 8) {
                ForEach(parts.indices, id: \.self) { index in
                    switch parts[index] {
                    case .text(let text): Formula.text(text, style: style, limit: limit)
                    case .media(let url): CockpitMedia(url: url, bridge: bridge).id(url)
                    }
                }
            }
        } else {
            Formula.text(text, style: style, limit: limit)
        }
    }
}
