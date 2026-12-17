import SwiftUI

enum Cockpit {
    static let background = Color(rgb: 0x171717), panel = Color(rgb: 0x202020), border = Color(rgb: 0x383838)
    static let muted = Color(rgb: 0xaaaaaa), green = Color(rgb: 0x62d690), amber = Color(rgb: 0xffbb60), red = Color(rgb: 0xff796f)

    static func meta(_ text: String) -> some View {
        Text(verbatim: text).font(.system(size: 11, design: .monospaced)).foregroundStyle(muted)
    }

    static func pill(_ title: String, _ tint: Color) -> some View {
        Text(verbatim: title).font(.system(size: 11, weight: .semibold)).foregroundStyle(tint)
            .padding(.horizontal, 8).padding(.vertical, 3).background(tint.opacity(0.13), in: Capsule()).fixedSize()
    }

    static func avatar(_ name: String) -> some View {
        Text(name.prefix(2).uppercased()).font(.system(size: 10, weight: .bold)).foregroundStyle(.white)
            .frame(width: 29, height: 29)
            .background(LinearGradient(colors: [Color(rgb: 0x36c993), Color(rgb: 0x14799e)], startPoint: .topLeading, endPoint: .bottomTrailing), in: Circle())
            .accessibilityLabel(name)
    }

    @ViewBuilder static func score(_ value: Double?, stale: Bool?) -> some View {
        if let value {
            pill("\(value.formatted())/5", muted).opacity(stale == true ? 0.55 : 1)
                .accessibilityLabel(stale == true ? "Previous review score \(value.formatted()) of 5" : "Review score \(value.formatted()) of 5")
        }
    }

    @ViewBuilder static func age(_ timestamp: String?) -> some View {
        if let timestamp, let date = (try? Date(timestamp, strategy: .iso8601)) ?? (try? Date(timestamp, strategy: .iso8601.time(includingFractionalSeconds: true))) {
            let minutes = max(0, Int(-date.timeIntervalSinceNow / 60))
            meta(minutes < 60 ? "\(minutes)m" : minutes < 1440 ? "\(minutes / 60)h" : "\(minutes / 1440)d")
        }
    }
}

extension View {
    func cockpitPanel() -> some View {
        background(Cockpit.panel).clipShape(RoundedRectangle(cornerRadius: 11))
            .overlay(RoundedRectangle(cornerRadius: 11).stroke(Cockpit.border))
    }
}

private enum QueueGroup: String, CaseIterable {
    case ready = "Ready to merge", yours = "Your move", waiting = "Waiting"
    var color: Color {
        switch self { case .ready: Cockpit.green; case .yours: Cockpit.amber; case .waiting: Cockpit.muted }
    }
}

private struct QueuePR: Codable, Identifiable {
    let repo, title, author, baseRef, headRef, updatedAt, state: String
    let number, unresolvedCount: Int
    let viewerIsAuthor, viewerReviewRequested, isDraft, autoMergeEnabled: Bool
    let mergeable, mergeStateStatus, reviewDecision, ciStatus, fixerAgentState, fixerAgentExitReason: String?
    let reviewScore: Double?
    let reviewScoreStale, markedMerging, readyForReview: Bool?
    var id: String { "\(repo)#\(number)" }

    // Match Cockpit's whoseMove ordering; a green check alone is not approval.
    var status: (QueueGroup, String, Color) {
        let requested = viewerReviewRequested && !viewerIsAuthor
        let green = ciStatus == "SUCCESS" && unresolvedCount == 0 && reviewDecision != "CHANGES_REQUESTED" && !requested
        let failing = ciStatus == "FAILURE" || ciStatus == "ERROR"
        if state == "MERGED" || state == "CLOSED" { return (.waiting, state.lowercased(), Cockpit.muted) }
        if !isDraft && (mergeStateStatus == "CLEAN" || green) {
            let label = mergeable == "CONFLICTING" ? "ready · conflicts" : mergeStateStatus == "BEHIND" ? "ready · behind" : "ready"
            return (.ready, label, Cockpit.green)
        }
        if requested { return (.yours, "your review", Cockpit.amber) }
        if viewerIsAuthor {
            if failing { return (.yours, "checks failing", Cockpit.red) }
            if mergeable == "CONFLICTING" { return (.yours, "conflicts", Cockpit.red) }
            if reviewDecision == "CHANGES_REQUESTED" { return (.yours, "changes requested", Cockpit.amber) }
            if unresolvedCount > 0 { return (.yours, "\(unresolvedCount) unresolved", Cockpit.amber) }
        }
        if failing { return (.waiting, "checks failing", Cockpit.muted) }
        if ciStatus == "PENDING" { return (.waiting, "checks running", Cockpit.muted) }
        if viewerIsAuthor && reviewDecision == "REVIEW_REQUIRED" { return (.waiting, "waiting on review", Cockpit.muted) }
        return (.waiting, isDraft ? "draft" : "in review", Cockpit.muted)
    }

    var badge: (String, Color) {
        if fixerAgentExitReason == "green" { return ("auto-fix green", Cockpit.green) }
        if autoMergeEnabled && fixerAgentState == "died" { return ("agent died", Cockpit.red) }
        if autoMergeEnabled { return ("auto merging", Cockpit.green) }
        return (status.1, status.2)
    }
}

struct CockpitQueue: View {
    @Environment(Workspace.self) private var workspace
    @Environment(\.scenePhase) private var phase
    @State private var groups: [QueueGroup: [QueuePR]] = [:]
    @State private var repo: String?
    @State private var count: Int?
    @State private var collapsed = Set<QueueGroup>()
    @State private var error: String?
    @State private var loading = false

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 16) {
                if let error { Text(error).font(.callout).foregroundStyle(Cockpit.amber) }
                if let count {
                    overview(count)
                    forGroups
                } else if error == nil { ProgressView().frame(maxWidth: .infinity) }
            }.padding(.horizontal, 14).padding(.top, 8).padding(.bottom, 24)
        }
        .background(Cockpit.background).foregroundStyle(Color(rgb: 0xf2f2f2))
        .navigationTitle("Review queue").navigationBarTitleDisplayMode(.inline)
        .refreshable { await load() }
        .task(id: phase) {
            guard phase == .active else { return }
            if count == nil, let items: [QueuePR] = workspace.recall("pull-requests.json") { show(items) }
            while !Task.isCancelled {
                await load()
                do { try await Task.sleep(for: .seconds(5)) } catch { return }
            }
        }
    }

    private func overview(_ count: Int) -> some View {
        VStack(alignment: .leading, spacing: 13) {
            HStack {
                Text("\(count) open").font(.system(size: 25, weight: .semibold)).fixedSize()
                Spacer()
                if let repo { Cockpit.meta(repo).lineLimit(1).truncationMode(.middle) }
            }
            HStack(spacing: 14) {
                ForEach(QueueGroup.allCases, id: \.self) { group in
                    if group != .ready { Divider().frame(height: 34) }
                    VStack(alignment: .leading, spacing: 4) {
                        Text(group == .ready ? "Ready" : group.rawValue).font(.system(size: 12)).foregroundStyle(Cockpit.muted)
                        Text("\(groups[group]?.count ?? 0)").font(.system(size: 19, weight: .semibold)).foregroundStyle(group.color)
                    }.frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }.padding(14).cockpitPanel()
    }

    private var forGroups: some View {
        ForEach(QueueGroup.allCases, id: \.self) { group in
            if let items = groups[group] {
                VStack(spacing: 0) {
                    Button {
                        if !collapsed.insert(group).inserted { collapsed.remove(group) }
                    } label: {
                        HStack(spacing: 7) {
                            Image(systemName: collapsed.contains(group) ? "chevron.right" : "chevron.down").font(.system(size: 10, weight: .bold))
                            Text(group.rawValue).font(.system(size: 13, weight: .semibold))
                            Spacer()
                            Cockpit.meta(String(items.count)).padding(.horizontal, 7).padding(.vertical, 2).background(Cockpit.background, in: Capsule())
                        }.foregroundStyle(Cockpit.muted).padding(.horizontal, 12).frame(height: 36).background(Color(rgb: 0x292929))
                    }
                    if !collapsed.contains(group) {
                        ForEach(items) { pr in
                            if items.first?.id != pr.id { Divider() }
                            Button { workspace.openPR(pr.id) } label: { row(pr) }.buttonStyle(.plain)
                        }
                    }
                }.cockpitPanel()
            }
        }
    }

    private func row(_ pr: QueuePR) -> some View {
        HStack(alignment: .top, spacing: 9) {
            Cockpit.avatar(pr.author)
            VStack(alignment: .leading, spacing: 7) {
                HStack(alignment: .top, spacing: 7) {
                    Text(verbatim: pr.title).font(.system(size: 15, weight: .semibold)).lineLimit(2).fixedSize(horizontal: false, vertical: true).multilineTextAlignment(.leading)
                    Spacer(minLength: 0)
                    Cockpit.age(pr.updatedAt).fixedSize()
                }
                Cockpit.meta("#\(pr.number) · \(pr.repo.split(separator: "/").last ?? "") · \(pr.baseRef) ← \(pr.headRef)").lineLimit(1).truncationMode(.middle)
                HStack(spacing: 7) {
                    let badge = pr.badge
                    Cockpit.pill(badge.0, badge.1)
                    if pr.markedMerging == true { Cockpit.meta("Merging") }
                    else if pr.reviewDecision == "APPROVED" { Cockpit.meta("Approved") }
                    else if pr.readyForReview == true { Cockpit.meta("Marked ready") }
                    Spacer(minLength: 0)
                    Cockpit.score(pr.reviewScore, stale: pr.reviewScoreStale)
                }
            }
        }.padding(.horizontal, 11).padding(.vertical, 12).contentShape(Rectangle())
    }

    private func load() async {
        guard !loading else { return }
        loading = true
        defer { loading = false }
        do {
            let items: [QueuePR] = try await workspace.bridge.call(["op": "pull-requests"], retryStale: true)
            try Task.checkCancellation()
            show(items)
            workspace.remember(items, as: "pull-requests.json")
            error = nil
        } catch { if !Task.isCancelled { self.error = error.localizedDescription } }
    }

    private func show(_ items: [QueuePR]) {
        let repos = Set(items.map(\.repo))
        repo = repos.count < 2 ? repos.first : "\(repos.count) repositories"
        groups = Dictionary(grouping: items) { $0.status.0 }
        count = items.count
    }
}
