import SwiftUI

struct PullRequest: Decodable {
    struct Reviewer: Decodable {
        let name, state: String
        let team: Bool
    }

    struct Entry: Decodable {
        let author, at, state, body, path: String?
        let line: Int?
        let resolved, outdated: Bool?
        let comments: [Entry]?
    }

    struct Stack: Decodable {
        struct Layer: Decodable {
            let number: Int
            let title, state: String
            let draft, queued: Bool
        }

        let number: Int
        let baseRef, method: String
        let mergeQueue: Bool
        let layers: [Layer]
        let through: [Int]
        let blocker: String?
    }

    struct Mutation: Decodable, Identifiable {
        let id: Int
        let kind: String
        let failed: Bool
        let error: String?

        var name: String {
            switch kind {
            case "review-verdict": "Review"
            case "comment": "Comment"
            case "merge": "Merge"
            case "stack-merge": "Stack merge"
            case "close": "Close"
            case "reopen": "Reopen"
            case "request-reviewers": "Review request"
            case "unrequest-reviewers": "Reviewer removal"
            default: "Change"
            }
        }
    }

    let title, body, state, revision: String
    let approved, canApprove, viewerIsAuthor: Bool
    let author, baseRef, headRef, updatedAt, ciStatus, viewerReview, reviewDecision: String?
    let mergeable, mergeStateStatus, mergeMethod, reviewProblem, stackProblem: String?
    let additions, deletions, changedFiles, commits, drafts: Int?
    let isDraft, reviewScoreStale: Bool?
    let reviewScore: Double?
    let earlier: Int
    let reviewers: [Reviewer]
    let timeline: [Entry]
    let stack: Stack?
    let mutations: [Mutation]

    var open: Bool { state == "OPEN" }
    var waiting: Bool { mutations.contains { !$0.failed } }
    var approvable: Bool { open && !viewerIsAuthor && viewerReview != "APPROVED" && reviewProblem == nil }
    var merging: Bool { mutations.contains { !$0.failed && ($0.kind == "merge" || $0.kind == "stack-merge") } }

    var mergeBlocker: String? {
        if let stackProblem { return stackProblem }
        if let stack { return stack.blocker }
        if isDraft == true { return "This pull request is still a draft" }
        if mergeable == "CONFLICTING" || mergeStateStatus == "DIRTY" { return "This branch has conflicts that must be resolved" }
        switch mergeStateStatus {
        case "CLEAN", "HAS_HOOKS", "UNSTABLE": return nil
        case "BEHIND": return "This branch is out-of-date with the base branch"
        case "BLOCKED":
            if reviewDecision == "REVIEW_REQUIRED" { return "Review required" }
            return reviewDecision == "CHANGES_REQUESTED" ? "Changes requested" : "Merging is blocked"
        default: return "Checking whether this pull request can be merged…"
        }
    }

    var mergeTitle: String {
        if let stack {
            let count = stack.through.count
            return "\(stack.mergeQueue ? "Queue" : "Merge") \(count) pull \(count == 1 ? "request" : "requests")"
        }
        switch mergeMethod {
        case "merge": return "Create a merge commit"
        case "rebase": return "Rebase and merge"
        default: return "Squash and merge"
        }
    }

    var approvalSummary: String {
        guard let drafts, drafts > 0 else { return title }
        return "\(title)\nPublishes your \(drafts) draft \(drafts == 1 ? "comment" : "comments")."
    }

    func mergeSummary(_ key: String) -> String {
        guard let stack else { return "\(key) into \(baseRef ?? "its base")\n\(title)" }
        let layers = stack.through.map { "#\($0)" }.joined(separator: " → ")
        return "\(layers) into \(stack.baseRef) · \(stack.mergeQueue ? "merge queue" : stack.method)"
    }
}

struct PullRequestView: View {
    let key: String
    @Environment(Workspace.self) private var workspace
    @State private var detail: PullRequest?
    @State private var busy = false
    @State private var error: String?
    @State private var media: SSHBridge?
    @State private var message = ""
    @State private var composing = false
    @State private var choosingReviewers = false
    @State private var confirmingApproval = false
    @State private var confirmingSafeMerge = false
    @State private var confirmingMerge = false
    @State private var confirmingClose = false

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

    @ViewBuilder static func verdict(_ state: String?) -> some View {
        switch state {
        case "APPROVED": Cockpit.pill("Approved", Cockpit.green)
        case "CHANGES_REQUESTED": Cockpit.pill("Changes requested", Cockpit.red)
        case "REVIEW_REQUIRED": Cockpit.pill("Review required", Cockpit.amber)
        case "REQUESTED": Cockpit.pill("Requested", Cockpit.amber)
        case "COMMENTED": Cockpit.pill("Commented", Cockpit.muted)
        case "DISMISSED": Cockpit.pill("Dismissed", Cockpit.muted)
        default: EmptyView()
        }
    }

    private func header(_ detail: PullRequest) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Cockpit.meta(key.replacingOccurrences(of: "#", with: "  #")).lineLimit(1).truncationMode(.middle)
                Spacer()
                Cockpit.age(detail.updatedAt)
            }
            Text(verbatim: detail.title).font(.system(size: 23, weight: .semibold)).tracking(-0.45)
                .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
            HStack(spacing: 9) {
                let draft = detail.isDraft == true && detail.open
                Cockpit.pill(draft ? "DRAFT" : detail.state, detail.open && !draft ? Cockpit.green : Cockpit.muted)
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
                Self.verdict(detail.reviewDecision)
                switch detail.ciStatus {
                case "SUCCESS": Cockpit.pill("✓  CI passing", Cockpit.green)
                case "FAILURE", "ERROR": Cockpit.pill("CI failing", Cockpit.red)
                case "PENDING", "EXPECTED": Cockpit.pill("CI pending", Cockpit.amber)
                default: EmptyView()
                }
            }
            Button { workspace.path.append(.diff(key, nil)) } label: {
                HStack(spacing: 9) {
                    if let n = detail.additions { Text("+\(n)").foregroundStyle(Cockpit.green) }
                    if let n = detail.deletions { Text("−\(n)").foregroundStyle(Cockpit.red) }
                    if let n = detail.changedFiles { Cockpit.meta("·  \(n) \(n == 1 ? "file" : "files")") }
                    if let n = detail.commits { Cockpit.meta("·  \(n) \(n == 1 ? "commit" : "commits")") }
                    Spacer(minLength: 0)
                    Image(systemName: "chevron.right").foregroundStyle(Cockpit.muted)
                }.font(.system(size: 12, weight: .medium, design: .monospaced)).frame(minHeight: 30).contentShape(Rectangle())
            }.buttonStyle(.plain).accessibilityLabel("Files changed")
            if detail.viewerReview == "APPROVED" {
                Label("You approved this pull request", systemImage: "checkmark.circle").font(.subheadline).foregroundStyle(Cockpit.green)
            } else if detail.viewerReview == "CHANGES_REQUESTED" {
                Label("You requested changes", systemImage: "exclamationmark.circle").font(.subheadline).foregroundStyle(Cockpit.red)
            }
            if detail.approved {
                Label("Approved for safe merge", systemImage: "checkmark.shield").font(.subheadline).foregroundStyle(Cockpit.muted)
            }
        }.padding(14).cockpitPanel()
    }

    private func progress(_ mutation: PullRequest.Mutation) -> some View {
        HStack(spacing: 10) {
            if mutation.failed {
                Text(verbatim: "\(mutation.name) failed. \(mutation.error ?? "")").font(.callout).foregroundStyle(Cockpit.red)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
                Button("Dismiss") { run(["kind": "dismiss", "id": mutation.id]) }.disabled(busy)
            } else {
                ProgressView()
                Text(verbatim: "\(mutation.name) in progress…").font(.callout).foregroundStyle(Cockpit.muted)
            }
        }.padding(12).frame(maxWidth: .infinity, alignment: .leading).cockpitPanel()
    }

    private func layers(_ stack: PullRequest.Stack) -> some View {
        let repo = key.prefix { $0 != "#" }
        return VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text("Stack").font(.system(size: 14, weight: .semibold))
                Spacer()
                Cockpit.meta("into \(stack.baseRef)").lineLimit(1).truncationMode(.middle)
            }
            ForEach(stack.layers, id: \.number) { layer in
                let current = key == "\(repo)#\(layer.number)"
                Button { workspace.openPR("\(repo)#\(layer.number)") } label: {
                    HStack(spacing: 8) {
                        Cockpit.meta("#\(layer.number)")
                        Text(verbatim: layer.title).font(.system(size: 13, weight: current ? .semibold : .regular))
                            .lineLimit(2).multilineTextAlignment(.leading)
                        Spacer(minLength: 0)
                        switch layer.state {
                        case "MERGED": Cockpit.pill("Merged", Cockpit.muted)
                        case "CLOSED": Cockpit.pill("Closed", Cockpit.red)
                        default: Cockpit.pill(layer.draft ? "Draft" : layer.queued ? "Queued" : "Open", layer.draft ? Cockpit.muted : Cockpit.green)
                        }
                    }.frame(minHeight: 36).contentShape(Rectangle())
                }.buttonStyle(.plain).disabled(current)
            }
        }.padding(14).cockpitPanel()
    }

    private func reviewers(_ detail: PullRequest) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Reviewers").font(.system(size: 14, weight: .semibold))
                Spacer()
                if detail.open { Button("Edit") { choosingReviewers = true }.font(.system(size: 13)) }
            }
            if detail.reviewers.isEmpty { Cockpit.meta("No reviewers") }
            ForEach(detail.reviewers.indices, id: \.self) { index in
                let reviewer = detail.reviewers[index]
                HStack(spacing: 8) {
                    Cockpit.avatar(reviewer.name)
                    Text(verbatim: reviewer.name).font(.system(size: 13)).lineLimit(1)
                    Spacer(minLength: 0)
                    Self.verdict(reviewer.state)
                }
            }
        }.padding(14).cockpitPanel()
    }

    private func byline(_ entry: PullRequest.Entry) -> some View {
        HStack(spacing: 8) {
            Cockpit.avatar(entry.author ?? "ghost")
            Text(verbatim: entry.author ?? "ghost").font(.system(size: 13, weight: .semibold)).lineLimit(1)
            Cockpit.age(entry.at)
            Spacer(minLength: 0)
            Self.verdict(entry.state)
        }
    }

    private func said(_ entry: PullRequest.Entry) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            byline(entry)
            if let body = entry.body, !body.isEmpty { RichText(source: CockpitMedia.markdown(body)).equatable() }
        }
    }

    @ViewBuilder private func entry(_ entry: PullRequest.Entry) -> some View {
        if let comments = entry.comments {
            let thread = VStack(alignment: .leading, spacing: 14) {
                ForEach(comments.indices, id: \.self) { index in said(comments[index]) }
            }
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Cockpit.meta("\(entry.path ?? "")\(entry.line.map { ":\($0)" } ?? "")").lineLimit(1).truncationMode(.head)
                    Spacer(minLength: 0)
                    if entry.outdated == true { Cockpit.pill("Outdated", Cockpit.muted) }
                }
                if entry.resolved == true {
                    DisclosureGroup("Resolved conversation") { thread.padding(.top, 8) }.tint(Cockpit.muted)
                } else {
                    thread
                }
            }.frame(maxWidth: .infinity, alignment: .leading).padding(14).cockpitPanel()
        } else {
            said(entry).frame(maxWidth: .infinity, alignment: .leading).padding(14).cockpitPanel()
        }
    }

    @ViewBuilder private func content(_ detail: PullRequest) -> some View {
        header(detail)
        ForEach(detail.mutations) { progress($0) }
        if let stack = detail.stack { layers(stack) }
        reviewers(detail)
        Text("Conversation").font(.system(size: 14, weight: .semibold))
            .padding(.vertical, 7).padding(.horizontal, 12).background(Color(rgb: 0x303030), in: RoundedRectangle(cornerRadius: 7))
        Group {
            if detail.body.isEmpty { Text("No description").foregroundStyle(.secondary) }
            else { RichText(source: CockpitMedia.markdown(detail.body)).equatable() }
        }.frame(maxWidth: .infinity, alignment: .leading).padding(14).cockpitPanel()
        if detail.earlier > 0 { Cockpit.meta("\(detail.earlier) earlier comments are on GitHub") }
        ForEach(detail.timeline.indices, id: \.self) { entry(detail.timeline[$0]) }
    }

    @ViewBuilder private var actions: some View {
        if let detail {
            VStack(spacing: 8) {
                if let error { Text(error).font(.callout).foregroundStyle(Cockpit.amber).fixedSize(horizontal: false, vertical: true) }
                else if detail.open, let blocker = detail.mergeBlocker { Cockpit.meta(blocker).fixedSize(horizontal: false, vertical: true) }
                if detail.canApprove || detail.approved {
                    Button(detail.approved ? "Revoke safe merge approval" : "Approve for safe merge") { confirmingSafeMerge = true }
                        .buttonStyle(.bordered).disabled(busy)
                }
                HStack(spacing: 10) {
                    Button(detail.open ? "Review" : "Comment") { composing = true }.buttonStyle(.bordered)
                    if detail.approvable {
                        Button("Approve") { confirmingApproval = true }
                            .buttonStyle(.borderedProminent).tint(Cockpit.green).foregroundStyle(.black)
                    }
                    if detail.open {
                        Button(detail.stack == nil ? "Merge" : detail.stack?.mergeQueue == true ? "Queue stack" : "Merge stack") { confirmingMerge = true }
                            .buttonStyle(.borderedProminent).tint(detail.approvable ? Cockpit.border : Cockpit.green)
                            .foregroundStyle(detail.approvable ? Color.white : Color.black)
                            .disabled(detail.mergeBlocker != nil || detail.merging)
                    }
                }.disabled(busy)
            }
            .padding().frame(maxWidth: .infinity).background(.bar)
            .alert(detail.approved ? "Revoke safe merge approval?" : "Approve for safe merge?", isPresented: $confirmingSafeMerge) {
                Button("Cancel", role: .cancel) {}
                Button(detail.approved ? "Revoke" : "Approve for safe merge") {
                    busy = true
                    Task {
                        defer { busy = false }
                        do {
                            self.detail = try await workspace.bridge.call(["op": "pull-request", "key": key, "revision": detail.revision, "approved": !detail.approved]) as PullRequest
                            error = nil
                        } catch { self.error = error.localizedDescription }
                    }
                }
            } message: { Text(verbatim: detail.title) }
            .alert("Approve \(key)?", isPresented: $confirmingApproval) {
                Button("Cancel", role: .cancel) {}
                Button("Approve") { run(["kind": "review", "event": "APPROVE", "body": ""], revision: detail.revision) }
            } message: { Text(verbatim: detail.approvalSummary) }
            .alert("\(detail.mergeTitle)?", isPresented: $confirmingMerge) {
                Button("Cancel", role: .cancel) {}
                Button(detail.stack?.mergeQueue == true ? "Queue" : "Merge") { run(["kind": "merge"], revision: detail.revision) }
            } message: { Text(verbatim: detail.mergeSummary(key)) }
            .alert("Close \(key)?", isPresented: $confirmingClose) {
                Button("Cancel", role: .cancel) {}
                Button("Close", role: .destructive) { run(["kind": "close"]) }
            } message: { Text(verbatim: detail.title) }
        } else if let error {
            VStack { Text(error).font(.callout); Button("Refresh") { Task { await load() } } }
                .padding().frame(maxWidth: .infinity).background(.bar)
        }
    }

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 16) {
                if let detail { content(detail) }
                else if error == nil { ProgressView().frame(maxWidth: .infinity) }
            }.frame(maxWidth: .infinity, alignment: .leading).padding(16)
        }
        .environment(\.cockpitMedia, media)
        .background(Cockpit.background).navigationTitle("Pull request").navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if let detail, detail.state != "MERGED" {
                Menu {
                    if detail.open {
                        Button("Close pull request", systemImage: "xmark.circle", role: .destructive) { confirmingClose = true }
                    } else {
                        Button("Reopen pull request", systemImage: "arrow.uturn.backward.circle") { run(["kind": "reopen"]) }
                    }
                } label: { Image(systemName: "ellipsis") }.disabled(busy)
            }
        }
        .safeAreaInset(edge: .bottom) { actions }
        .sheet(isPresented: $composing) {
            if let detail { ReviewSheet(detail: detail, text: $message, submit: act) }
        }
        .sheet(isPresented: $choosingReviewers) {
            if let detail { ReviewersSheet(key: key, detail: detail, submit: act) }
        }
        .refreshable { await load() }
        .task {
            if media == nil { media = SSHBridge(server: workspace.bridge.server) }
            await load()
        }
        .task(id: detail?.waiting) {
            while detail?.waiting == true {
                do { try await Task.sleep(for: .seconds(2)) } catch { return }
                await load()
            }
        }
        .onDisappear { media?.disconnect() }
    }

    private func load() async {
        do {
            detail = try await workspace.bridge.call(["op": "pull-request", "key": key]) as PullRequest
            error = nil
        } catch { if !Task.isCancelled { self.error = error.localizedDescription } }
    }

    private func act(_ action: [String: Any], revision: String?) async throws {
        var request: [String: Any] = ["op": "pull-request-action", "key": key, "action": action]
        request["revision"] = revision
        detail = try await workspace.bridge.call(request) as PullRequest
        error = nil
    }

    private func run(_ action: [String: Any], revision: String? = nil) {
        guard !busy else { return }
        busy = true
        Task {
            defer { busy = false }
            do { try await act(action, revision: revision) } catch { self.error = error.localizedDescription }
        }
    }
}
