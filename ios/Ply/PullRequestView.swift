import SwiftUI

struct PullRequestView: View {
    let key: String
    @Environment(Workspace.self) private var workspace
    @State private var detail: Detail?
    @State private var saving = false
    @State private var confirm = false
    @State private var error: String?
    @State private var media: SSHBridge?

    private struct Detail: Decodable {
        let title, body, state, revision: String
        let canApprove, approved: Bool
        let author, baseRef, headRef, updatedAt, ciStatus: String?
        let additions, deletions, changedFiles, commits: Int?
        let isDraft, reviewScoreStale: Bool?
        let reviewScore: Double?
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

    private func header(_ detail: Detail) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Cockpit.meta(key.replacingOccurrences(of: "#", with: "  #")).lineLimit(1).truncationMode(.middle)
                Spacer()
                Cockpit.age(detail.updatedAt)
            }
            Text(verbatim: detail.title).font(.system(size: 23, weight: .semibold)).tracking(-0.45)
                .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
            HStack(spacing: 9) {
                let draft = detail.isDraft == true && detail.state == "OPEN"
                Cockpit.pill(draft ? "DRAFT" : detail.state, detail.state == "OPEN" && !draft ? Cockpit.green : Cockpit.muted)
                if let base = detail.baseRef, let head = detail.headRef {
                    Cockpit.meta("\(base) ← \(head)").lineLimit(1).truncationMode(.middle)
                }
                Spacer(minLength: 0)
                Cockpit.score(detail.reviewScore, stale: detail.reviewScoreStale)
            }
            Divider()
            HStack(spacing: 8) {
                if let author = detail.author {
                    Cockpit.avatar(author)
                    Text(verbatim: author).font(.system(size: 13)).lineLimit(1)
                }
                Spacer(minLength: 0)
                switch detail.ciStatus {
                case "SUCCESS": Cockpit.pill("✓  CI passing", Cockpit.green)
                case "FAILURE", "ERROR": Cockpit.pill("CI failing", Cockpit.red)
                case "PENDING", "EXPECTED": Cockpit.pill("CI pending", Cockpit.amber)
                default: EmptyView()
                }
            }
            HStack(spacing: 9) {
                if let n = detail.additions { Text("+\(n)").foregroundStyle(Cockpit.green) }
                if let n = detail.deletions { Text("−\(n)").foregroundStyle(Cockpit.red) }
                if let n = detail.changedFiles { Cockpit.meta("·  \(n) \(n == 1 ? "file" : "files")") }
                if let n = detail.commits { Cockpit.meta("·  \(n) \(n == 1 ? "commit" : "commits")") }
            }.font(.system(size: 12, weight: .medium, design: .monospaced))
            if detail.approved {
                Label("Approved for safe merge", systemImage: "checkmark.circle").font(.subheadline).foregroundStyle(Cockpit.green)
            }
        }.padding(14).cockpitPanel()
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                if let detail {
                    header(detail)
                    Text("Conversation").font(.system(size: 14, weight: .semibold))
                        .padding(.vertical, 7).padding(.horizontal, 12).background(Color(rgb: 0x303030), in: RoundedRectangle(cornerRadius: 7))
                    Group {
                        if detail.body.isEmpty { Text("No description").foregroundStyle(.secondary) }
                        else { RichText(source: CockpitMedia.markdown(detail.body)).equatable().environment(\.cockpitMedia, media) }
                    }.frame(maxWidth: .infinity, alignment: .leading).padding(14).cockpitPanel()
                } else if error == nil { ProgressView().frame(maxWidth: .infinity) }
            }.frame(maxWidth: .infinity, alignment: .leading).padding(16)
        }
        .background(Cockpit.background).navigationTitle("Pull request").navigationBarTitleDisplayMode(.inline)
        .safeAreaInset(edge: .bottom) {
            if let error {
                VStack { Text(error).font(.callout); Button("Refresh") { Task { await load() } } }
                    .padding().frame(maxWidth: .infinity).background(.bar)
            } else if let detail, detail.canApprove || detail.approved {
                let action = detail.approved ? "Revoke approval" : "Approve for safe merge"
                Button(action) { confirm = true }
                    .buttonStyle(.borderedProminent).tint(detail.approved ? .secondary : Cockpit.green)
                    .foregroundStyle(.black).disabled(saving).padding().frame(maxWidth: .infinity).background(.bar)
                    .alert("\(action) · \(key)?", isPresented: $confirm) {
                        Button("Cancel", role: .cancel) {}
                        Button(detail.approved ? "Revoke" : "Approve") { Task { await load(changing: detail) } }
                    } message: { Text(verbatim: detail.title) }
            }
        }
        .refreshable { await load() }
        .task {
            if media == nil { media = SSHBridge(server: workspace.bridge.server) }
            await load()
        }
        .onDisappear { media?.disconnect() }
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
