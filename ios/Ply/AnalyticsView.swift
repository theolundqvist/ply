import SwiftUI

struct AnalyticsContributor {
    let id, title: String
}

extension Color {
    static let gold = Color(rgb: AnalyticsPalette.gold)
}

struct SessionAnalytics: View {
    private struct Trigger: Equatable {
        let key: [String]
        let active: Bool
    }

    let target: AnalyticsTarget
    @Environment(Workspace.self) private var workspace
    @Environment(\.scenePhase) private var phase
    @State private var allSessions: Bool
    @State private var window = "24h"
    @State private var provider = "codex"
    @State private var detail: AnalyticsContributor?
    @State private var shown: [String]?
    @State private var timeline: SessionTimeline?
    @State private var ranking: AnalyticsRanking?
    @State private var error: String?
    @State private var updated: Date?
    @State private var stale = false
    @State private var loading: [String]?
    @State private var expanded: String?
    @State private var inspection: Int64?

    init(target: AnalyticsTarget) {
        self.target = target
        _allSessions = State(initialValue: target == .all)
    }

    private var session: String? {
        guard case .session(let id) = target else { return nil }
        return id
    }
    private var key: [String] {
        if let detail { return [detail.id] }
        if !allSessions, let session { return [session] }
        return ["--top", window, provider]
    }
    private var active: Bool { phase == .active && workspace.path.last == .analytics(target) }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                controls
                status
                content
            }
            .padding(16)
        }
        .background(Color.canvas)
        .foregroundStyle(Color.ink)
        .navigationTitle("Session analytics")
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await load(key, force: true) }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if let timeline, !timeline.isEmpty, let inspection, timeline.context.contains(inspection) {
                AnalyticsReadout(time: inspection, context: timeline.context, usage: timeline.usage[timeline.mode],
                                 usageTitle: timeline.usageTitle) {
                    self.inspection = nil
                }
            }
        }
        .task(id: Trigger(key: key, active: active)) { await follow(key) }
    }

    @ViewBuilder private var controls: some View {
        if session != nil {
            Picker("Scope", selection: Binding(get: { allSessions }, set: { allSessions = $0; detail = nil })) {
                Text("This session").tag(false)
                Text("All sessions").tag(true)
            }.pickerStyle(.segmented)
        }
        if let detail {
            VStack(alignment: .leading, spacing: 6) {
                Button("All sessions", systemImage: "chevron.left") { self.detail = nil }.font(.subheadline)
                Text("\(detail.title) · \(detail.id) · Full timeline, all models").font(.footnote).foregroundStyle(Color.gold)
            }
        } else if key.first == "--top" {
            Picker("Models", selection: $provider) {
                Text("Codex").tag("codex")
                Text("All models").tag("all")
            }.pickerStyle(.segmented)
            Picker("Window", selection: $window) {
                ForEach(["5h", "24h", "7d"], id: \.self) { Text($0).tag($0) }
            }.pickerStyle(.segmented)
        }
    }

    @ViewBuilder private var status: some View {
        if let updated {
            let label = loading == key ? "Updating" : stale ? "Refresh failed" : "Updated"
            let at = AnalyticsFormat.stamp(Int64(updated.timeIntervalSince1970 * 1000))
            Text("\(label) \(at)").font(.caption).foregroundStyle(stale ? Color.gold : Color.dim)
        }
    }

    @ViewBuilder private var content: some View {
        if let ranking {
            AnalyticsRankingView(report: ranking, expanded: $expanded) { detail = $0 }
        } else if let bound = Binding($timeline) {
            AnalyticsTimelineView(timeline: bound, inspection: $inspection)
        } else if let error {
            Text(error).font(.callout).foregroundStyle(Color.gold)
        } else {
            HStack(spacing: 8) {
                ProgressView()
                Text(key.first == "--top" ? "Ranking sessions and subagents…" : "Reading session history…").foregroundStyle(Color.dim)
            }.font(.subheadline)
        }
    }

    private func follow(_ key: [String]) async {
        show(key)
        guard active else { return }
        await load(key, force: false)
        guard key.first != "--top" else { return }
        while !Task.isCancelled {
            do { try await Task.sleep(for: .seconds(AnalyticsCache.freshness)) } catch { return }
            await load(key, force: true)
        }
    }

    private func show(_ key: [String]) {
        guard shown != key else { return }
        shown = key
        timeline = nil
        ranking = nil
        error = nil
        updated = nil
        stale = false
        expanded = nil
        inspection = nil
        if let entry = workspace.analytics.entry(key) { apply(entry) }
    }

    private func load(_ key: [String], force: Bool) async {
        loading = key
        defer { if loading == key { loading = nil } }
        do {
            let entry = try await workspace.analytics.load(key, from: workspace.bridge, force: force)
            guard shown == key else { return }
            apply(entry)
        } catch {
            guard shown == key, !(error is CancellationError) else { return }
            if updated != nil { stale = true } else { self.error = error.localizedDescription }
        }
    }

    private func apply(_ entry: AnalyticsCache.Entry) {
        switch entry.result {
        case .ranking(let report):
            ranking = report
            timeline = nil
        case .timeline(var next):
            if let timeline { next.keep(timeline) }
            timeline = next
            ranking = nil
        }
        updated = entry.at
        stale = false
        error = nil
    }
}

struct AnalyticsTimelineView: View {
    @Binding var timeline: SessionTimeline
    @Binding var inspection: Int64?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            headline
            if !timeline.gaps.isEmpty { gaps }
            if timeline.isEmpty {
                Text("No recorded requests").font(.subheadline).foregroundStyle(Color.dim)
            } else {
                Color.rule.frame(height: 0.5)
                contextSection
                usageSection
                Color.rule.frame(height: 0.5)
                AnalyticsCompactions(timeline: $timeline)
            }
        }
    }

    private var headline: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(timeline.cacheRate).font(.system(size: 28, weight: .bold).monospacedDigit()).foregroundStyle(Color.ply)
                Text(timeline.cachePartial ? "cached · partial" : "cached").font(.subheadline).foregroundStyle(Color.dim)
            }
            Text(timeline.summary).font(.footnote).foregroundStyle(Color.dim)
        }
    }

    private var gaps: some View {
        VStack(alignment: .leading, spacing: 4) {
            ForEach(timeline.gaps, id: \.self) { gap in
                Label(gap, systemImage: "exclamationmark.triangle").font(.caption)
            }
        }
        .foregroundStyle(Color.gold)
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 8).fill(Color.surface))
    }

    private var contextSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline) {
                Text("Context window").font(.headline)
                Spacer()
                if let latest = timeline.context.latest {
                    Text("Latest \(AnalyticsFormat.amount(latest, usd: false))").font(.caption).foregroundStyle(Color.ply)
                }
            }
            AnalyticsLegend(series: timeline.context.legend)
            zoomControls
            AnalyticsChartView(chart: timeline.context, focus: timeline.focus, inspection: $inspection)
            Text("Measured total, estimated shares · White: context command · Gold: compaction · Purple: session reset · Press and drag to inspect")
                .font(.caption2).foregroundStyle(Color.dim)
        }
    }

    private var zoomControls: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                if let span = timeline.last(3) {
                    AnalyticsChip(title: "Last 3h", active: timeline.window == span) { timeline.zoom(span) }
                }
                if let span = timeline.last(1) {
                    AnalyticsChip(title: "Last 1h", active: timeline.window == span) { timeline.zoom(span) }
                }
                AnalyticsChip(title: "Zoom in", systemImage: "plus.magnifyingglass") {
                    timeline.zoomIn(around: inspection ?? timeline.focus)
                }.disabled(!timeline.canZoomIn)
                if timeline.zoomed {
                    AnalyticsChip(title: "Earlier", systemImage: "chevron.left") { timeline.pan(-1) }
                        .disabled(timeline.window.start <= timeline.full.start)
                    AnalyticsChip(title: "Later", systemImage: "chevron.right") { timeline.pan(1) }
                        .disabled(timeline.window.end >= timeline.full.end)
                    AnalyticsChip(title: "Reset zoom") { timeline.zoom(timeline.full) }
                }
            }
        }
    }

    private var usageSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(timeline.usageTitle).font(.headline)
            if timeline.unitTitle != "Per request" {
                Text("Turns can include multiple calls and exceed the context window.").font(.caption2).foregroundStyle(Color.dim)
            }
            Picker("Unit", selection: $timeline.mode) {
                Text("Tokens").tag(0)
                Text("USD").tag(1)
                Text("Cumulative USD").tag(2)
            }.pickerStyle(.segmented)
            AnalyticsLegend(series: timeline.usage[timeline.mode].legend)
            AnalyticsChartView(chart: timeline.usage[timeline.mode], focus: timeline.focus, inspection: $inspection)
        }
    }
}

private struct AnalyticsChip: View {
    let title: String
    var systemImage: String? = nil
    var active = false
    let action: () -> Void
    @Environment(\.isEnabled) private var enabled

    var body: some View {
        Button(action: action) {
            HStack(spacing: 4) {
                if let systemImage { Image(systemName: systemImage) }
                Text(title)
            }
            .font(.caption)
            .foregroundStyle(active ? Color.ply : enabled ? Color.ink : Color.dim)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(RoundedRectangle(cornerRadius: 6).fill(Color(rgb: active ? 0x303b32 : 0x313131)))
        }
        .buttonStyle(.plain)
    }
}

struct AnalyticsCompactions: View {
    @Binding var timeline: SessionTimeline

    var body: some View {
        if timeline.episodes.isEmpty {
            Text("No recorded compactions").font(.subheadline).foregroundStyle(Color.dim)
        } else {
            let index = min(timeline.selected, timeline.episodes.count - 1)
            let episode = timeline.episodes[index]
            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    Text("Compaction \(index + 1) of \(timeline.episodes.count)").font(.headline)
                    Spacer()
                    Button("Previous", systemImage: "chevron.left") { timeline.selected = index - 1 }
                        .disabled(index == 0)
                    Button("Next", systemImage: "chevron.right") { timeline.selected = index + 1 }
                        .disabled(index + 1 >= timeline.episodes.count)
                }
                .labelStyle(.iconOnly).buttonStyle(.bordered).controlSize(.small)
                Text(episode.title).font(.footnote.monospaced()).foregroundStyle(Color.gold)
                Text(episode.summary).font(.subheadline)
                if !episode.breakdown.isEmpty {
                    Text(episode.breakdown).font(.footnote).foregroundStyle(Color.dim)
                }
                if !episode.rows.isEmpty {
                    AnalyticsRequestTable(rows: episode.rows).id(index)
                }
            }
        }
    }
}

private struct AnalyticsRequestTable: View {
    static let header = ["Time", "Activity", "Cached", "Uncached", "Output", "Cache hit", "Cost"]
    static let widths: [CGFloat] = [64, 240, 64, 70, 60, 70, 70]
    static let spacing: CGFloat = 8
    static let rowHeight: CGFloat = 22
    static let visibleRows = 8
    static var width: CGFloat { widths.reduce(0, +) + spacing * CGFloat(widths.count - 1) }
    let rows: [[String]]

    var body: some View {
        ScrollView(.horizontal) {
            VStack(alignment: .leading, spacing: 0) {
                line(Self.header, header: true)
                Color.rule.frame(width: Self.width, height: 0.5)
                ScrollView(.vertical) {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        ForEach(rows.indices, id: \.self) { i in line(rows[i], header: false) }
                    }
                }
                .frame(width: Self.width, height: Self.rowHeight * CGFloat(min(rows.count, Self.visibleRows)))
                .scrollDisabled(rows.count <= Self.visibleRows)
            }
        }
    }

    private func line(_ cells: [String], header: Bool) -> some View {
        HStack(spacing: Self.spacing) {
            ForEach(cells.indices, id: \.self) { i in
                Text(cells[i]).lineLimit(1)
                    .frame(width: Self.widths[i], alignment: i > 1 ? .trailing : .leading)
                    .foregroundStyle(header ? Color.dim : Self.color(i))
            }
        }
        .font(.system(size: 12, design: .monospaced))
        .frame(height: Self.rowHeight)
    }

    private static func color(_ column: Int) -> Color {
        (2...4).contains(column) ? Color(rgb: AnalyticsPalette.usage[column - 2].rgb) : .ink
    }
}
