import SwiftUI

struct PluginPane: View {
    @Environment(\.scenePhase) private var phase
    @Environment(\.horizontalSizeClass) private var width
    @Environment(Workspace.self) private var workspace
    let source: PluginSource
    @State private var bridge: SSHBridge
    @State private var render: PluginRender?
    @State private var error: String?
    @State private var failures = 0
    @State private var busy = false
    @State private var pending: String?

    init(source: PluginSource, server: Server) {
        self.source = source
        _bridge = State(initialValue: SSHBridge(server: server))
    }

    private var active: Bool { phase == .active && !workspace.settings && failures < 3 }

    var body: some View {
        if source.name == "pr-cockpit" {
            CockpitQueue()
        } else {
            genericPane
        }
    }

    private var genericPane: some View {
        VStack(spacing: 0) {
            if let error {
                HStack {
                    Text(error).font(.caption).foregroundStyle(.orange)
                    Spacer()
                    if failures >= 3 { Button("Retry") { failures = 0 } }
                }.padding()
            }
            if let render {
                ScrollView {
                    PluginElement(node: render.root, root: true) { action in
                        guard active, pending == nil else { return }
                        pending = action
                        Task { await refresh() }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading).padding(8)
                    .environment(\.openURL, OpenURLAction { url in
                        guard url.host()?.lowercased() == "github.com", url.scheme == "https",
                              url.user == nil, url.password == nil, url.port == nil,
                              let link = URL(string: "prcockpit://github.com" + url.path(percentEncoded: true)),
                              let key = PullRequestView.key(from: link) else { return .systemAction }
                        workspace.openPR(key)
                        return .handled
                    })
                }.disabled(!active || error != nil || pending != nil)
            } else if error == nil { ProgressView() }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color.canvas).foregroundStyle(Color.ink)
        .navigationTitle(render?.title ?? source.name)
        .navigationBarTitleDisplayMode(.inline)
        .task(id: active) {
            guard active else { bridge.disconnect(); return }
            while !Task.isCancelled && active {
                await refresh()
                do { try await Task.sleep(for: .seconds(2)) } catch { return }
            }
        }
        .onDisappear { pending = nil; bridge.disconnect() }
    }

    // A tap during a poll must use the returned state. Never replay a tap on reconnect.
    @MainActor private func refresh() async {
        guard active, !busy, !Task.isCancelled else { return }
        busy = true
        defer { busy = false }
        repeat {
            let action = pending
            pending = nil
            do {
                if let next = try await bridge.renderPlugin(source, previous: render, compact: width == .compact, action: action) {
                    render = next
                } else if render == nil { throw Problem("Missing initial plugin view.") }
                failures = 0
                error = nil
            } catch {
                pending = nil
                if !Task.isCancelled {
                    failures += 1
                    self.error = error.localizedDescription
                }
                return
            }
        } while pending != nil && active && !Task.isCancelled
        pending = nil
    }
}

private struct PluginElement: View {
    let node: PluginNode
    var root = false
    let send: (String) -> Void

    private func color(_ value: String?) -> Color? {
        switch value {
        case "foreground": return .ink
        case "muted": return .dim
        case "surface": return .surface
        case "accent": return .ply
        default:
            guard let value, value.first == "#", value.utf8.count == 7,
                  let rgb = Int(value.dropFirst(), radix: 16) else { return nil }
            return Color(rgb: rgb)
        }
    }

    private var children: some View {
        let items = node.children ?? []
        return ForEach(items.indices, id: \.self) { i in
            AnyView(PluginElement(node: items[i], send: send)).id(items[i].id ?? String(i))
        }
    }

    @ViewBuilder private var content: some View {
        let gap = CGFloat(min(node.gap ?? 0, 64))
        switch node.kind {
        case .text: Text(verbatim: node.text ?? "").lineLimit(node.truncate == true ? 1 : nil)
        case .row: HStack(spacing: gap) { children }
        case .column:
            if root { LazyVStack(alignment: .leading, spacing: gap) { children } }
            else { VStack(alignment: .leading, spacing: gap) { children } }
        }
    }

    private var styled: some View {
        content
            .font(.system(size: CGFloat(min(max(node.size ?? 15, 10), 64)), weight: node.bold == true ? .bold : .regular))
            .foregroundColor(color(node.color))
            .frame(maxWidth: node.grow == true ? .infinity : nil, alignment: .leading)
            .padding(CGFloat(min(node.pad ?? 0, 64)))
            .background(color(node.bg) ?? .clear)
    }

    var body: some View {
        if let action = node.action {
            Button { send(action) } label: { styled.frame(minHeight: 44).contentShape(Rectangle()) }.buttonStyle(.plain)
        } else if let url = node.url {
            Link(destination: url) { styled.frame(minHeight: 44) }
        } else { styled }
    }
}
