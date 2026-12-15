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
    private var active: Bool {
        phase == .active && !workspace.settings && (parent.map { workspace.path.last == .children($0) } ?? workspace.path.isEmpty)
    }

    var body: some View {
        List {
            if let error {
                Label(error, systemImage: "wifi.exclamationmark").font(.callout).foregroundStyle(.orange)
            }
            ForEach(rows) { item in
                NavigationLink(value: Route.chat(item)) {
                    SessionRow(item: item, unread: (item.notice ?? 0) > (workspace.seen[item.id] ?? item.notice ?? 0))
                }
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
                ToolbarItem(placement: .topBarLeading) {
                    Button("Server", systemImage: "server.rack") { workspace.settings = true }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Button("New session", systemImage: "square.and.pencil") { workspace.path.append(.chat(nil)) }
                }
            }
        }
        .refreshable { await load() }
        .task(id: "\(active)-\(query)") {
            guard active else { return }
            if !query.isEmpty {
                do { try await Task.sleep(for: .milliseconds(350)) } catch { return }
            }
            await load()
            while !Task.isCancelled && query.isEmpty {
                do { try await Task.sleep(for: .seconds(5)) } catch { return }
                if !loading { await load(refresh: true) }
            }
        }
    }

    private func load(more: Bool = false, refresh: Bool = false) async {
        let token = UUID()
        request = token
        loading = true
        defer { if token == request { loading = false } }
        do {
            let page = try await workspace.bridge.sessions(query: query, parent: parent, after: more ? next : nil)
            guard !Task.isCancelled, token == request else { return }
            let ids = Set(page.rows.map(\.id))
            if refresh && rows.count > 50 {
                rows = page.rows + rows.filter { !ids.contains($0.id) }
            } else {
                if more {
                    let existing = Set(rows.map(\.id))
                    rows += page.rows.filter { !existing.contains($0.id) }
                } else { rows = page.rows }
                next = page.next
            }
            if parent == nil && query.isEmpty {
                for item in rows {
                    if !workspace.directories.contains(item.cwd) { workspace.directories.append(item.cwd) }
                    if workspace.seen[item.id] == nil { workspace.seen[item.id] = item.notice ?? 0 }
                }
            }
            error = nil
        } catch { if token == request && !Task.isCancelled { self.error = error.localizedDescription } }
    }
}

private struct SessionRow: View {
    let item: Session
    let unread: Bool
    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Circle().fill(item.running ? .blue : item.state == "error" ? .red : unread ? Color.ply : .gray.opacity(0.6))
                .frame(width: 9, height: 9).offset(y: -2)
                .accessibilityLabel(unread ? "Unread" : item.state)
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
                    if item.running { Text("· Working").foregroundStyle(.blue) }
                    else if item.state != "idle" { Text("· \(item.state.capitalized)") }
                }.font(.caption.monospaced()).foregroundStyle(.secondary)
            }
        }.padding(.vertical, 6)
    }
}
