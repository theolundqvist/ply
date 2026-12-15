import SwiftUI

extension Color {
    static let ply = Color(red: 0.58, green: 0.86, blue: 0.60)
    static let canvas = Color(white: 0.105)
    static let surface = Color(white: 0.155)
}

@main
struct PlywakeApp: App {
    @Environment(\.scenePhase) private var phase
    @State private var workspace = Workspace()

    var body: some Scene {
        WindowGroup {
            Group {
                if workspace.hello != nil {
                    NavigationStack(path: $workspace.path) {
                        Sessions(parent: nil)
                            .navigationDestination(for: Route.self) { route in
                                switch route {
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
    case chat(Session?)
    case children(String)
}

@MainActor @Observable
final class Workspace {
    var bridge: SSHBridge
    var hello: Hello?
    var path: [Route] = []
    var settings = false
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
    @Environment(Workspace.self) private var workspace
    @Environment(\.dismiss) private var dismiss
    @State private var server = Server()
    @State private var publicKey = ""
    @State private var copied = false
    @State private var connecting = false
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    HStack(spacing: 16) {
                        Image(systemName: "square.3.layers.3d").font(.largeTitle).foregroundStyle(Color.ply)
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Plywake").font(.title.bold())
                            Text("Connect to your agent server over SSH.").foregroundStyle(.secondary).font(.subheadline)
                        }
                    }.padding(.vertical, 8)
                }.listRowBackground(Color.clear).listRowInsets(EdgeInsets())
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
                        UIPasteboard.general.string = publicKey
                        copied = true
                    } label: {
                        Label(copied ? "Public key copied" : "Copy device public key", systemImage: copied ? "checkmark" : "key")
                    }.disabled(publicKey.isEmpty)
                } footer: {
                    Text("Add this line to ~/.ssh/authorized_keys on the server. It allows this phone to use Plywake, including running agents. The private key stays in Keychain.")
                }
                if let error { Text(error).font(.callout).foregroundStyle(.orange) }
                Button { Task { await connect() } } label: {
                    HStack {
                        Spacer()
                        if connecting { ProgressView() } else { Text("Connect").bold() }
                        Spacer()
                    }
                }.disabled(!server.valid || connecting || publicKey.isEmpty)
            }
            .disabled(connecting)
            .autocorrectionDisabled().textInputAutocapitalization(.never)
            .scrollDismissesKeyboard(.interactively)
            .scrollContentBackground(.hidden).background(Color.canvas)
            .toolbar {
                if workspace.hello != nil { Button("Cancel") { dismiss() } }
            }
            .task {
                server = workspace.bridge.server
                do {
                    publicKey = try Identity.publicLine()
                    // Development installs can retrieve this public line with devicectl.
                    try publicKey.write(to: URL.documentsDirectory.appending(path: "plywake.pub"), atomically: true, encoding: .utf8)
                    if workspace.hello == nil && server.valid { await connect() }
                } catch { self.error = error.localizedDescription }
            }
        }
    }

    private func connect() async {
        connecting = true
        error = nil
        defer { connecting = false }
        do { try await workspace.connect(server) }
        catch { self.error = error.localizedDescription }
    }
}
