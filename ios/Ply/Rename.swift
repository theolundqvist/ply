import SwiftUI

/// What the phone renames. The desktop names a single-chat tab after its session,
/// so renaming that tab renames the session, as on the Mac.
enum RenameTarget: Identifiable {
    case session(id: String, title: String)
    case tab(pane: Int, name: String)

    var id: String {
        switch self {
        case .session(let id, _): "session:\(id)"
        case .tab(let pane, _): "tab:\(pane)"
        }
    }

    var heading: String {
        switch self {
        case .session: "Rename session"
        case .tab: "Rename tab"
        }
    }

    var current: String {
        switch self {
        case .session(_, let title): title
        case .tab(_, let name): name
        }
    }

    var request: (String) -> [String: Any] {
        switch self {
        case .session(let id, _): { ["op": "title", "args": ["--agent", id, "--", $0]] }
        case .tab(let pane, _): { ["op": "rename-tab", "pane": pane, "title": $0] }
        }
    }
}

extension View {
    func renamePrompt(_ target: Binding<RenameTarget?>, done: @escaping () -> Void) -> some View {
        modifier(RenamePrompt(target: target, done: done))
    }
}

private struct RenamePrompt: ViewModifier {
    @Binding var target: RenameTarget?
    let done: () -> Void
    @Environment(Workspace.self) private var workspace
    @State private var text = ""
    @State private var error: String?

    func body(content: Content) -> some View {
        let name = text.trimmingCharacters(in: .whitespacesAndNewlines)
        content
            .onChange(of: target?.id) { text = target?.current ?? "" }
            .alert(target?.heading ?? "Rename", isPresented: Binding(get: { target != nil }, set: { if !$0 { target = nil } })) {
                TextField("Name", text: $text)
                Button("Cancel", role: .cancel) { target = nil }
                Button("Rename") {
                    if let target, name != target.current { submit(target.request(name)) }
                    target = nil
                }.disabled(name.isEmpty)
            }
            .alert("Couldn’t rename", isPresented: Binding(get: { error != nil }, set: { if !$0 { error = nil } })) {
                Button("OK", role: .cancel) {}
            } message: { Text(error ?? "") }
    }

    private func submit(_ request: [String: Any]) {
        let bridge = workspace.bridge
        Task {
            do {
                try await bridge.send(request)
                done()
            } catch { self.error = error.localizedDescription }
        }
    }
}
