import SwiftUI

struct PullRequestView: View {
    let key: String
    @Environment(Workspace.self) private var workspace
    @State private var detail: Detail?
    @State private var saving = false
    @State private var confirm = false
    @State private var error: String?

    private struct Detail: Decodable {
        let title, body, state, revision: String
        let canApprove, approved: Bool
    }

    static func key(from url: URL) -> String? {
        guard url.scheme?.lowercased() == "prcockpit", url.user == nil, url.password == nil, url.port == nil else { return nil }
        let path = url.path(percentEncoded: true)
        let pattern = #/^\/([a-zA-Z0-9_-]{1,39})\/([a-zA-Z0-9_.-]{1,100})\/([1-9][0-9]{0,9})\/?$/#
        let target: String
        switch url.host()?.lowercased() {
        case "pr": target = path
        case "github.com":
            let parts = path.split(separator: "/")
            guard parts.count >= 4, parts[2] == "pull" else { return nil }
            target = "/\(parts[0])/\(parts[1])/\(parts[3])"
        default: return nil
        }
        guard let match = target.wholeMatch(of: pattern), match.2 != ".", match.2 != ".." else { return nil }
        return "\(match.1)/\(match.2)#\(match.3)"
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                if let detail {
                    Text(verbatim: detail.title).font(.title2.bold()).textSelection(.enabled)
                    HStack {
                        Text(detail.state.capitalized)
                            .foregroundStyle(detail.state == "OPEN" ? Color.ply : Color.dim)
                        if detail.approved { Label("Approved for safe merge", systemImage: "checkmark.circle") }
                    }.font(.subheadline)
                    Divider()
                    if detail.body.isEmpty { Text("No description").foregroundStyle(.secondary) }
                    else { RichText(source: detail.body).equatable() }
                } else if error == nil { ProgressView().frame(maxWidth: .infinity) }
            }.frame(maxWidth: .infinity, alignment: .leading).padding(16)
        }
        .background(Color.canvas).navigationTitle(key).navigationBarTitleDisplayMode(.inline)
        .safeAreaInset(edge: .bottom) {
            if let error {
                VStack { Text(error).font(.callout); Button("Refresh") { Task { await load() } } }
                    .padding().frame(maxWidth: .infinity).background(.bar)
            } else if let detail, detail.canApprove || detail.approved {
                let action = detail.approved ? "Revoke approval" : "Approve for safe merge"
                Button(action) { confirm = true }
                    .buttonStyle(.borderedProminent).tint(detail.approved ? .secondary : Color.ply)
                    .foregroundStyle(.black).disabled(saving).padding().frame(maxWidth: .infinity).background(.bar)
                    .alert("\(action) · \(key)?", isPresented: $confirm) {
                        Button("Cancel", role: .cancel) {}
                        Button(detail.approved ? "Revoke" : "Approve") { Task { await load(changing: detail) } }
                    } message: { Text(verbatim: detail.title) }
            }
        }
        .refreshable { await load() }
        .task { await load() }
    }

    private func load(changing current: Detail? = nil) async {
        guard !saving else { return }
        saving = true
        defer { saving = false }
        var request: [String: Any] = ["op": "pull-request", "key": key]
        if let current {
            request["approved"] = !current.approved
            request["revision"] = current.revision
        }
        do {
            detail = try await workspace.bridge.call(request) as Detail
            error = nil
        } catch { self.error = error.localizedDescription }
    }
}
