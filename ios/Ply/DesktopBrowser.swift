import SwiftUI

extension Desktop.Signal {
    var color: Color {
        switch kind {
        case .waiting: Color(rgb: 0xffa64d)
        case .error: Color(rgb: 0xff8078)
        case .working: Color(rgb: 0x64b5ff)
        case .done: Color(rgb: 0x64dc91)
        case .other: Color(rgb: 0xc39aff)
        case .idle, .stopped: Color(rgb: 0x9299a4)
        }
    }

    var label: String {
        switch kind {
        case .waiting: "Waiting on you"
        case .error: "Errored"
        case .working: "Working"
        case .done: "Done"
        case .other: "Waiting on something else"
        case .idle: "Idle"
        case .stopped: "Stopped"
        }
    }

    @MainActor var dot: some View {
        Circle().fill(color).frame(width: 9, height: 9)
            .shadow(color: unread && kind != .done ? color.opacity(0.7) : .clear, radius: 4)
            .accessibilityLabel(unread ? "\(label) · Unread" : label)
    }
}

struct ProjectTile: View {
    let path: String
    let project: Desktop.Project
    var body: some View {
        // Same palette and wrapping path hash as ui/src/palette/projects.rs.
        let colors = [0x476d9f, 0x9a506f, 0x88712e, 0x477f70, 0x7758a0, 0x985e43]
        let hash = path.utf8.reduce(UInt(0)) { $0 &* 31 &+ UInt($1) }
        Group {
            if let logo = project.logo, logo.utf8.count < 256 * 1024, let image = Self.image(logo) {
                Image(uiImage: image).resizable().scaledToFit()
            } else {
                let icon = project.icon ?? ""
                Text(icon.isEmpty ? project.name.prefix(1).uppercased() : icon)
                    .font(.caption.bold()).lineLimit(1).foregroundStyle(.white)
                    .frame(width: 20, height: 20).background(Color(rgb: colors[Int(hash % UInt(colors.count))]))
            }
        }.frame(width: 20, height: 20).clipShape(RoundedRectangle(cornerRadius: 5))
    }

    private static let logos: NSCache<NSString, UIImage> = {
        let cache = NSCache<NSString, UIImage>()
        cache.countLimit = 64
        return cache
    }()

    private static func image(_ logo: String) -> UIImage? {
        if let hit = logos.object(forKey: logo as NSString) { return hit }
        guard let data = Data(base64Encoded: logo), let image = UIImage(data: data) else { return nil }
        logos.setObject(image, forKey: logo as NSString)
        return image
    }
}

struct DesktopBrowser: View {
    let tabID: Int?
    @Environment(Workspace.self) private var workspace
    @Environment(\.scenePhase) private var phase
    @State private var error: String?
    @State private var request = UUID()
    @State private var anchor: Int?
    @State private var groupingNow = Date()
    @State private var renaming: RenameTarget?
    private var active: Bool {
        phase == .active && !workspace.settings && (tabID.map { workspace.path.last == .panes($0) } ?? workspace.path.isEmpty)
    }
    private var selected: Desktop.Tab? {
        guard let id = anchor ?? tabID else { return nil }
        return workspace.desktop?.tabs.first { $0.ids.contains(id) }
    }

    var body: some View {
        VStack(spacing: 0) {
            if workspace.desktop != nil, let error { Text(error).font(.footnote).foregroundStyle(.orange).padding(10) }
            if let desktop = workspace.desktop {
                if tabID == nil { tabs(desktop) }
                else if let selected { panes(desktop, selected) }
                else { ContentUnavailableView("Tab closed", systemImage: "rectangle.slash") }
            } else if let error {
                ContentUnavailableView {
                    Label("Couldn’t load tabs", systemImage: "wifi.exclamationmark")
                } description: { Text(error) }
                actions: { Button("Retry") { Task { await load() } } }
            } else if !workspace.tabsLoaded { ProgressView("Loading tabs…").frame(maxHeight: .infinity) }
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
        .modifier(TabTitleMenu(tab: tabID == nil ? nil : selected, renaming: $renaming))
        .renamePrompt($renaming) { Task { await load() } }
        .toolbar {
            if tabID == nil {
                ToolbarItemGroup(placement: .topBarLeading) {
                    Button("Settings", systemImage: "gearshape") { workspace.settings = true }
                    Button("Session analytics", systemImage: "chart.xyaxis.line") { workspace.path.append(.analytics(.all)) }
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
                if tabID == nil {
                    Button("New session", systemImage: "plus") { workspace.path.append(.chat(nil)) }
                } else if let desktop = workspace.desktop, let selected {
                    Button("New pane in this tab", systemImage: "plus") {
                        workspace.path.append(.split(desktop.splitTarget(selected)))
                    }
                }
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
        groupingNow = Date()
        let token = UUID()
        request = token
        let bridge = workspace.bridge
        do {
            let layout = try await bridge.desktop(previous: workspace.desktop)
            guard workspace.bridge === bridge, active, !Task.isCancelled, token == request else { return }
            if let previous = selected, let desktop = workspace.desktop, let layout {
                anchor = layout.successor(of: previous, in: desktop)?.id
            }
            workspace.desktop = layout
            workspace.loadedTabs(on: bridge)
            if let filter = workspace.projectFilter, layout?.catalog[filter] == nil { workspace.projectFilter = nil }
            error = nil
        } catch {
            guard workspace.bridge === bridge, active, !Task.isCancelled, token == request else { return }
            self.error = error.localizedDescription
        }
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
        let sections = desktop.tabSections(project: workspace.projectFilter, now: groupingNow)
        let ordered = sections.flatMap(\.indices)
        let ordinals = Dictionary(uniqueKeysWithValues: ordered.enumerated().map { ($0.element, $0.offset + 1) })
        ScrollView {
            LazyVStack(spacing: 0) {
                ForEach(sections) { section in
                    Text(section.title).font(.caption.weight(.semibold)).foregroundStyle(Color.dim)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 16).padding(.top, 18).padding(.bottom, 8)
                        .accessibilityAddTraits(.isHeader)
                    ForEach(section.indices.map { TabItem(index: $0, tab: desktop.tabs[$0]) }) { item in
                        let index = item.index
                        let tab = item.tab
                        let signal = desktop.signal(tab, seen: workspace.seen)
                        let subagents = desktop.subagents(tab)
                        let single = tab.ids.count == 1 ? desktop.session(tab.id) : nil
                        Button {
                            if let single { workspace.path.append(.chat(single)) }
                            else if tab.ids.count == 1, desktop.panes[tab.id]?.source != nil { workspace.path.append(.plugin(tab.id)) }
                            else if tab.ids.count == 1, desktop.panes[tab.id]?.blank == true { workspace.path.append(.blank(tab.id)) }
                            else { workspace.path.append(.panes(tab.id)) }
                        } label: {
                            line(ordinals[index] ?? index + 1, signal, index == desktop.current) {
                                if let path = desktop.project(tab), let project = catalog[path] {
                                    ProjectTile(path: path, project: project).accessibilityLabel(project.name)
                                }
                                Text(name(tab, single) + (tab.zoom ? " · zoom" : "")).lineLimit(2)
                                Spacer(minLength: 4)
                                if tab.ids.count > 1 {
                                    VStack(alignment: .trailing, spacing: 3) {
                                        Text("\(tab.ids.count) panes").font(.caption).foregroundStyle(Color.dim)
                                        if subagents.count > 0 { SubagentBadge(count: subagents.count, working: subagents.working) }
                                    }
                                } else if subagents.count > 0 {
                                    SubagentBadge(count: subagents.count, working: subagents.working)
                                }
                            }
                        }.buttonStyle(.plain)
                        .contextMenu {
                            Button("New pane in this tab", systemImage: "rectangle.split.2x1") {
                                workspace.path.append(.split(desktop.splitTarget(tab)))
                            }
                            if let single {
                                Button("Rename", systemImage: "pencil") { renaming = .session(id: single.id, title: single.title) }
                                Button("Session analytics", systemImage: "chart.xyaxis.line") { workspace.path.append(.analytics(.session(single.id))) }
                                Button("Close session", systemImage: "xmark", role: .destructive) {
                                    workspace.changeChat(.init(agent: single.id))
                                }.disabled(workspace.changingChat)
                            } else if tab.focus >= 0 {
                                Button("Rename tab", systemImage: "pencil") { renaming = .tab(pane: tab.focus, name: tab.name) }
                            }
                        }
                    }
                }
                if sections.isEmpty {
                    ContentUnavailableView("No open tabs", systemImage: "rectangle.split.2x1", description: Text("Start a session with + or open a tab on your Mac."))
                }
            }
        }
    }

    private struct TabItem: Identifiable {
        let index: Int
        let tab: Desktop.Tab
        var id: Int { tab.id }
    }

    /// Like the desktop, a single-chat tab shows its session's current title.
    private func name(_ tab: Desktop.Tab, _ single: Session?) -> String {
        single.map(\.title).flatMap { $0.isEmpty ? nil : $0 } ?? tab.name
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
                    let signal = desktop.signal(id, seen: workspace.seen)
                    let subagents = desktop.subagents(id)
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
                                    let detail = signal.kind == .working ? session.activity ?? signal.label : signal.label
                                    Text([session.model, session.effort, detail].compactMap { $0 }.joined(separator: " · "))
                                        .font(.caption.monospaced()).foregroundStyle(Color.dim)
                                } else { Text(plugin != nil ? "Plugin" : blank ? "Empty chat" : "Desktop only").font(.caption).foregroundStyle(Color.dim) }
                            }
                            Spacer(minLength: 4)
                            if subagents.count > 0 { SubagentBadge(count: subagents.count, working: subagents.working) }
                        }
                    }.buttonStyle(.plain).disabled(session == nil && plugin == nil && !blank)
                    .contextMenu {
                        if let session {
                            Button("Rename session", systemImage: "pencil") { renaming = .session(id: session.id, title: session.title) }
                            Button("Session analytics", systemImage: "chart.xyaxis.line") { workspace.path.append(.analytics(.session(session.id))) }
                            Button("Close session", systemImage: "xmark", role: .destructive) {
                                workspace.changeChat(.init(agent: session.id))
                            }.disabled(workspace.changingChat)
                        }
                    }
                }
            }
        }
    }

    private func line<Content: View>(_ n: Int, _ signal: Desktop.Signal, _ focused: Bool, @ViewBuilder content: () -> Content) -> some View {
        HStack(spacing: 11) {
            Text("\(n)").font(.caption.monospaced()).foregroundStyle(Color.dim).frame(width: 21, alignment: .trailing)
            signal.dot
            content()
            Image(systemName: "chevron.right").font(.caption2).foregroundStyle(Color.dim)
        }
        .foregroundStyle(focused ? Color.ply : .ink).padding(.horizontal, 16).padding(.vertical, 12)
        .frame(minHeight: 52).contentShape(Rectangle())
        .overlay(alignment: .bottom) { (focused ? Color.ply : .rule).frame(height: focused ? 1 : 0.5) }
    }
}

/// Tap the title inside a split tab to rename it.
private struct TabTitleMenu: ViewModifier {
    let tab: Desktop.Tab?
    @Binding var renaming: RenameTarget?
    func body(content: Content) -> some View {
        if let tab, tab.ids.count > 1, tab.focus >= 0 {
            content.toolbarTitleMenu {
                Button("Rename tab", systemImage: "pencil") { renaming = .tab(pane: tab.focus, name: tab.name) }
            }
        } else { content }
    }
}

