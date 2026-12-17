import SwiftUI

struct ReviewSheet: View {
    let detail: PullRequest
    @Binding var text: String
    let submit: @MainActor ([String: Any], String?) async throws -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var choice = Choice.comment
    @State private var sending = false
    @State private var error: String?

    private enum Choice: String, CaseIterable, Identifiable {
        case comment = "Comment", approve = "Approve", changes = "Request changes", drafts = "Publish draft comments"
        var id: Self { self }
        var event: String? {
            switch self {
            case .comment: nil
            case .approve: "APPROVE"
            case .changes: "REQUEST_CHANGES"
            case .drafts: "COMMENT"
            }
        }
    }

    private var drafts: Int { detail.drafts ?? 0 }

    private var note: String? {
        if let problem = detail.reviewProblem { return "Reviews are unavailable. \(problem)" }
        return detail.viewerIsAuthor ? "GitHub does not accept approvals or change requests on your own pull request." : nil
    }

    private func available(_ option: Choice) -> Bool {
        switch option {
        case .comment: true
        case .approve, .changes: detail.reviewProblem == nil && !detail.viewerIsAuthor
        case .drafts: detail.reviewProblem == nil
        }
    }

    private var ready: Bool {
        let empty = text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        switch choice {
        case .comment: return !empty
        case .changes: return !empty || drafts > 0
        case .approve, .drafts: return true
        }
    }

    var body: some View {
        NavigationStack {
            Form {
                if detail.open {
                    Section {
                        ForEach(Choice.allCases) { option in
                            if option != .drafts || drafts > 0 {
                                Button { choice = option } label: {
                                    HStack {
                                        Text(option.rawValue).foregroundStyle(available(option) ? Color.ink : Color.dim)
                                        Spacer()
                                        if choice == option { Image(systemName: "checkmark") }
                                    }
                                }.disabled(!available(option))
                            }
                        }
                    } footer: {
                        if let note { Text(verbatim: note) }
                    }
                }
                Section {
                    TextEditor(text: $text).frame(minHeight: 140)
                } footer: {
                    if choice != .comment, drafts > 0 {
                        Text("Publishes your \(drafts) draft \(drafts == 1 ? "comment" : "comments").")
                    }
                }
                if let error { Text(verbatim: error).foregroundStyle(.orange) }
            }
            .navigationTitle(detail.open ? "Review" : "Comment").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Submit") { send() }.disabled(!ready || sending)
                }
            }
        }.presentationDetents([.medium, .large]).interactiveDismissDisabled(sending)
    }

    private func send() {
        sending = true
        error = nil
        Task {
            defer { sending = false }
            do {
                if let event = choice.event {
                    try await submit(["kind": "review", "event": event, "body": text], detail.revision)
                } else {
                    try await submit(["kind": "comment", "body": text], nil)
                }
                text = ""
                dismiss()
            } catch { self.error = error.localizedDescription }
        }
    }
}

struct ReviewersSheet: View {
    let key: String
    let detail: PullRequest
    let submit: @MainActor ([String: Any], String?) async throws -> Void
    @Environment(Workspace.self) private var workspace
    @Environment(\.dismiss) private var dismiss
    @State private var people: [String]?
    @State private var chosen: Set<String>
    @State private var query = ""
    @State private var sending = false
    @State private var error: String?
    private let requested: Set<String>

    init(key: String, detail: PullRequest, submit: @escaping @MainActor ([String: Any], String?) async throws -> Void) {
        self.key = key
        self.detail = detail
        self.submit = submit
        requested = Set(detail.reviewers.filter { $0.state == "REQUESTED" && !$0.team }.map(\.name))
        _chosen = State(initialValue: requested)
    }

    private var shown: [String] {
        let all = requested.union(people ?? []).subtracting([detail.author ?? ""])
            .sorted { $0.localizedCaseInsensitiveCompare($1) == .orderedAscending }
        return query.isEmpty ? all : all.filter { $0.localizedCaseInsensitiveContains(query) }
    }

    var body: some View {
        NavigationStack {
            List {
                if let error { Text(verbatim: error).foregroundStyle(.orange) }
                else if people == nil { ProgressView() }
                ForEach(shown, id: \.self) { login in
                    Button {
                        if !chosen.insert(login).inserted { chosen.remove(login) }
                    } label: {
                        HStack(spacing: 10) {
                            Cockpit.avatar(login)
                            Text(verbatim: login).foregroundStyle(Color.ink)
                            Spacer()
                            if chosen.contains(login) { Image(systemName: "checkmark") }
                        }
                    }
                }
            }
            .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search people")
            .autocorrectionDisabled().textInputAutocapitalization(.never)
            .navigationTitle("Reviewers").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") { send() }.disabled(chosen == requested || sending)
                }
            }
            .task {
                do { people = try await workspace.bridge.call(["op": "pull-request-people", "key": key]) as [String] }
                catch { if !Task.isCancelled { self.error = error.localizedDescription } }
            }
        }.interactiveDismissDisabled(sending)
    }

    private func send() {
        sending = true
        error = nil
        Task {
            defer { sending = false }
            do {
                try await submit(["kind": "reviewers", "request": chosen.subtracting(requested).sorted(),
                                  "remove": requested.subtracting(chosen).sorted()], nil)
                dismiss()
            } catch { self.error = error.localizedDescription }
        }
    }
}
