import SwiftUI

private enum Signal: Int, Comparable {
    case waiting, error, working, unread, other, idle
    static func < (lhs: Self, rhs: Self) -> Bool { lhs.rawValue < rhs.rawValue }
    init(_ state: String, unread: Bool) {
        switch state {
        case "waiting_user": self = .waiting
        case "error", "erroring": self = .error
        case "working", "running": self = .working
        case "waiting_other": self = .other
        case "interrupted", "killed", "killing": self = .idle
        default: self = unread ? .unread : .idle
        }
    }
    var color: Color {
        Color(rgb: [0xffc15c, 0xff8078, 0x64b5ff, 0x64dc91, 0xc39aff, 0x9299a4][rawValue])
    }
    var label: String { ["Waiting for you", "Error", "Working", "Unread", "Waiting", "Idle"][rawValue] }
}

private struct ProjectTile: View {
    let path: String
    let project: Desktop.Project
    var body: some View {
        // Same palette and wrapping path hash as ui/src/palette/projects.rs.
        let colors = [0x476d9f, 0x9a506f, 0x88712e, 0x477f70, 0x7758a0, 0x985e43]
        let hash = path.utf8.reduce(UInt(0)) { $0 &* 31 &+ UInt($1) }
        Group {
            if let logo = project.logo, logo.utf8.count < 256 * 1024,
               let data = Data(base64Encoded: logo), let image = UIImage(data: data) {
                Image(uiImage: image).resizable().scaledToFit()
            } else {
                let icon = project.icon ?? ""
                Text(icon.isEmpty ? project.name.prefix(1).uppercased() : icon)
                    .font(.caption.bold()).lineLimit(1).foregroundStyle(.white)
                    .frame(width: 20, height: 20).background(Color(rgb: colors[Int(hash % UInt(colors.count))]))
            }
        }.frame(width: 20, height: 20).clipShape(RoundedRectangle(cornerRadius: 5))
    }
}

struct DesktopBrowser: View {
    let tabID: Int?
    @Environment(Workspace.self) private var workspace
    @Environment(\.scenePhase) private var phase
    @State private var error: String?
    @State private var loading = true
    @State private var request = UUID()
    @State private var anchor: Int?
    private var active: Bool {
        phase == .active && !workspace.settings && (tabID.map { workspace.path.last == .panes($0) } ?? workspace.path.isEmpty)
    }
    private var selected: Desktop.Tab? {
        guard let id = anchor ?? tabID else { return nil }
        return workspace.desktop?.tabs.first { $0.ids.contains(id) }
    }

    var body: some View {
        VStack(spacing: 0) {
            if let error { Text(error).font(.footnote).foregroundStyle(.orange).padding(10) }
            if let desktop = workspace.desktop {
                if tabID == nil { tabs(desktop) }
                else if let selected { panes(desktop, selected) }
                else { ContentUnavailableView("Tab closed", systemImage: "rectangle.slash") }
            } else if loading { ProgressView().frame(maxHeight: .infinity) }
            else {
                ContentUnavailableView {
                    Label("No synced tabs", systemImage: "rectangle.split.2x1")
                } description: { Text("Open a tab on your Mac or browse all sessions.") }
                actions: { Button("All sessions") { workspace.path.append(.sessions) } }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color.canvas).foregroundStyle(Color.ink)
        .navigationTitle(selected?.name ?? (tabID == nil ? "Tabs" : "Panes"))
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if tabID == nil {
                ToolbarItem(placement: .topBarLeading) {
                    Button("Settings", systemImage: "gearshape") { workspace.settings = true }
                }
            }
            ToolbarItemGroup(placement: .topBarTrailing) {
                if tabID == nil, let plugins = workspace.hello?.plugins {
                    if plugins.contains("pr-cockpit") {
                        Button("PR Cockpit", systemImage: "tray.full") { workspace.path.append(.installed("pr-cockpit")) }
                    }
                    Menu("Plugins", systemImage: "puzzlepiece.extension") {
                        Button("Browse plugins", systemImage: "square.grid.2x2") { workspace.path.append(.plugins) }
                        ForEach(plugins, id: \.self) { name in
                            Button(name == "pr-cockpit" ? "PR Cockpit" : name) { workspace.path.append(.installed(name)) }
                        }
                    }
                }
                Button("All sessions", systemImage: "magnifyingglass") { workspace.path.append(.sessions) }
                Button("New session", systemImage: "plus") { workspace.path.append(.chat(nil)) }
            }
        }
        .refreshable { await load() }
        .task(id: active) {
            guard active else { return }
            while !Task.isCancelled {
                await load()
                try? await Task.sleep(for: .seconds(error == nil ? 3 : 6))
            }
        }
    }

    private func load() async {
        let token = UUID()
        request = token
        do {
            let layout = try await workspace.bridge.desktop()
            guard active, !Task.isCancelled, token == request else { return }
            if let previous = selected, let layout {
                // A tab has no persistent ID. Keep following it across splits,
                // renames and reorders by matching its surviving pane IDs.
                let old = Set(previous.ids)
                let matches = layout.tabs.map { ($0, old.intersection($0.ids).count) }
                if let best = matches.max(by: { $0.1 < $1.1 }), best.1 > 0 { anchor = best.0.id }
            }
            workspace.desktop = layout
            if let filter = workspace.projectFilter, layout?.catalog[filter] == nil { workspace.projectFilter = nil }
            error = nil
        } catch { if token == request && !Task.isCancelled { self.error = error.localizedDescription } }
        loading = false
    }

    @ViewBuilder private func tabs(_ desktop: Desktop) -> some View {
        let catalog = desktop.catalog
        if !catalog.isEmpty {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 18) {
                    projectButton(nil, nil)
                    ForEach(catalog.keys.sorted(), id: \.self) { path in projectButton(path, catalog[path]) }
                }.padding(.horizontal, 16)
            }.overlay(alignment: .bottom) { Color.rule.frame(height: 0.5) }
        }
        let visible = desktop.tabs.indices.filter { workspace.projectFilter == nil || desktop.project(desktop.tabs[$0]) == workspace.projectFilter }
        ScrollView {
            LazyVStack(spacing: 0) {
                ForEach(visible, id: \.self) { index in
                    let tab = desktop.tabs[index]
                    let signal = tab.ids.map { Signal(desktop.state($0), unread: desktop.unread($0, seen: workspace.seen)) }.min() ?? .idle
                    let single = tab.ids.count == 1 ? desktop.session(tab.id) : nil
                    Button {
                        if let single { workspace.path.append(.chat(single)) }
                        else if tab.ids.count == 1, desktop.panes[tab.id]?.source != nil { workspace.path.append(.plugin(tab.id)) }
                        else if tab.ids.count == 1, desktop.panes[tab.id]?.blank == true { workspace.path.append(.blank(tab.id)) }
                        else { workspace.path.append(.panes(tab.id)) }
                    } label: {
                        line(index + 1, signal, index == desktop.current) {
                            if let path = desktop.project(tab), let project = catalog[path] {
                                ProjectTile(path: path, project: project).accessibilityLabel(project.name)
                            }
                            Text(tab.name + (tab.zoom ? " · zoom" : "")).lineLimit(2)
                            Spacer(minLength: 4)
                            if tab.ids.count > 1 { Text("\(tab.ids.count) panes").font(.caption).foregroundStyle(Color.dim) }
                        }
                    }.buttonStyle(.plain)
                }
                if visible.isEmpty {
                    ContentUnavailableView("No open tabs", systemImage: "rectangle.split.2x1", description: Text("Start a session with + or open a tab on your Mac."))
                }
            }
        }
    }

    private func projectButton(_ path: String?, _ project: Desktop.Project?) -> some View {
        let active = workspace.projectFilter == path
        return Button { workspace.projectFilter = path } label: {
            HStack(spacing: 7) {
                if let path, let project { ProjectTile(path: path, project: project) }
                Text(project?.name ?? "All projects").font(.subheadline)
            }.frame(height: 44).foregroundStyle(active ? Color.ply : .dim)
                .overlay(alignment: .bottom) { if active { Color.ply.frame(height: 2) } }
        }.buttonStyle(.plain)
    }

    private func panes(_ desktop: Desktop, _ tab: Desktop.Tab) -> some View {
        ScrollView {
            LazyVStack(spacing: 0) {
                ForEach(tab.ids.indices, id: \.self) { index in
                    let id = tab.ids[index]
                    let session = desktop.session(id)
                    let signal = Signal(desktop.state(id), unread: desktop.unread(id, seen: workspace.seen))
                    let plugin = desktop.panes[id]?.source
                    let blank = desktop.panes[id]?.blank == true
                    Button {
                        if let session { workspace.path.append(.chat(session)) }
                        else if plugin != nil { workspace.path.append(.plugin(id)) }
                        else if blank { workspace.path.append(.blank(id)) }
                    } label: {
                        line(index + 1, signal, id == tab.focus) {
                            VStack(alignment: .leading, spacing: 5) {
                                Text(session?.title ?? plugin?.name ?? (blank ? "New session" : desktop.panes[id]?.unavailable) ?? "Unavailable session").lineLimit(2)
                                if let session {
                                    Text([session.model, session.effort, session.activity ?? signal.label].compactMap { $0 }.joined(separator: " · "))
                                        .font(.caption.monospaced()).foregroundStyle(Color.dim)
                                } else { Text(plugin != nil ? "Plugin" : blank ? "Empty chat" : "Desktop only").font(.caption).foregroundStyle(Color.dim) }
                            }
                            Spacer()
                        }
                    }.buttonStyle(.plain).disabled(session == nil && plugin == nil && !blank)
                }
            }
        }
    }

    private func line<Content: View>(_ n: Int, _ signal: Signal, _ focused: Bool, @ViewBuilder content: () -> Content) -> some View {
        HStack(spacing: 11) {
            Text("\(n)").font(.caption.monospaced()).foregroundStyle(Color.dim).frame(width: 21, alignment: .trailing)
            Circle().fill(signal.color).frame(width: 8, height: 8).accessibilityLabel(signal.label)
            content()
            Image(systemName: "chevron.right").font(.caption2).foregroundStyle(Color.dim)
        }
        .foregroundStyle(focused ? Color.ply : .ink).padding(.horizontal, 16).padding(.vertical, 12)
        .frame(minHeight: 52).contentShape(Rectangle())
        .overlay(alignment: .bottom) { (focused ? Color.ply : .rule).frame(height: focused ? 1 : 0.5) }
    }
}
