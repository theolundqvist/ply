import SwiftUI

struct SubagentBadge: View {
    let count: Int
    let working: Bool

    private var label: String { count == 1 ? "1 subagent" : "\(count) subagents" }

    var body: some View {
        HStack(spacing: 4) {
            if working {
                Circle().fill(Color(rgb: 0x64b5ff)).frame(width: 8, height: 8)
            }
            Text(label).lineLimit(1).fixedSize()
        }
        .font(.caption)
        .foregroundStyle(Color.dim)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(working ? "\(label), working" : label)
    }
}

struct LiveActivityPanel: View {
    let activity: LiveActivity
    let open: (LiveActivity.Item) -> Void

    @State private var foldedSubagents = false
    @State private var foldedTools = false
    @State private var subagentOffset = 0
    @State private var toolOffset = 0

    private static let pageSize = 3
    private static let blue = Color(rgb: 0x64b5ff)

    var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { context in
            let now = Int64(context.date.timeIntervalSince1970 * 1000)
            let subagents = activity.runningSubagents
            let tools = activity.runningTools
            let total = subagents.count + tools.count
            VStack(alignment: .leading, spacing: 2) {
                if !subagents.isEmpty {
                    group(title: "Subagents", rows: subagents, total: total, now: now,
                          folded: $foldedSubagents, offset: $subagentOffset)
                }
                if !tools.isEmpty {
                    group(title: "Background tools", rows: tools, total: total, now: now,
                          folded: $foldedTools, offset: $toolOffset)
                }
            }
            .font(.system(size: 12))
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 18)
            .padding(.top, 4)
            .background(Color.canvas)
        }
    }

    @ViewBuilder
    private func group(title: String, rows: [LiveActivity.Item], total: Int, now: Int64,
                       folded: Binding<Bool>, offset: Binding<Int>) -> some View {
        let single = total == 1 && !folded.wrappedValue
        let shared = rows.count > 1 && rows.allSatisfy { abs($0.started - rows[0].started) < 1000 }
        if single {
            HStack(spacing: 0) {
                Button {
                    folded.wrappedValue = true
                    offset.wrappedValue = 0
                } label: {
                    Text("▾").foregroundStyle(Color.dim).frame(width: 14, alignment: .leading)
                        .frame(minHeight: 20).contentShape(Rectangle())
                }.buttonStyle(.plain).accessibilityLabel("Collapse \(title.lowercased())")
                taskRow(rows[0], now: now, timed: true)
            }
        } else {
            Button {
                folded.wrappedValue.toggle()
                offset.wrappedValue = 0
            } label: {
                HStack(spacing: 0) {
                    Text(folded.wrappedValue ? "▸" : "▾").frame(width: 14, alignment: .leading)
                    Text(heading(title, rows: rows, shared: shared, now: now)).lineLimit(1)
                    Spacer(minLength: 0)
                }
                .foregroundStyle(Color.dim)
                .frame(minHeight: 20)
                .contentShape(Rectangle())
            }.buttonStyle(.plain)

            if !folded.wrappedValue {
                let start = offset.wrappedValue < rows.count ? (offset.wrappedValue / Self.pageSize) * Self.pageSize : 0
                let end = min(start + Self.pageSize, rows.count)
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(start..<end, id: \.self) { i in
                        taskRow(rows[i], now: now, timed: !shared)
                    }
                    if rows.count > Self.pageSize {
                        let remaining = rows.count - end
                        Button {
                            offset.wrappedValue = remaining == 0 ? 0 : end
                        } label: {
                            Text(remaining == 0 ? "Back to first" : "+\(remaining) more")
                                .foregroundStyle(Color.dim)
                                .frame(minHeight: 20, alignment: .leading)
                                .contentShape(Rectangle())
                        }.buttonStyle(.plain)
                    }
                }.padding(.leading, 14)
            }
        }
    }

    private func heading(_ title: String, rows: [LiveActivity.Item], shared: Bool, now: Int64) -> String {
        var text = "\(title) · \(rows.count) running"
        if shared {
            text += " · " + LiveActivity.elapsed(Int(max(0, now - rows[0].started) / 1000))
        }
        return text
    }

    @ViewBuilder
    private func taskRow(_ item: LiveActivity.Item, now: Int64, timed: Bool) -> some View {
        let ink = item.id != nil ? Self.blue : Color.dim
        let content = HStack(spacing: 6) {
            ActivitySpinner(color: ink)
            Text(item.name).foregroundStyle(ink).lineLimit(1).frame(width: 36, alignment: .leading)
            Text(item.summary).foregroundStyle(Color.ink).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
            if timed {
                Text(LiveActivity.elapsed(Int(max(0, now - item.started) / 1000)))
                    .foregroundStyle(Color.dim).fixedSize()
            }
        }.frame(minHeight: 20).contentShape(Rectangle())

        if item.id != nil {
            Button { open(item) } label: { content }.buttonStyle(.plain)
        } else {
            content
        }
    }
}

private struct ActivitySpinner: View {
    let color: Color

    var body: some View {
        TimelineView(.animation) { context in
            let turn = context.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 0.95) / 0.95
            Circle()
                .trim(from: 0, to: 0.75)
                .stroke(color, style: StrokeStyle(lineWidth: 1.5, lineCap: .round))
                .frame(width: 10, height: 10)
                .rotationEffect(.degrees(turn * 360))
        }
    }
}
