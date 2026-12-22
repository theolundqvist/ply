import SwiftUI
import UniformTypeIdentifiers

extension Color {
    init(rgb: Int) {
        self.init(red: Double(rgb >> 16) / 255, green: Double((rgb >> 8) & 255) / 255, blue: Double(rgb & 255) / 255)
    }
    // Reading the observable preference here also updates explicit brand-colored views.
    static var ply: Color { Appearance.shared.accent.color }
    static let canvas = Color(rgb: 0x1c1c1c)
    static let ink = Color(rgb: 0xdcdcdc)
    static let dim = Color(rgb: 0xa3a3a3)
    static let rule = Color(rgb: 0x404040)
    static let surface = Color(rgb: 0x262626)
}

@main
struct PlyApp: App {
    @Environment(\.scenePhase) private var phase
    @State private var workspace = Workspace()
    @State private var appearance = Appearance.shared
    @State private var icons = AppIconStore()
    @UIApplicationDelegateAdaptor(NotificationDelegate.self) private var notifications

    var body: some Scene {
        WindowGroup {
            Group {
                if workspace.hello != nil {
                    NavigationStack(path: $workspace.path) {
                        DesktopBrowser(tabID: nil)
                            .id(ObjectIdentifier(workspace.bridge))
                            .navigationDestination(for: Route.self) { route in
                                switch route {
                                case .sessions: Sessions(parent: nil)
                                case .plugins: PluginGallery()
                                case .pullRequest(let key): PullRequestView(key: key).id(key)
                                case .diff(let key, let path):
                                    if let path { PullRequestPatch(key: key, path: path) } else { PullRequestFiles(key: key) }
                                case .preview(let url):
                                    PreviewView(url: url, server: workspace.bridge.server).id(url)
                                case .installed(let name, let resource):
                                    PluginPane(source: PluginSource(installed: name, resource: resource), server: workspace.bridge.server).id(route)
                                case .plugin(let id):
                                    if let source = workspace.desktop?.panes[id]?.source {
                                        PluginPane(source: source, server: workspace.bridge.server)
                                    } else { Text("Plugin unavailable") }
                                case .panes(let id): DesktopBrowser(tabID: id)
                                case .chat(let session): Chat(session: session)
                                case .blank(let id): Chat(session: nil, pane: id)
                                case .split(let target): Chat(session: nil, split: target)
                                case .cleared(let target): Chat(session: nil, cleared: target).id(target)
                                case .children(let id): Sessions(parent: id)
                                case .analytics(let target): SessionAnalytics(target: target)
                                }
                            }
                    }
                    .safeAreaInset(edge: .bottom) {
                        if let closed = workspace.closedChat {
                            HStack {
                                Text("Session closed").font(.subheadline)
                                Spacer()
                                Button("Undo") { workspace.changeChat(closed, undo: true) }
                                Button("Dismiss", systemImage: "xmark") { workspace.closedChat = nil }
                                    .labelStyle(.iconOnly).padding(.leading, 8)
                            }
                            .disabled(workspace.changingChat)
                            .padding().background(.regularMaterial)
                        }
                    }
                    .alert("Session action failed", isPresented: Binding(get: { workspace.chatError != nil }, set: { if !$0 { workspace.chatError = nil } })) {
                        Button("OK", role: .cancel) {}
                    } message: { Text(workspace.chatError ?? "") }
                    .sheet(isPresented: $workspace.settings) { Setup() }
                } else {
                    Setup()
                }
            }
            .environment(workspace)
            .environment(appearance)
            .environment(icons)
            .environment(notifications.alerts)
            .onChange(of: workspace.hello == nil ? nil : ObjectIdentifier(workspace.bridge), initial: true) { _, _ in
                notifications.alerts.attach(workspace)
            }
            .onChange(of: workspace.tabsLoaded) { _, loaded in
                if loaded { notifications.alerts.attach(workspace) }
            }
            .environment(\.openURL, OpenURLAction { url in
                if let (name, resource) = PluginSource.link(url) {
                    workspace.path.append(.installed(name, resource))
                    return .handled
                }
                if let preview = PreviewLink.target(url) {
                    workspace.path.append(.preview(preview))
                    return .handled
                }
                let cockpit = workspace.hello?.plugins?.contains("pr-cockpit") == true
                guard let key = PullRequestLink.key(from: url, allowGitHub: cockpit) else { return .systemAction }
                workspace.openPR(key)
                return .handled
            })
            .onOpenURL { url in
                if let key = PullRequestLink.key(from: url) { workspace.openPR(key) }
            }
            .preferredColorScheme(.dark)
            .tint(.ply)
            .onChange(of: phase) { _, value in
                if value == .background { workspace.suspend() }
                if value == .active { workspace.resume(); icons.refresh() }
                if value == .active && notifications.alerts.denied { notifications.alerts.refresh() }
            }
        }
    }
}

enum Route: Hashable {
    case pullRequest(String)
    case diff(String, String?)
    case sessions
    case plugins
    case plugin(Int)
    case installed(String, String? = nil)
    case panes(Int)
    case chat(Session?)
    case blank(Int)
    case split(PaneSplit)
    case cleared(ClearedChat)
    case children(String)
    case analytics(AnalyticsTarget)
    case preview(URL)
}

@MainActor @Observable
final class Workspace {
    var bridge: SSHBridge
    var hello: Hello?
    var path: [Route] = []
    var visibleChat: String?
    let tools = ToolVisibility()
    private(set) var tabsLoaded = false
    @ObservationIgnored var transcripts: TranscriptCache
    @ObservationIgnored var analytics = AnalyticsCache()
    @ObservationIgnored private var launch: LaunchCache
    @ObservationIgnored private var replies: [String: Any] = [:]
    @ObservationIgnored private var staleHello = false
    @ObservationIgnored private var refreshingHello = false
    @ObservationIgnored private var lingering = UIBackgroundTaskIdentifier.invalid
    private var pendingPR: String?

    func openPR(_ key: String) {
        guard hello != nil else { pendingPR = key; return }
        settings = false
        if case .pullRequest = path.last { path.removeLast() }
        path.append(.pullRequest(key))
    }
    var settings = false
    private(set) var disconnected = UserDefaults.standard.bool(forKey: "disconnected")
    struct ClosedChat {
        let agent: String
        let token = UUID().uuidString.replacingOccurrences(of: "-", with: "")
    }
    var closedChat: ClosedChat?
    var changingChat = false
    var chatError: String?

    func changeChat(_ chat: ClosedChat, undo: Bool = false, leaving: Route? = nil) {
        guard !changingChat else { return }
        changingChat = true
        Task { [bridge] in
            defer { if self.bridge === bridge { changingChat = false } }
            do {
                try await bridge.send(["op": undo ? "undo-close-chat" : "close-chat",
                                       "agent": chat.agent, "token": chat.token])
                guard self.bridge === bridge else { return }
                closedChat = undo ? nil : chat
                if let leaving, path.last == leaving { path.removeLast() }
            } catch {
                if self.bridge === bridge { chatError = error.localizedDescription }
            }
        }
    }

    var desktop: Desktop?
    var projectFilter: String?
    var directories: [String] = []
    var seen: [String: Int64] = [:]
    private var seenKey: String { "seen:" + bridge.server.address }

    init() {
        let saved = UserDefaults.standard.data(forKey: "server").flatMap { try? JSONDecoder().decode(Server.self, from: $0) }
        let server = saved ?? .preset
        let launch = LaunchCache(server)
        bridge = SSHBridge(server: server)
        self.launch = launch
        transcripts = TranscriptCache(disk: launch.chats)
        guard !disconnected, let info = launch.hello else { return }
        adopt(info)
        desktop = launch.desktop
        staleHello = true
    }

    func disconnect() {
        disconnected = true
        UserDefaults.standard.set(true, forKey: "disconnected")
        bridge.disconnect()
        bridge = SSHBridge(server: bridge.server)
        settings = false
        path = []
        hello = nil
        desktop = nil
        tabsLoaded = false
    }

    func connect(_ server: Server) async throws {
        let candidate = SSHBridge(server: server)
        let info = try await candidate.hello()
        try Task.checkCancellation()
        bridge.disconnect()
        closedChat = nil
        changingChat = false
        chatError = nil
        bridge = candidate
        path = []
        projectFilter = nil
        tabsLoaded = false
        staleHello = false
        refreshingHello = false
        launch = LaunchCache(server)
        desktop = launch.desktop
        transcripts = TranscriptCache(disk: launch.chats)
        analytics = AnalyticsCache()
        replies = [:]
        adopt(info)
        settings = false
        if let key = pendingPR {
            pendingPR = nil
            openPR(key)
        }
        UserDefaults.standard.set(try JSONEncoder().encode(server), forKey: "server")
        disconnected = false
        UserDefaults.standard.removeObject(forKey: "disconnected")
        launch.save(info, as: "hello.json")
    }

    private func adopt(_ info: Hello) {
        directories = [info.cwd]
        hello = info
        seen = UserDefaults.standard.dictionary(forKey: seenKey) as? [String: Int64] ?? [:]
    }

    func loadedTabs(on loaded: SSHBridge) {
        guard loaded === bridge else { return }
        if !tabsLoaded { tabsLoaded = true }
        guard staleHello, !refreshingHello else { return }
        refreshingHello = true
        Task {
            defer { if loaded === bridge { refreshingHello = false } }
            guard let info = try? await loaded.hello(), loaded === bridge else { return }
            staleHello = false
            hello = info
            launch.save(info, as: "hello.json")
        }
    }

    func recall<T: Decodable>(_ name: String) -> T? {
        if let hit = replies[name] as? T { return hit }
        let saved: T? = launch.load(name)
        replies[name] = saved
        return saved
    }

    func remember<T: Encodable>(_ value: T, as name: String) {
        replies[name] = value
        launch.save(value, as: name)
    }

    func suspend() {
        guard lingering == .invalid else { return }
        let open = bridge
        lingering = UIApplication.shared.beginBackgroundTask {
            open.disconnect()
            MainActor.assumeIsolated { self.endBackgroundTask() }
        }
        if lingering == .invalid { open.disconnect() }
    }

    func resume() {
        bridge.markResumed()
        endBackgroundTask()
    }

    private func endBackgroundTask() {
        guard lingering != .invalid else { return }
        UIApplication.shared.endBackgroundTask(lingering)
        lingering = .invalid
    }

    func markSeen(_ id: String, through cursor: Int64) {
        guard cursor > seen[id, default: 0] else { return }
        seen[id] = cursor
        UserDefaults.standard.set(seen, forKey: seenKey)
    }
}

struct Setup: View {
    private enum Step {
        case setup
        case approval(Pairing)
        case ssh(Server)

        var target: Server? {
            switch self {
            case .setup: nil
            case .approval(let pairing): pairing.server
            case .ssh(let server): server
            }
        }
    }

    @Environment(Workspace.self) private var workspace
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var phase
    @State private var server = Server()
    @State private var identity: Identity?
    @State private var copied = false
    @State private var advanced = false
    @State private var scanning = false
    @State private var step = Step.setup
    @State private var waiting: Task<Void, Never>?
    @State private var operation: Task<Void, Never>?
    @State private var retryOnReturn = false
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Form {
                HStack(spacing: 16) {
                    Image(systemName: "square.3.layers.3d").font(.largeTitle).foregroundStyle(Color.ply)
                    Text("Ply").font(.title.bold())
                }.padding(.vertical, 8).listRowBackground(Color.clear).listRowInsets(EdgeInsets())
                if let error { Text(error).font(.callout).foregroundStyle(.orange) }
                switch step {
                case .setup:
                    if !advanced && workspace.bridge.server.valid {
                        Section {
                            LabeledContent("Server", value: workspace.bridge.server.address)
                            Button(workspace.hello == nil && !workspace.disconnected ? "Connect" : "Reconnect") {
                                connect(.ssh(workspace.bridge.server))
                            }.disabled(identity == nil)
                            if workspace.hello != nil {
                                Button("Disconnect") { workspace.disconnect() }
                            }
                        }
                    }
                    setup
                    AppearanceSettings()
                    if workspace.hello != nil { WaitingAlertSettings() }
                    ToolVisibilitySettings()
                case .approval(let pairing):
                    if let identity { approval(pairing, identity: identity) }
                case .ssh(let target):
                    Section {
                        Text(target.address).font(.body.monospaced())
                        if operation != nil { ProgressView("Connecting over SSH…") }
                        else { Button("Retry SSH") { connect(step) } }
                        Button("Cancel", role: .cancel) { reset() }
                    }
                    if operation == nil { setup } else { twingate }
                }
            }
            .autocorrectionDisabled().textInputAutocapitalization(.never)
            .scrollDismissesKeyboard(.interactively)
            .scrollContentBackground(.hidden).background(Color.canvas)
            .toolbar {
                if workspace.hello != nil { Button("Close") { reset(); dismiss() } }
            }
            .sheet(isPresented: $scanning) {
                NavigationStack {
                    PairingScanner { result in
                        guard scanning else { return }
                        scanning = false
                        switch result {
                        case .success(let pairing): pair(pairing)
                        case .failure(let problem): error = problem.message
                        }
                    }
                    .navigationTitle("Only scan your own Mac’s code").navigationBarTitleDisplayMode(.inline)
                    .toolbar { Button("Cancel") { scanning = false } }
                }
            }
            .task {
                guard identity == nil else { return }
                server = workspace.bridge.server
                do {
                    let key = try await Identity.prepare()
                    guard !Task.isCancelled else { return }
                    identity = key
                    if workspace.hello == nil && !workspace.disconnected && server.valid { connect(.ssh(server)) }
                } catch { self.error = error.localizedDescription }
            }
            .task(id: copied) {
                guard copied else { return }
                try? await Task.sleep(for: .seconds(2))
                if !Task.isCancelled { copied = false }
            }
            .onDisappear { cancelOperations() }
            .onChange(of: phase) { _, phase in
                if phase == .background {
                    scanning = false
                    if operation != nil { retryOnReturn = true }
                    if case .ssh = step { retryOnReturn = true }
                    cancelOperations()
                } else if phase == .active && retryOnReturn {
                    retryOnReturn = false
                    connect(step)
                }
            }
        }
    }

    @ViewBuilder private var setup: some View {
        Section {
            Button("Scan QR code", systemImage: "qrcode.viewfinder") {
                reset()
                advanced = false
                if PairingScanner.available { scanning = true }
                else { error = PairingScanner.unavailable.message }
            }.font(.headline).disabled(identity == nil)
        } footer: {
            Text("Only scan a code you opened with /connect-phone in Ply on your own Mac. Scanning trusts the server’s SSH host key and sends your phone’s public key to the Mac for approval.")
        }
        twingate
        Button {
            reset()
            advanced.toggle()
        } label: {
            HStack {
                Text("Advanced")
                Spacer()
                Image(systemName: advanced ? "chevron.up" : "chevron.down").font(.caption)
            }
        }.disabled(identity == nil)
        if advanced { manual }
    }

    private var twingate: some View {
        Section {
            Link(destination: URL(string: "https://apps.apple.com/app/twingate/id1501686317")!) {
                Label("Get Twingate", systemImage: "arrow.up.right.square")
            }
        } footer: {
            Text("If your server uses Twingate, open Twingate and sign in on this device. Return to Ply to retry the SSH connection.")
        }
    }

    private func pair(_ pairing: Pairing) {
        step = .approval(pairing)
        guard let local = pairing.local, let identity else { return }
        waiting = Task {
            let approved = await local.approved(publicKey: identity.publicKey)
            guard !Task.isCancelled else { return }
            waiting = nil
            if approved { connect(.ssh(pairing.server)) }
            else { error = "No approval received. If you already approved on your Mac, connect directly. Otherwise use a pairing code." }
        }
    }

    @ViewBuilder private func approval(_ pairing: Pairing, identity: Identity) -> some View {
        let payload = "ply-phone:" + identity.publicKey
        Section {
            Text(pairing.server.address).font(.body.monospaced())
            replacementWarning(pairing.server)
        } header: { Text("Server") }
        Section {
            Text(identity.pairingCode(local: waiting != nil))
                .font(.title2.monospaced().bold()).foregroundStyle(Color.ply)
                .lineLimit(1).minimumScaleFactor(0.65)
            if waiting != nil { ProgressView("Waiting for approval on your Mac…") }
        } footer: {
            Text("Approve access to your files and agents on your Mac only if the fingerprints match.")
        }
        if waiting != nil {
            Button("Use pairing code instead") { cancelOperations() }
        } else {
            Section {
                Button {
                    UIPasteboard.general.setItems([[UTType.utf8PlainText.identifier: payload]], options: [
                        .localOnly: false, .expirationDate: Date().addingTimeInterval(120)
                    ])
                    copied = true
                } label: {
                    Label(copied ? "Pairing code copied" : "Copy pairing code", systemImage: copied ? "checkmark" : "doc.on.doc")
                }
                ShareLink(item: payload) { Label("Share pairing code", systemImage: "square.and.arrow.up") }
            } footer: {
                Text("Paste the code in Ply on your Mac within 2 minutes. If Universal Clipboard isn’t available, share the code instead.")
            }
        }
        Section {
            if operation != nil { ProgressView("Connecting over SSH…") }
            else {
                Button("Connect to server") {
                    cancelOperations()
                    connect(step)
                }
            }
        } footer: {
            Text("Use this if your Mac has already approved this phone.")
        }
        Button("Cancel pairing", role: .cancel) { reset() }
        twingate
    }

    @ViewBuilder private var manual: some View {
        Section("Server") {
            LabeledContent("Host") {
                TextField("Host or IP", text: $server.host).keyboardType(.URL)
            }
            LabeledContent("Port") {
                TextField("22", value: $server.port, format: .number.grouping(.never)).keyboardType(.numberPad)
            }
            LabeledContent("User") { TextField("Username", text: $server.user) }
        }.multilineTextAlignment(.trailing)
        Section {
            TextField("ssh-ed25519 …", text: $server.hostKey, axis: .vertical)
                .lineLimit(1...4).font(.footnote.monospaced())
        } header: { Text("Trusted host public key") } footer: {
            Text("Copy /etc/ssh/ssh_host_ed25519_key.pub from the server using a trusted connection.")
        }
        Section {
            Button {
                UIPasteboard.general.string = identity?.publicLine
                copied = true
            } label: {
                Label(copied ? "Public key copied" : "Copy device public key", systemImage: copied ? "checkmark" : "key")
            }.disabled(identity == nil)
        } footer: {
            Text("Add this line to ~/.ssh/authorized_keys on the server. It allows this phone to use Ply, including running agents. The private key stays in Keychain.")
        }
        Section {
            replacementWarning(server)
            Button("Connect") { connect(.ssh(server)) }.disabled(!server.valid || identity == nil)
        }
    }

    @ViewBuilder private func replacementWarning(_ target: Server) -> some View {
        let current = workspace.bridge.server
        if current.valid && current != target {
            Text("Connecting will replace the saved settings for \(current.address) after SSH succeeds.")
                .font(.callout).foregroundStyle(.orange)
        }
    }

    private func cancelOperations() {
        waiting?.cancel()
        waiting = nil
        operation?.cancel()
        operation = nil
    }

    private func reset() {
        cancelOperations()
        retryOnReturn = false
        copied = false
        step = .setup
        error = nil
    }

    private func connect(_ next: Step) {
        guard let target = next.target, identity != nil, operation == nil else { return }
        advanced = false
        error = nil
        step = next
        operation = Task {
            do { try await workspace.connect(target) }
            catch {
                guard !Task.isCancelled else { return }
                self.error = error.localizedDescription
            }
            operation = nil
        }
    }
}
