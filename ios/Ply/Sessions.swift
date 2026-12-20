import SwiftUI

struct Sessions: View {
    let parent: String?
    @Environment(Workspace.self) private var workspace
    @Environment(\.scenePhase) private var phase
    @State private var query = ""
    @State private var rows: [Session] = []
    @State private var next: DirectoryPage.Cursor?
    @State private var error: String?
    @State private var loading = true
    @State private var request = UUID()
    @State private var grouped = Grouping()
    @State private var renaming: RenameTarget?
    private var active: Bool {
        phase == .active && !workspace.settings && (parent.map { workspace.path.last == .children($0) } ?? (workspace.path.last == .sessions))
    }

    var body: some View {
        List {
            if let error {
                Label(error, systemImage: "wifi.exclamationmark").font(.callout).foregroundStyle(.orange)
            }
            if parent == nil {
                let groups = grouped(rows, seen: workspace.seen, reads: workspace.desktop?.reads, entry: entry)
                ForEach(SessionEntry.Group.allCases, id: \.self) { group in
                    if let items = groups[group] {
                        Section("\(group.rawValue) · \(items.count)") {
                            ForEach(items) { row($0) }
                        }
                    }
                }
            } else {
                ForEach(rows) { row(entry($0)) }
            }
            if next != nil {
                Button("Load more sessions") { Task { await load(more: true) } }.disabled(loading)
            }
        }
        .listStyle(.plain).scrollContentBackground(.hidden).background(Color.canvas)
        .navigationTitle(parent == nil ? "Sessions" : "Subagents")
        .searchable(text: $query, prompt: "Search sessions and messages")
        .autocorrectionDisabled().textInputAutocapitalization(.never)
        .overlay {
            if rows.isEmpty && error == nil {
                if loading { ProgressView() }
                else if query.isEmpty { ContentUnavailableView("No sessions", systemImage: "text.bubble") }
                else { ContentUnavailableView.search(text: query) }
            }
        }
        .toolbar {
            if parent == nil {
                ToolbarItem(placement: .topBarTrailing) {
                    Button("New session", systemImage: "square.and.pencil") { workspace.path.append(.chat(nil)) }
                }
            }
        }
        .refreshable { await load() }
        .renamePrompt($renaming) { Task { await load(refresh: true) } }
        .task(id: "\(active)-\(query)") {
            guard active else { return }
            if parent == nil, query.isEmpty, rows.isEmpty, let page: DirectoryPage = workspace.recall("sessions.json") {
                rows = page.rows
                next = page.next
            }
            if !query.isEmpty {
                do { try await Task.sleep(for: .milliseconds(350)) } catch { return }
            }
            await load()
            while !Task.isCancelled {
                do { try await Task.sleep(for: .seconds(5)) } catch { return }
                if !loading { await load(refresh: true) }
            }
        }
    }

    private func entry(_ item: Session) -> SessionEntry {
        SessionEntry(item: item, signal: Desktop.Signal(item, reads: workspace.desktop?.reads, seen: workspace.seen))
    }

    private func row(_ entry: SessionEntry) -> some View {
        NavigationLink(value: Route.chat(entry.item)) {
            SessionRow(item: entry.item, signal: entry.signal, grouped: parent == nil)
        }
        .listRowBackground(Color.canvas)
        .contextMenu {
            Button("Rename", systemImage: "pencil") { renaming = .session(id: entry.item.id, title: entry.item.title) }
            Button("Session analytics", systemImage: "chart.xyaxis.line") { workspace.path.append(.analytics(.session(entry.item.id))) }
            if workspace.desktop?.panes.values.contains(where: { $0.agent == entry.item.id }) == true {
                Button("Close session", systemImage: "xmark", role: .destructive) {
                    workspace.changeChat(.init(agent: entry.item.id))
                }.disabled(workspace.changingChat)
            }
        }
    }

    private func load(more: Bool = false, refresh: Bool = false) async {
        let token = UUID()
        request = token
        loading = true
        defer { if token == request { loading = false } }
        do {
            let input = query
            let page = try await workspace.bridge.sessions(query: input, parent: parent, after: more ? next : nil)
            guard active, !Task.isCancelled, token == request, input == query else { return }
            if more {
                let existing = Set(rows.map(\.id))
                rows += page.rows.filter { !existing.contains($0.id) }
                next = page.next
            } else if refresh, page.next != nil, rows.count > page.rows.count {
                let latest = Set(page.rows.map(\.id))
                rows = page.rows + rows.filter { !latest.contains($0.id) }
            } else {
                rows = page.rows
                next = page.next
            }
            if parent == nil && query.isEmpty {
                if !more { workspace.remember(page, as: "sessions.json") }
                for item in rows where !workspace.directories.contains(item.cwd) { workspace.directories.append(item.cwd) }
            }
            error = nil
        } catch { if token == request && !Task.isCancelled { self.error = error.localizedDescription } }
    }
}

private final class Grouping {
    private var key: ([Session], [String: Int64], Desktop.Reads?)?
    private var value: [SessionEntry.Group: [SessionEntry]] = [:]

    func callAsFunction(_ rows: [Session], seen: [String: Int64], reads: Desktop.Reads?,
                        entry: (Session) -> SessionEntry) -> [SessionEntry.Group: [SessionEntry]] {
        if let key, key.0 == rows, key.1 == seen, key.2 == reads { return value }
        key = (rows, seen, reads)
        value = Dictionary(grouping: rows.map(entry), by: \.group)
        return value
    }
}

private struct SessionEntry: Identifiable {
    let item: Session
    let signal: Desktop.Signal
    var id: String { item.id }

    enum Group: String, CaseIterable {
        case waiting = "Waiting on you", error = "Errored", done = "Done", working = "Working"
        case idle = "Idle", other = "Waiting on something else"
    }
    var group: Group {
        switch signal.kind {
        case .waiting: .waiting
        case .error: .error
        case .working: .working
        case .other: .other
        case .done, .idle, .stopped: signal.unread ? .done : .idle
        }
    }

}

private struct SessionRow: View {
    let item: Session
    let signal: Desktop.Signal
    let grouped: Bool
    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            signal.dot.offset(y: -2)
            VStack(alignment: .leading, spacing: 6) {
                HStack(alignment: .firstTextBaseline) {
                    Text(item.title).font(.headline).lineLimit(2)
                    Spacer(minLength: 4)
                    Text(item.date, format: .relative(presentation: .named, unitsStyle: .narrow))
                        .font(.caption).foregroundStyle(.secondary).fixedSize()
                }
                if let snippet = item.snippet, !snippet.isEmpty {
                    Text(snippet).font(.subheadline).foregroundStyle(.secondary).lineLimit(2)
                }
                HStack(spacing: 6) {
                    Image(systemName: "folder")
                    Text(item.project).lineLimit(1)
                    if signal.kind == .stopped || (!grouped && signal.kind != .idle) {
                        Text("· \(signal.kind == .done ? "Unread" : signal.label)").foregroundStyle(signal.color)
                    }
                }.font(.caption.monospaced()).foregroundStyle(.secondary)
            }
        }.padding(.vertical, 6)
    }
}
