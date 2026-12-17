import SwiftUI

struct PullRequestFiles: View {
    let key: String
    @Environment(Workspace.self) private var workspace
    @State private var files: [File]?
    @State private var error: String?

    private struct File: Decodable {
        let path, status: String
        let additions, deletions: Int
    }

    private struct Listing: Decodable { let files: [File] }

    private func row(_ file: File) -> some View {
        HStack(spacing: 9) {
            switch file.status {
            case "added": Text("A").foregroundStyle(Cockpit.green)
            case "deleted": Text("D").foregroundStyle(Cockpit.red)
            case "renamed": Text("R").foregroundStyle(Cockpit.amber)
            default: Text("M").foregroundStyle(Cockpit.muted)
            }
            Text(verbatim: file.path).lineLimit(2).truncationMode(.head).multilineTextAlignment(.leading)
            Spacer(minLength: 0)
            Text("+\(file.additions)").foregroundStyle(Cockpit.green)
            Text("−\(file.deletions)").foregroundStyle(Cockpit.red)
        }
        .font(.system(size: 12, design: .monospaced)).padding(.horizontal, 12).frame(minHeight: 44).contentShape(Rectangle())
        .accessibilityElement(children: .combine).accessibilityHint(file.status)
    }

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                if let error { Text(verbatim: error).font(.callout).foregroundStyle(Cockpit.amber).padding(14) }
                if let files {
                    if files.isEmpty { Cockpit.meta("No changed files").padding(14) }
                    ForEach(files.indices, id: \.self) { index in
                        if index > 0 { Divider() }
                        Button { workspace.path.append(.diff(key, files[index].path)) } label: { row(files[index]) }.buttonStyle(.plain)
                    }
                } else if error == nil { ProgressView().frame(maxWidth: .infinity).padding() }
            }.cockpitPanel().padding(14)
        }
        .background(Cockpit.background).foregroundStyle(Color(rgb: 0xf2f2f2))
        .navigationTitle("Files changed").navigationBarTitleDisplayMode(.inline)
        .refreshable { await load() }
        .task { await load() }
    }

    private func load() async {
        do {
            files = (try await workspace.bridge.call(["op": "pull-request-diff", "key": key]) as Listing).files
            error = nil
        } catch { if !Task.isCancelled { self.error = error.localizedDescription } }
    }
}

struct PullRequestPatch: View {
    let key, path: String
    @Environment(Workspace.self) private var workspace
    @State private var lines: [Line]?
    @State private var truncated = false
    @State private var error: String?

    private struct Reply: Decodable {
        let patch: String
        let truncated: Bool
    }

    private struct Line {
        let mark: Character
        let number: Int?
        let text: String
    }

    private static func lines(_ patch: String) -> [Line] {
        var old = 0, new = 0
        return patch.split(separator: "\n", omittingEmptySubsequences: false).dropLast(patch.hasSuffix("\n") ? 1 : 0).map { raw -> Line in
            switch raw.first {
            case "@":
                if let match = raw.firstMatch(of: #/^@@ -(\d+)(?:,\d+)? \+(\d+)/#) {
                    old = Int(match.1) ?? 0
                    new = Int(match.2) ?? 0
                }
                return Line(mark: "@", number: nil, text: String(raw))
            case "+":
                new += 1
                return Line(mark: "+", number: new - 1, text: String(raw.dropFirst()))
            case "-":
                old += 1
                return Line(mark: "-", number: old - 1, text: String(raw.dropFirst()))
            case "\\":
                return Line(mark: "@", number: nil, text: String(raw.dropFirst(2)))
            default:
                old += 1
                new += 1
                return Line(mark: " ", number: new - 1, text: String(raw.dropFirst()))
            }
        }
    }

    private func row(_ line: Line) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Text(verbatim: line.number.map(String.init) ?? "").foregroundStyle(Cockpit.muted).frame(width: 40, alignment: .trailing)
            Text(verbatim: line.text).foregroundStyle(line.mark == "@" ? Cockpit.muted : Color(rgb: 0xf2f2f2))
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.vertical, 2).padding(.trailing, 8)
        .background(line.mark == "+" ? Cockpit.green.opacity(0.14) : line.mark == "-" ? Cockpit.red.opacity(0.14) : Color.clear)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(line.mark == "+" ? "Added: \(line.text)" : line.mark == "-" ? "Removed: \(line.text)" : line.text)
    }

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                if let error { Text(verbatim: error).font(.system(.callout)).foregroundStyle(Cockpit.amber).padding(14) }
                if let lines {
                    if lines.isEmpty { Cockpit.meta("No text changes").padding(14) }
                    ForEach(lines.indices, id: \.self) { row(lines[$0]) }
                    if truncated { Cockpit.meta("This file’s diff is too long to show in full.").padding(14) }
                } else if error == nil { ProgressView().frame(maxWidth: .infinity).padding() }
            }.font(.system(size: 12, design: .monospaced))
        }
        .background(Cockpit.background)
        .navigationTitle(path.split(separator: "/").last.map(String.init) ?? path).navigationBarTitleDisplayMode(.inline)
        .refreshable { await load() }
        .task { await load() }
    }

    private func load() async {
        do {
            let reply: Reply = try await workspace.bridge.call(["op": "pull-request-diff", "key": key, "path": path])
            lines = Self.lines(reply.patch)
            truncated = reply.truncated
            error = nil
        } catch { if !Task.isCancelled { self.error = error.localizedDescription } }
    }
}
