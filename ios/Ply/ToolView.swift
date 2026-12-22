import SwiftUI

enum ToolView: Int, CaseIterable, Identifiable {
    case full = 1, inputs, calls, grouped, quiet, answers
    var id: Int { rawValue }

    var label: String {
        let text = switch self {
        case .full: "Show inputs and outputs"
        case .inputs: "Show inputs only"
        case .calls: "One row per tool call"
        case .grouped: "Group tool calls into one row"
        case .quiet: "Fold past progress with tool calls"
        case .answers: "Show replies and live progress"
        }
        return "\(rawValue). \(text)"
    }

    var foldsUpdates: Bool { self == .quiet || self == .answers }

    func folds(_ event: Event) -> Bool {
        if event.tool { return rawValue >= ToolView.grouped.rawValue }
        return foldsUpdates && (event.progress || event.background && !event.output)
    }

    func keeps(_ event: Event) -> Bool {
        switch self {
        case .grouped: event.kind == "media"
        case .quiet, .answers: event.output
        default: false
        }
    }
}

@Observable final class ToolVisibility {
    private let store: UserDefaults
    var defaultLevel: ToolView { didSet { store.set(defaultLevel.rawValue, forKey: "toolView") } }
    var chats: [String: ToolView] { didSet { store.set(chats.mapValues(\.rawValue), forKey: "chatToolViews") } }

    init(store: UserDefaults = .standard) {
        self.store = store
        defaultLevel = ToolView(rawValue: store.integer(forKey: "toolView")) ?? .quiet
        chats = (store.dictionary(forKey: "chatToolViews") as? [String: Int] ?? [:]).compactMapValues(ToolView.init)
    }

    func level(for agent: String?) -> ToolView { agent.flatMap { chats[$0] } ?? defaultLevel }
}

struct ToolVisibilitySettings: View {
    @Environment(Workspace.self) private var workspace

    var body: some View {
        Section("Tool visibility") {
            Picker("Default", selection: Bindable(workspace.tools).defaultLevel) {
                ForEach(ToolView.allCases) { Text($0.label).tag($0) }
            }.pickerStyle(.inline).labelsHidden()
        }
    }
}

extension Event {
    var background: Bool { kind == "user" && sender != nil }
    var output: Bool {
        if kind == "media" { return true }
        if background, case .files(let files) = data { return !files.isEmpty }
        return false
    }
    var progress: Bool {
        guard kind == "assistant" || kind == "delta" else { return false }
        return reply_phase == "progress" || (reply_phase != "reply" && (calls ?? 0) > 0)
    }
    var wake: Bool { sender == "Job" || sender == "Schedule" }
}

extension Transcript {
    struct Row: Identifiable {
        var id: Int64
        let event: Event
        var work: [Event]

        var summary: String {
            var calls = 0, updates = 0, messages = 0, wakes = 0
            for event in work {
                if event.tool { calls += 1 }
                else if event.progress { updates += 1 }
                else if event.wake { wakes += 1 }
                else { messages += 1 }
            }
            let counts = [(calls, "tool call"), (updates, "update"), (messages, "agent message"), (wakes, "job wake")]
            return counts.compactMap { count, noun -> String? in
                count == 0 ? nil : "\(count) \(noun)\(count == 1 ? "" : "s")"
            }.joined(separator: " · ")
        }
    }

    func liveProgress(_ view: ToolView, session: Session?) -> Event? {
        guard view.foldsUpdates, let session, session.running, let started = session.started else { return nil }
        let latest = stream.last { !$0.silent } ?? events.last { $0.kind == "assistant" || $0.kind == "error" }
        guard let latest, latest.progress, let time = latest.time, time >= started else { return nil }
        return latest
    }

    func visibleStream(_ view: ToolView) -> [Event] {
        guard !stream.isEmpty else { return [] }
        func visible(_ event: Event) -> Bool {
            event.hasText && !view.folds(event)
        }
        return stream.allSatisfy(visible) ? stream : stream.filter(visible)
    }

    final class Rows {
        private var key: (UUID, ToolView, Int64?)?
        private var value: [Row] = []

        func callAsFunction(_ transcript: Transcript, _ view: ToolView, live: Int64?) -> [Row] {
            if let key, key == (transcript.version, view, live) { return value }
            key = (transcript.version, view, live)
            value = transcript.rows(view, live: live)
            return value
        }
    }

    func rows(_ view: ToolView, live: Int64? = nil) -> [Row] {
        var result: [Row] = []
        var group: Int?
        // The current note renders below the stream, not a second time inside the disclosure.
        for event in events where event.seq != live {
            guard view.folds(event) else {
                if !view.keeps(event) { group = nil }
                result.append(Row(id: event.seq, event: event, work: []))
                continue
            }
            if let group {
                // Keep the event nearest the initial window as the row ID as either end grows.
                if result[group].id < windowStart { result[group].id = event.seq }
                result[group].work.append(event)
            } else {
                group = result.count
                result.append(Row(id: event.seq, event: event, work: [event]))
            }
        }
        if view == .answers {
            result.removeAll { !$0.work.isEmpty && $0.work.allSatisfy(\.progress) }
        }
        return result
    }
}
