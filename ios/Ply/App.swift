import SwiftUI

extension Color {
    init(rgb: Int) {
        self.init(red: Double(rgb >> 16) / 255, green: Double((rgb >> 8) & 255) / 255, blue: Double(rgb & 255) / 255)
    }
    static let ply = Color(rgb: 0x95dc99)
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

    var body: some Scene {
        WindowGroup {
            Group {
                if workspace.hello != nil {
                    NavigationStack(path: $workspace.path) {
                        DesktopBrowser(tabID: nil)
                            .navigationDestination(for: Route.self) { route in
                                switch route {
                                case .sessions: Sessions(parent: nil)
                                case .panes(let id): DesktopBrowser(tabID: id)
                                case .chat(let session): Chat(session: session)
                                case .children(let id): Sessions(parent: id)
                                }
                            }
                    }
                    .sheet(isPresented: $workspace.settings) { Setup() }
                } else {
                    Setup()
                }
            }
            .environment(workspace)
            .preferredColorScheme(.dark)
            .tint(.ply)
            .onChange(of: phase) { _, value in
                if value == .background { workspace.bridge.disconnect() }
            }
        }
    }
}

enum Route: Hashable {
    case sessions
    case panes(Int)
    case chat(Session?)
    case children(String)
}

@MainActor @Observable
final class Workspace {
    var bridge: SSHBridge
    var hello: Hello?
    var path: [Route] = []
    var settings = false
    var desktop: Desktop?
    var projectFilter: String?
    var directories: [String] = []
    var seen: [String: Int64] = [:]
    private var seenKey: String { "seen:" + bridge.server.address }

    init() {
        let saved = UserDefaults.standard.data(forKey: "server").flatMap { try? JSONDecoder().decode(Server.self, from: $0) }
        bridge = SSHBridge(server: saved ?? .preset)
    }

    func connect(_ server: Server) async throws {
        let candidate = SSHBridge(server: server)
        let info = try await candidate.hello()
        try Task.checkCancellation()
        bridge.disconnect()
        bridge = candidate
        path = []
        desktop = nil
        projectFilter = nil
        directories = [info.cwd]
        hello = info
        settings = false
        UserDefaults.standard.set(try JSONEncoder().encode(server), forKey: "server")
        seen = UserDefaults.standard.dictionary(forKey: seenKey) as? [String: Int64] ?? [:]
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
                            if workspace.hello == nil {
                                Button("Connect") { connect(workspace.bridge.server) }.disabled(identity == nil)
                            }
                        }
                    }
                    setup
                case .approval(let pairing):
                    approval(pairing)
                case .ssh(let target):
                    Section {
                        Text(target.address).font(.body.monospaced())
                        if operation != nil { ProgressView("Connecting over SSH…") }
                        else { Button("Retry SSH") { connect(target) } }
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
                        case .success(let pairing): step = .approval(pairing)
                        case .failure(let problem): error = problem.message
                        }
                    }
                    .navigationTitle("Scan the code on your Mac").navigationBarTitleDisplayMode(.inline)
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
                    if workspace.hello == nil && server.valid { connect(server) }
                } catch { self.error = error.localizedDescription }
            }
            .onDisappear { operation?.cancel() }
            .onChange(of: phase) { _, phase in
                if phase == .background {
                    scanning = false
                    if case .ssh = step {
                        operation?.cancel()
                        operation = nil
                        retryOnReturn = true
                    } else if operation != nil {
                        reset()
                        error = "Pairing stopped. Scan a new code and keep Ply open until your Mac approves."
                    }
                } else if phase == .active && retryOnReturn {
                    retryOnReturn = false
                    if case .ssh(let target) = step { connect(target) }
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
            Text("Join the same Wi-Fi as your Mac. In Ply on your Mac, run /connect-phone and scan the code here.")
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

    @ViewBuilder private func approval(_ pairing: Pairing) -> some View {
        Section("Confirm server") {
            Text(pairing.server.address).font(.body.monospaced())
            Text("Only pair with your own Mac. Ply will send it this device’s public key and trust the SSH host key in this code.")
                .font(.callout).foregroundStyle(.secondary)
            replacementWarning(pairing.server)
        }
        Section {
            LabeledContent("Pairing code") {
                Text(identity?.pairingCode ?? "").font(.title2.monospaced().bold()).foregroundStyle(Color.ply)
            }
            if operation == nil {
                Button("Pair with this server") { connect(pairing.server, after: pairing) }
            } else {
                ProgressView("Waiting for your Mac…")
            }
        } footer: {
            Text("Approve on your Mac only if the codes match. Approval grants this device access to your files and agents.")
        }
        Button("Cancel pairing", role: .cancel) { reset() }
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
            Button("Connect") { connect(server) }.disabled(!server.valid || identity == nil)
        }
    }

    @ViewBuilder private func replacementWarning(_ target: Server) -> some View {
        let current = workspace.bridge.server
        if current.valid && current != target {
            Text("Connecting will replace the saved settings for \(current.address) after SSH succeeds.")
                .font(.callout).foregroundStyle(.orange)
        }
    }

    private func reset() {
        operation?.cancel()
        operation = nil
        retryOnReturn = false
        step = .setup
        error = nil
    }

    private func connect(_ target: Server, after pairing: Pairing? = nil) {
        guard let identity, operation == nil else { return }
        advanced = false
        error = nil
        if pairing == nil { step = .ssh(target) }
        operation = Task {
            do {
                if let pairing {
                    try await pairing.requestApproval(for: identity)
                    try Task.checkCancellation()
                    step = .ssh(target)
                }
                try await workspace.connect(target)
            } catch {
                guard !Task.isCancelled else { return }
                if case .approval = step { step = .setup }
                self.error = error.localizedDescription
            }
            operation = nil
        }
    }
}
