import ImageIO
import QuickLookThumbnailing
import SwiftUI
import UniformTypeIdentifiers

struct Attachment: View {
    enum Placement {
        case media, human, cell, composer

        var limits: CGSize {
            switch self {
            case .media: CGSize(width: CGFloat.infinity, height: 320)
            case .human: CGSize(width: 256, height: 144)
            case .composer: CGSize(width: 64, height: 64)
            case .cell: CGSize(width: 150, height: 240)
            }
        }
    }

    let file: FileRef
    let bridge: SSHBridge
    let placement: Placement
    let open: (FileRef) -> Void
    @Environment(\.displayScale) private var scale
    @State private var visible = false
    @State private var image: CGImage?
    @State private var dimensions: CGSize?
    @State private var failed = false

    var body: some View {
        Button { open(file) } label: {
            if !failed && (file.imageExtension != nil || (placement != .composer && file.html)) {
                preview
                    .onGeometryChange(for: Bool.self) { proxy in
                        let frame = CGRect(origin: .zero, size: proxy.size)
                        let axis: Axis = placement == .composer ? .horizontal : .vertical
                        return frame.intersects(proxy.bounds(of: .scrollView(axis: axis)) ?? frame)
                    } action: { visible = $0 }
                    .task(id: visible) {
                        guard visible else { image = nil; return }
                        let limits = placement.limits
                        let edge = Int(min(1600, max(limits.width, limits.height) * scale))
                        let result = await Thumbnails.shared.load(file, bridge: bridge, edge: edge)
                        guard !Task.isCancelled else { return }
                        guard let result else { failed = true; return }
                        dimensions = CGSize(width: result.width, height: result.height)
                        image = result
                    }
                    .onDisappear { image = nil }
            } else if placement == .composer {
                Label(file.label, systemImage: file.mime?.hasPrefix("video/") == true ? "film" : "doc")
                    .font(.subheadline).lineLimit(1).truncationMode(.middle).padding(.horizontal, 8)
                    .frame(maxWidth: 180, minHeight: 44).contentShape(Rectangle())
            } else {
                Label(file.label, systemImage: "paperclip")
                    .font(.subheadline.weight(.medium)).foregroundStyle(Color.messageLink)
                    .frame(minHeight: 40, alignment: .leading).contentShape(Rectangle())
                    .padding(.horizontal, placement == .cell ? 0 : 12)
                    .background(Color.white.opacity(placement == .cell ? 0 : 0.06), in: RoundedRectangle(cornerRadius: 10))
            }
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(verbatim: file.label))
    }

    private var preview: some View {
        let limits = placement.limits
        let size = placement == .composer ? limits : dimensions ?? CGSize(width: min(limits.width, 320), height: limits.height)
        let width = min(size.width, limits.width, limits.height * size.width / size.height)
        return Color.clear.aspectRatio(size, contentMode: .fit)
            .frame(idealWidth: width, maxWidth: width)
            .fixedSize(horizontal: false, vertical: true)
            .overlay {
                if let image {
                    Image(decorative: image, scale: 1).resizable().interpolation(.high)
                        .aspectRatio(contentMode: placement == .composer ? .fill : .fit)
                } else {
                    Color.white.opacity(0.06).overlay { if visible { ProgressView().controlSize(.small) } }
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: 8))
            .contentShape(Rectangle())
    }
}

private actor Thumbnails {
    static let shared = Thumbnails()
    private weak var session: SSHBridge?
    private let cache = NSCache<NSString, CGImage>()
    private let disk = DiskCache("thumbnails", limit: 150)
    private var loading = false
    private var waiting: [CheckedContinuation<Void, Never>] = []

    init() {
        cache.totalCostLimit = 32 * 1024 * 1024
        cache.countLimit = 64
    }

    func load(_ file: FileRef, bridge: SSHBridge, edge: Int) async -> CGImage? {
        guard !Task.isCancelled else { return nil }
        let key = "\(edge):\(file.path)" as NSString
        let name = DiskCache.key(bridge.server.address, bridge.server.hostKey, file.path, String(edge))
        // The bridge serializes individual chunks, not whole files.
        if loading {
            if session === bridge, !file.path.isEmpty, let hit = cache.object(forKey: key) ?? saved(name, key) { return hit }
            await withCheckedContinuation { waiting.append($0) }
        }
        loading = true
        defer {
            if waiting.isEmpty { loading = false } else { waiting.removeFirst().resume() }
        }
        guard !Task.isCancelled else { return nil }
        if session !== bridge {
            cache.removeAllObjects()
            session = bridge
        }
        if !file.path.isEmpty, let hit = cache.object(forKey: key) ?? saved(name, key) { return hit }
        let svg = file.imageExtension == "svg"
        guard let data = try? await bridge.mediaBytes(file, limitMB: svg ? 2 : 32), !Task.isCancelled else { return nil }
        let image: CGImage?
        if svg || file.html {
            image = await quickLook(data, type: svg ? .svg : .html, edge: edge)
        } else {
            image = raster(data, edge: edge)
        }
        if let image, !file.path.isEmpty {
            cache.setObject(image, forKey: key, cost: image.bytesPerRow * image.height)
            let png = NSMutableData()
            if let output = CGImageDestinationCreateWithData(png as CFMutableData, UTType.png.identifier as CFString, 1, nil) {
                CGImageDestinationAddImage(output, image, nil)
                if CGImageDestinationFinalize(output) { disk.write(png as Data, as: name) }
            }
        }
        return image
    }

    private func saved(_ name: String, _ key: NSString) -> CGImage? {
        guard let data = disk.read(name), let source = CGImageSourceCreateWithData(data as CFData, nil),
              let image = CGImageSourceCreateImageAtIndex(source, 0, [kCGImageSourceShouldCacheImmediately: true] as CFDictionary)
        else { return nil }
        cache.setObject(image, forKey: key, cost: image.bytesPerRow * image.height)
        return image
    }

    private func raster(_ data: Data, edge: Int) -> CGImage? {
        guard let source = CGImageSourceCreateWithData(data as CFData, [kCGImageSourceShouldCache: false] as CFDictionary),
              let type = CGImageSourceGetType(source), let format = UTType(type as String),
              [UTType.png, .jpeg, .gif, .webP].contains(format),
              let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = properties[kCGImagePropertyPixelWidth] as? Int, width > 0,
              let height = properties[kCGImagePropertyPixelHeight] as? Int, height > 0,
              width <= 64 * 1024 * 1024 / height else { return nil }
        return CGImageSourceCreateThumbnailAtIndex(source, 0, [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: min(edge, max(width, height))
        ] as CFDictionary)
    }

    private func quickLook(_ data: Data, type: UTType, edge: Int) async -> CGImage? {
        let url = URL.temporaryDirectory.appending(component: UUID().uuidString).appendingPathExtension(for: type)
        defer { try? FileManager.default.removeItem(at: url) }
        guard (try? data.write(to: url, options: .completeFileProtection)) != nil else { return nil }
        let request = QLThumbnailGenerator.Request(fileAt: url, size: CGSize(width: edge, height: edge),
                                                   scale: 1, representationTypes: .thumbnail)
        request.contentType = type
        let result = await withTaskCancellationHandler {
            try? await QLThumbnailGenerator.shared.generateBestRepresentation(for: request)
        } onCancel: {
            QLThumbnailGenerator.shared.cancel(request)
        }
        guard let result, result.type == .thumbnail else { return nil }
        return result.cgImage
    }
}
