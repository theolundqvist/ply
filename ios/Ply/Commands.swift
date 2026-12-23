import SwiftUI

struct SlashCommand: Identifiable, Equatable {
    enum Action {
        case clear, compact, compactSoft, fork, stop, kill, resume, title, promote
        case model, effort, prompts, find, copy, bottom, collapse, collapseChat, sessionUsage, usage, analytics
        case new, split, sessions, subagents, prs, plugins, settings, help
    }

    let action: Action
    let name: String
    let label: String
    var argument: String? = nil
    var id: String { name }
    var takesText: Bool { action == .title || action == .find }

    static let all = [
        SlashCommand(action: .new, name: "new", label: "New session"),
        SlashCommand(action: .sessions, name: "sessions", label: "Open session"),
        SlashCommand(action: .split, name: "split", label: "New pane in this tab"),
        SlashCommand(action: .prs, name: "prs", label: "PR Cockpit"),
        SlashCommand(action: .plugins, name: "plugins", label: "Browse plugins"),
        SlashCommand(action: .collapse, name: "collapse", label: "Choose tool visibility"),
        SlashCommand(action: .collapseChat, name: "collapse-chat", label: "Override tool visibility for this chat"),
        SlashCommand(action: .prompts, name: "prompts", label: "Prompts"),
        SlashCommand(action: .model, name: "model", label: "Change model", argument: "model"),
        SlashCommand(action: .effort, name: "effort", label: "Change reasoning effort", argument: "level"),
        SlashCommand(action: .find, name: "find", label: "Find in conversation", argument: "text"),
        SlashCommand(action: .subagents, name: "subagents", label: "Show current subagents"),
        SlashCommand(action: .usage, name: "usage", label: "Account usage"),
        SlashCommand(action: .sessionUsage, name: "session-usage", label: "Session context and cost"),
        SlashCommand(action: .analytics, name: "analytics", label: "Session analytics"),
        SlashCommand(action: .settings, name: "settings", label: "Settings"),
        SlashCommand(action: .title, name: "title", label: "Rename session", argument: "title"),
        SlashCommand(action: .fork, name: "fork", label: "Fork session"),
        SlashCommand(action: .compact, name: "compact", label: "Compact context manually"),
        SlashCommand(action: .compactSoft, name: "compact soft", label: "Summarize older turns"),
        SlashCommand(action: .copy, name: "copy", label: "Copy last reply"),
        SlashCommand(action: .stop, name: "stop", label: "Stop current turn"),
        SlashCommand(action: .kill, name: "kill", label: "Kill agent and subagents"),
        SlashCommand(action: .resume, name: "resume", label: "Resume stopped session"),
        SlashCommand(action: .promote, name: "promote", label: "Promote subagent to root"),
        SlashCommand(action: .bottom, name: "bottom", label: "Jump to latest message"),
        SlashCommand(action: .clear, name: "clear", label: "Close session and start fresh here"),
        SlashCommand(action: .help, name: "help", label: "Browse all commands"),
    ]
    static let efforts = ["auto", "low", "medium", "high", "xhigh"]

    struct Context {
        var session: Session?
        var busy = false
        var reply = false
        var split = false
        var hello: Hello?

        func allows(_ action: Action) -> Bool {
            let state = session?.state ?? ""
            switch action {
            case .clear: return session != nil && !busy
            case .compact, .compactSoft: return session != nil && !busy && state != "killed"
            case .fork, .title, .find, .bottom, .subagents, .collapseChat, .sessionUsage: return session != nil
            case .stop: return session?.running == true
            case .kill: return session != nil && !["killing", "killed"].contains(state)
            case .resume: return ["killed", "error", "interrupted"].contains(state)
            case .promote: return session?.parent != nil
            case .model, .effort: return !busy
            case .copy: return reply
            case .split: return split
            case .prs: return hello?.plugins?.contains("pr-cockpit") == true
            case .plugins: return hello?.plugins != nil
            case .prompts, .collapse, .usage, .analytics, .new, .sessions, .settings, .help: return true
            }
        }

        func model(_ text: String) -> String? {
            guard let catalog = hello?.models else { return nil }
            return catalog.enabled.first { $0.caseInsensitiveCompare(text) == .orderedSame }
                ?? catalog.enabled.first { catalog.models?[$0]?.caseInsensitiveCompare(text) == .orderedSame }
        }
    }

    enum Input: Equatable {
        case run(SlashCommand, String)
        case error(String)
    }

    static func resolve(_ text: String, in context: Context) -> Input? {
        guard text.first == "/", !text.hasPrefix("//") else { return nil }
        let body = text.dropFirst()
        let word = body.prefix { !$0.isWhitespace }
        guard word.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-") }) else { return nil }
        let rest = body.dropFirst(word.count).trimmingCharacters(in: .whitespacesAndNewlines)
        let name = word.lowercased() == "detach" ? "promote" : word.lowercased()
        guard let command = all.first(where: { $0.name == "\(name) \(rest.lowercased())" })
                ?? all.first(where: { $0.name == name }) else {
            return .error(word.isEmpty ? "Type a command name after /." : "Unknown command /\(word). Tap / to browse commands, or start with // to send text.")
        }
        let argument = command.name.contains(" ") ? "" : rest
        guard context.allows(command.action) else { return .error("/\(command.name) isn’t available here.") }
        guard command.argument != nil || argument.isEmpty else { return .error("/\(command.name) doesn’t take arguments.") }
        switch command.action {
        case .model where !argument.isEmpty:
            guard let model = context.model(argument) else { return .error("Unknown model \(argument).") }
            return .run(command, model)
        case .effort where !argument.isEmpty:
            let level = argument.lowercased()
            guard efforts.contains(level) else { return .error("Effort must be one of \(efforts.joined(separator: ", ")).") }
            return .run(command, level)
        default: return .run(command, argument)
        }
    }

    static func suggestions(_ text: String, in context: Context) -> [SlashCommand]? {
        guard text.first == "/", !text.hasPrefix("//"), !text.contains(where: \.isWhitespace) else { return nil }
        let query = text.dropFirst().lowercased()
        let available = all.filter { context.allows($0.action) }
        let named = available.filter { $0.name.hasPrefix(query) }
        return named + available.filter { !named.contains($0) && $0.label.lowercased().contains(query) }
    }

    func request(agent: String, argument: String, key: String = UUID().uuidString) -> [String: Any]? {
        switch action {
        case .compact, .compactSoft: return ["op": "compact", "key": key, "args": [agent, action == .compact ? "manual" : "soft"]]
        case .fork, .kill: return ["op": name, "key": key, "args": [agent]]
        case .stop, .resume, .promote: return ["op": name, "args": [agent]]
        case .title: return ["op": "title", "args": ["--agent", agent, "--", argument]]
        default: return nil
        }
    }
}

struct ClearedChat: Hashable {
    let agent, cwd, model, effort: String
    let project: String?

    init(agent: String, cwd: String, model: String, effort: String, catalog: [String: Desktop.Project]?) {
        self.agent = agent
        self.cwd = cwd
        self.model = model
        self.effort = effort
        project = catalog?[cwd] != nil ? cwd : nil
    }
}

extension Transcript {
    var lastReply: String? { events.last { $0.kind == "assistant" && $0.hasText }?.body }
}

extension SSHBridge {
    func send(_ request: [String: Any], retryStale: Bool = false, fastResume: Bool = false) async throws {
        struct Reply: Decodable {}
        let _: Reply = try await call(request, retryStale: retryStale, fastResume: fastResume)
    }

    func history(_ agent: String, before: Int64?, through seq: Int64) async throws -> [History] {
        var pages: [History] = [], cursor = before
        while let before = cursor, before > seq {
            let page: History = try await call(["op": "transcript", "agent": agent, "before": before, "tool_previews": true, "dense": true], retryStale: true, fastResume: true)
            pages.append(page)
            cursor = page.older == true ? page.events.first?.seq : nil
        }
        return pages
    }
}

enum CommandSheet: Identifiable {
    case help, prompts, usage, sessionUsage(String), tools(String?), find(String)
    var id: String { "\(self)" }
}

@MainActor @Observable final class ChatCommands {
    var sheet: CommandSheet?
    var next: String?
    var killing = false
    var renaming = false
    var title = ""

    func run(_ command: SlashCommand, _ argument: String, agent: String?, title: String?,
             workspace: Workspace, done: @escaping (String?) -> Void) {
        switch command.action {
        case .new: workspace.path.append(.chat(nil))
        case .sessions: workspace.path.append(.sessions)
        case .subagents: if let agent { workspace.path.append(.children(agent)) }
        case .prs: workspace.path.append(.installed("pr-cockpit"))
        case .plugins: workspace.path.append(.plugins)
        case .settings: workspace.settings = true
        case .help: sheet = .help
        case .prompts: sheet = .prompts
        case .usage: sheet = .usage
        case .find: sheet = .find(argument)
        case .collapse: sheet = .tools(nil)
        case .collapseChat: sheet = .tools(agent)
        case .sessionUsage: if let agent { sheet = .sessionUsage(agent) }
        case .analytics: workspace.path.append(.analytics(agent.map(AnalyticsTarget.session) ?? .all))
        case .kill: killing = true
        case .title where argument.isEmpty:
            self.title = title ?? ""
            renaming = true
        default: perform(command, argument, agent: agent, workspace: workspace, done: done)
        }
    }

    func perform(_ command: SlashCommand, _ argument: String, agent: String?, workspace: Workspace, done: @escaping (String?) -> Void) {
        guard let agent, let request = command.request(agent: agent, argument: argument) else { return }
        Task {
            do {
                if command.action == .fork {
                    struct Fork: Decodable { let id: String }
                    let fork: Fork = try await workspace.bridge.call(request, retryStale: true, fastResume: true)
                    let status: Desktop.Status = try await workspace.bridge.call(["op": "desktop", "opened": [fork.id: Int64.max], "indicators": [String](), "usage": false], retryStale: true, fastResume: true)
                    if let session = status.sessions.first { workspace.path.append(.chat(session)) }
                } else {
                    let keyed = request["key"] != nil
                    try await workspace.bridge.send(request, retryStale: keyed, fastResume: keyed)
                }
                done(nil)
            } catch { done(error.localizedDescription) }
        }
    }
}

struct CommandButton: View {
    let open: () -> Void
    var body: some View {
        Button(action: open) {
            Text("/").font(.title3.monospaced().weight(.medium)).foregroundStyle(Color.ink)
                .frame(width: 36, height: 44).contentShape(Rectangle())
        }.buttonStyle(.plain).accessibilityLabel("Commands")
    }
}

struct CommandSuggestions: View {
    let draft: ChatDraft
    let context: SlashCommand.Context
    let run: (String) -> Void

    var body: some View {
        if let matches = SlashCommand.suggestions(draft.input, in: context), !matches.isEmpty {
            VStack(alignment: .leading, spacing: 0) {
                ForEach(matches.prefix(6)) { command in
                    Button {
                        draft.input = command.takesText ? "/\(command.name) " : ""
                        if !command.takesText { run("/" + command.name) }
                    } label: { CommandRow(command: command) }.buttonStyle(.plain)
                }
            }
        }
    }
}

private struct CommandRow: View {
    let command: SlashCommand
    var body: some View {
        HStack(spacing: 8) {
            Text("/" + command.name + (command.argument.map { " [\($0)]" } ?? "")).font(.subheadline.monospaced())
            Text(command.label).font(.footnote).foregroundStyle(.secondary).lineLimit(1)
            Spacer(minLength: 0)
        }.padding(.horizontal, 8).frame(minHeight: 40).contentShape(Rectangle())
    }
}

extension View {
    func chatCommands(_ commands: ChatCommands, agent: String?, context: SlashCommand.Context, draft: ChatDraft?,
                      run: @escaping (String) -> Void, jump: @escaping (Int64) -> Void, done: @escaping (String?) -> Void) -> some View {
        modifier(CommandPresenter(commands: commands, agent: agent, context: context, draft: draft, run: run, jump: jump, done: done))
    }
}

private struct CommandPresenter: ViewModifier {
    @Bindable var commands: ChatCommands
    let agent: String?
    let context: SlashCommand.Context
    let draft: ChatDraft?
    let run: (String) -> Void
    let jump: (Int64) -> Void
    let done: (String?) -> Void
    @Environment(Workspace.self) private var workspace

    func body(content: Content) -> some View {
        content
            .sheet(item: $commands.sheet, onDismiss: {
                if let next = commands.next { commands.next = nil; run(next) }
            }) { sheet in
                NavigationStack {
                    switch sheet {
                    case .help: CommandBrowser(context: context) { commands.next = "/" + $0.name; commands.sheet = nil }
                    case .prompts: PromptPicker { text in
                        if let draft { draft.input = draft.input.isEmpty ? text : draft.input + "\n" + text }
                        commands.sheet = nil
                    }
                    case .find(let query): if let agent { FindSheet(agent: agent, query: query) { commands.sheet = nil; jump($0) } }
                    case .usage: AccountUsage()
                    case .sessionUsage(let agent): SessionUsage(agent: agent)
                    case .tools(let agent): ToolPicker(agent: agent)
                    }
                }.presentationDetents([.medium, .large])
            }
            .alert("Kill this agent and its subagents?", isPresented: $commands.killing) {
                Button("Kill", role: .destructive) {
                    if let kill = SlashCommand.all.first(where: { $0.action == .kill }) {
                        commands.perform(kill, "", agent: agent, workspace: workspace, done: done)
                    }
                }
                Button("Cancel", role: .cancel) {}
            }
            .alert("Rename session", isPresented: $commands.renaming) {
                TextField("Title", text: $commands.title)
                Button("Cancel", role: .cancel) {}
                Button("Rename") { run("/title " + commands.title) }
                    .disabled(commands.title.trimmingCharacters(in: .whitespaces).isEmpty)
            }
    }
}

private struct CommandBrowser: View {
    let context: SlashCommand.Context
    let pick: (SlashCommand) -> Void
    var body: some View {
        List(SlashCommand.all.filter { context.allows($0.action) }) { command in
            Button { pick(command) } label: { CommandRow(command: command) }
        }.listStyle(.plain).navigationTitle("Commands").navigationBarTitleDisplayMode(.inline)
    }
}

private struct PromptPicker: View {
    struct Prompt: Decodable, Identifiable {
        let name: String
        let text, error: String?
        var id: String { name }
    }
    let insert: (String) -> Void
    @Environment(Workspace.self) private var workspace
    @State private var prompts: [Prompt]?
    @State private var error: String?

    var body: some View {
        List(prompts ?? []) { prompt in
            Button { if let text = prompt.text { insert(text) } } label: {
                VStack(alignment: .leading, spacing: 4) {
                    Text(prompt.name).font(.headline)
                    Text(prompt.text ?? prompt.error ?? "").font(.footnote).foregroundStyle(prompt.text == nil ? .orange : .secondary).lineLimit(2)
                }
            }.disabled(prompt.text == nil)
        }
        .listStyle(.plain).navigationTitle("Prompts").navigationBarTitleDisplayMode(.inline)
        .overlay {
            if let error { Text(error).foregroundStyle(.orange).padding() }
            else if prompts == nil { ProgressView() }
            else if prompts?.isEmpty == true {
                ContentUnavailableView("No saved prompts", systemImage: "text.quote", description: Text("Add Markdown files to ~/.ply/prompts on your server."))
            }
        }
        .task {
            do { prompts = try await workspace.bridge.call(["op": "prompts"], retryStale: true) }
            catch { self.error = error.localizedDescription }
        }
    }
}

private struct FindSheet: View {
    struct Hit: Decodable, Identifiable {
        let seq: Int64
        let kind, body: String
        var id: Int64 { seq }
    }
    struct Page: Decodable { let hits: [Hit] }
    let agent: String
    @State var query: String
    let jump: (Int64) -> Void
    @Environment(Workspace.self) private var workspace
    @State private var hits: [Hit] = []
    @State private var error: String?

    var body: some View {
        List(hits) { hit in
            Button { jump(hit.seq) } label: {
                Label { Text(hit.body).lineLimit(3) } icon: {
                    Image(systemName: hit.kind == "user" ? "person" : hit.kind == "assistant" ? "text.bubble" : "terminal")
                }.font(.subheadline)
            }
        }
        .listStyle(.plain).navigationTitle("Find").navigationBarTitleDisplayMode(.inline)
        .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Find in conversation")
        .autocorrectionDisabled().textInputAutocapitalization(.never)
        .overlay {
            if let error { Text(error).foregroundStyle(.orange).padding() }
            else if hits.isEmpty && !query.isEmpty { ContentUnavailableView.search(text: query) }
        }
        .task(id: query) {
            let term = query.trimmingCharacters(in: .whitespaces)
            guard !term.isEmpty else { hits = []; return }
            do {
                try await Task.sleep(for: .milliseconds(250))
                let page: Page = try await workspace.bridge.call(["op": "transcript", "agent": agent, "query": term], retryStale: true)
                hits = page.hits
                error = nil
            } catch { if !Task.isCancelled { self.error = error.localizedDescription } }
        }
    }
}

private struct SessionUsage: View {
    struct Row: Decodable {
        let cron: String?
        let tokens, capacity, input, cached, output: Int?
        let usd, priced_usd: Double?
        struct Children: Decodable { let priced_usd: Double }
        let subagents: Children?
    }
    let agent: String
    @Environment(Workspace.self) private var workspace
    @State private var rows: [Row]?
    @State private var error: String?

    var body: some View {
        Form {
            if let error { Text(error).foregroundStyle(.orange) }
            ForEach(Array((rows ?? []).enumerated()), id: \.offset) { _, row in
                Section(row.cron.map { "Schedule \($0)" } ?? "Session") {
                    if let tokens = row.tokens {
                        LabeledContent("Context", value: row.capacity.map { "\(tokens.formatted()) of \($0.formatted()) tokens" } ?? "\(tokens.formatted()) tokens")
                    }
                    LabeledContent("Input", value: (row.input ?? 0).formatted())
                    LabeledContent("Cached", value: (row.cached ?? 0).formatted())
                    LabeledContent("Output", value: (row.output ?? 0).formatted())
                    LabeledContent("Cost") {
                        Text((row.usd ?? row.priced_usd ?? 0).formatted(.currency(code: "USD")) + (row.usd == nil ? " (partial)" : ""))
                    }
                    if let children = row.subagents {
                        LabeledContent("Subagents", value: children.priced_usd.formatted(.currency(code: "USD")))
                    }
                }
            }
        }
        .navigationTitle("Session usage").navigationBarTitleDisplayMode(.inline)
        .overlay { if rows == nil && error == nil { ProgressView() } }
        .task {
            do { rows = try await workspace.bridge.call(["op": "usage", "args": [agent]], retryStale: true) }
            catch { self.error = error.localizedDescription }
        }
    }
}

private struct AccountUsage: View {
    struct Quota: Decodable {
        struct Account: Decodable { let id, label: String }
        struct Bucket: Decodable { let id: String; let left: Double?; let reset: Int64?; let disabled, stale: Bool? }
        struct Series: Decodable, Identifiable {
            let provider, window: String
            let accounts: [Bucket]
            var id: String { provider + window }
        }
        let accounts: [Account]
        let series: [Series]
    }
    @Environment(Workspace.self) private var workspace
    @State private var quota: Quota?
    @State private var error: String?

    var body: some View {
        Form {
            if let error { Text(error).foregroundStyle(.orange) }
            if let quota {
                ForEach(quota.series) { series in
                    Section("\(series.provider.capitalized) · \(series.window)") {
                        ForEach(series.accounts, id: \.id) { bucket in
                            LabeledContent(quota.accounts.first { $0.id == bucket.id }?.label ?? bucket.id) {
                                VStack(alignment: .trailing) {
                                    Text(bucket.disabled == true ? "Disabled" : bucket.left.map { "\(Int(($0 * 100).rounded()))% left" } ?? "Not reported")
                                    if let reset = bucket.reset {
                                        Text(Date(timeIntervalSince1970: Double(reset) / 1000), format: .relative(presentation: .named)).font(.caption)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        .navigationTitle("Account usage").navigationBarTitleDisplayMode(.inline)
        .overlay { if quota == nil && error == nil { ProgressView() } }
        .task {
            do { quota = try await workspace.bridge.call(["op": "quota"], retryStale: true) }
            catch { self.error = error.localizedDescription }
        }
    }
}

private struct ToolPicker: View {
    let agent: String?
    @Environment(Workspace.self) private var workspace

    var body: some View {
        let tools = workspace.tools
        Form {
            if let agent {
                Picker("This chat", selection: Binding(get: { tools.chats[agent] }, set: { tools.chats[agent] = $0 })) {
                    ForEach(ToolView.allCases) { Text($0.label).tag(Optional($0)) }
                    Text("Use default (level \(tools.defaultLevel.rawValue))").tag(ToolView?.none)
                }.pickerStyle(.inline)
            } else {
                Picker("Default", selection: Bindable(tools).defaultLevel) {
                    ForEach(ToolView.allCases) { Text($0.label).tag($0) }
                }.pickerStyle(.inline)
            }
        }.navigationTitle("Tool visibility").navigationBarTitleDisplayMode(.inline)
    }
}
