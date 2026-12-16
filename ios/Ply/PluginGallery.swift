import SwiftUI

struct PluginGallery: View {
    private struct Listing: Decodable, Identifiable {
        let name, title, prompt: String
        let authors, version, description: String?
        var byline: String {
            [authors, version.map { "v\($0)" }].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
        }
        let installed: Bool
        let preview: Data
        var id: String { name }
    }

    @Environment(Workspace.self) private var workspace
    @State private var catalog: [Listing]?
    @State private var query = ""
    @State private var error: String?
    @State private var starting: String?
    @State private var pending: [String: Delivery] = [:]

    var body: some View {
        ScrollView {
            LazyVStack(spacing: 20) {
                if let error { Text(error).font(.footnote).foregroundStyle(.orange) }
                if let catalog {
                    let results = catalog.filter { plugin in
                        query.isEmpty || [plugin.title, plugin.name, plugin.byline, plugin.description ?? ""]
                            .contains { $0.localizedCaseInsensitiveContains(query) }
                    }
                    if results.isEmpty { ContentUnavailableView.search(text: query) }
                    ForEach(results) { plugin in
                        VStack(spacing: 0) {
                            HStack {
                                VStack(alignment: .leading, spacing: 3) {
                                    Text(plugin.title).font(.headline)
                                    if !plugin.byline.isEmpty { Text(plugin.byline).font(.caption).foregroundStyle(.secondary) }
                                }
                                .fixedSize(horizontal: false, vertical: true)
                                Spacer()
                                if plugin.installed {
                                    Button("Open") { workspace.path.append(.installed(plugin.name)) }
                                }
                                if starting == plugin.name { ProgressView() }
                                else {
                                    Button(plugin.installed ? "Customize" : "Install with agent") { install(plugin) }
                                        .buttonStyle(.bordered).tint(.ply)
                                }
                            }
                            .padding(.horizontal, 12).padding(.vertical, 9)
                            if let description = plugin.description, !description.isEmpty {
                                Text(description).font(.subheadline)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .padding(.horizontal, 12).padding(.bottom, 12)
                            }
                            if let image = UIImage(data: plugin.preview) {
                                Color.rule.frame(height: 1)
                                Image(uiImage: image).resizable().scaledToFit()
                            }
                        }
                        .background(Color.surface)
                        .clipShape(RoundedRectangle(cornerRadius: 12))
                        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.rule))
                        .disabled(starting != nil)
                    }
                } else if error == nil { ProgressView() }
            }.padding()
        }
        .background(Color.canvas).foregroundStyle(Color.ink)
        .navigationTitle("Plugins").navigationBarTitleDisplayMode(.inline)
        .navigationBarBackButtonHidden(starting != nil)
        .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search plugins")
        .task { await load() }
        .refreshable { await load() }
    }

    private func load() async {
        let bridge = workspace.bridge
        do {
            let list: [Listing] = try await bridge.call(["op": "plugin-catalog"])
            let hello = try await bridge.hello()
            guard !Task.isCancelled, bridge === workspace.bridge else { return }
            workspace.hello = hello
            catalog = list
            error = nil
        } catch { if !Task.isCancelled { self.error = error.localizedDescription } }
    }

    private func install(_ plugin: Listing) {
        guard starting == nil, let hello = workspace.hello else { return }
        let bridge = workspace.bridge
        let delivery = pending[plugin.name] ?? Delivery(key: UUID().uuidString, agent: nil, text: plugin.prompt,
            cwd: workspace.projectFilter ?? hello.cwd, model: hello.models.default, effort: "high", steer: false, attachments: [])
        pending[plugin.name] = delivery
        starting = plugin.name
        error = nil
        Task {
            defer { starting = nil }
            do {
                var request = delivery.request
                request["args"] = ["--pane", "-m", delivery.model, "-e", delivery.effort, "--", delivery.text]
                let id = try delivery.validate(await bridge.call(request))
                let page = try await bridge.snapshot(id, after: 0)
                guard let session = page.sessions.first(where: { $0.id == id }) else { throw Problem("Installer session not found.") }
                guard bridge === workspace.bridge, workspace.path.last == .plugins else { return }
                pending[plugin.name] = nil
                workspace.path.append(.chat(session))
            } catch { self.error = error.localizedDescription }
        }
    }
}
