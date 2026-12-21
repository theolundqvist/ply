import Foundation

enum AnalyticsTarget: Hashable {
    case session(String)
    case all
}

struct AnalyticsSeries {
    let name: String
    let rgb: Int
}

enum AnalyticsPalette {
    static let context = [
        AnalyticsSeries(name: "System", rgb: 0x8c86cf),
        AnalyticsSeries(name: "User", rgb: 0x6da6e3),
        AnalyticsSeries(name: "Assistant", rgb: 0x64bc93),
        AnalyticsSeries(name: "Calls", rgb: 0xe7b867),
        AnalyticsSeries(name: "Outputs", rgb: 0xd67a61),
        AnalyticsSeries(name: "Total only", rgb: 0x71757c),
    ]
    static let usage = [
        AnalyticsSeries(name: "Cached", rgb: 0x65b38b),
        AnalyticsSeries(name: "Uncached", rgb: 0x669fe2),
        AnalyticsSeries(name: "Output", rgb: 0xe4ac60),
        AnalyticsSeries(name: "Unsplit", rgb: 0x81858c),
        AnalyticsSeries(name: "Private maintenance", rgb: 0xb798ed),
    ]
    static let gold = 0xe7be82
    static let marker = 0xd6d6d6
    static let hairline = 0xe5e5e5
    static let grid = 0x383838
}

enum AnalyticsFormat {
    enum Stamp { case clock, minutes, day, dayClock, paddedDayClock }

    private static func formatter(_ format: String) -> DateFormatter {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = format
        return formatter
    }
    private static let clock = formatter("HH:mm:ss")
    private static let minutes = formatter("HH:mm")
    private static let day = formatter("d MMM")
    private static let dayClock = formatter("d MMM HH:mm:ss")
    private static let paddedDayClock = formatter("dd MMM HH:mm:ss")

    static func stamp(_ ms: Int64, _ style: Stamp = .clock) -> String {
        let date = Date(timeIntervalSince1970: Double(ms) / 1000)
        switch style {
        case .clock: return clock.string(from: date)
        case .minutes: return minutes.string(from: date)
        case .day: return day.string(from: date)
        case .dayClock: return dayClock.string(from: date)
        case .paddedDayClock: return paddedDayClock.string(from: date)
        }
    }

    static func amount(_ n: Double, usd: Bool) -> String {
        if usd {
            return String(format: n > 0 && n < 0.01 ? "$%.5f" : "$%.2f", n)
        }
        if n >= 1e6 { return String(format: "%.2fM", n / 1e6) }
        if n >= 1000 { return String(format: "%.1fk", n / 1000) }
        return String(format: "%.0f", n)
    }

    static func axis(_ n: Double, usd: Bool) -> String {
        usd && n < 1000 ? amount(n, usd: true) : (usd ? "$" : "") + amount(n, usd: false)
    }

    static func cost(_ value: Double?) -> String {
        value.map { String(format: "$%.4f", $0) } ?? "—"
    }

    static func tokens(_ value: Int64?) -> String {
        value.map { amount(Double($0), usd: false) } ?? "—"
    }

    static func append(_ note: inout String, _ text: String) {
        if !note.isEmpty { note += " · " }
        note += text
    }
}

struct AnalyticsTimeline: Decodable {
    struct Mix: Decodable {
        let system, user, assistant, calls, outputs, total_only: Double
    }
    struct Point: Decodable {
        let time: Int64
        let kind, model: String
        let aggregate: Bool?
        var isTurn: Bool { aggregate ?? (kind == "turn") }
        var maintenance: Bool { kind == "idle" || kind == "handoff" || kind == "soft" }
        var activity: String {
            switch kind {
            case "idle": "Idle cleanup"
            case "handoff": "Model handoff"
            default: kind
            }
        }
        let context: Mix?
        let input, cached, written, output: Int64?
        let usd, uncached_usd, cached_usd, output_usd: Double?
    }
    struct Tool: Decodable {
        let time: Int64
        let point: Int?
        let op: String
        let count: Int?
    }
    struct Compaction: Decodable {
        let time: Int64
        let point: Int?
        let kind: String
        let before, after: Int64?
        let after_point: Int?
        let calls: Int
        let requests: [Int]
        let usd, uncached_usd, cached_usd, output_usd: Double?
    }
    struct Reset: Decodable {
        let time: Int64
        let after_point: Int?
    }
    var resets: [Reset]?
    let points: [Point]
    let tools: [Tool]
    let compactions: [Compaction]
    let gaps: [String]
}

struct AnalyticsRanking: Decodable {
    struct Total: Decodable {
        let calls, unpriced, incomplete_tokens: Int
        let cached, uncached, output: Double
        let priced_usd, cached_usd, uncached_usd, output_usd, unsplit_usd: Double

        var usd: String {
            if unpriced > 0 && unpriced == calls { return "—" }
            return (unpriced > 0 ? "≥" : "") + AnalyticsFormat.amount(priced_usd, usd: true)
        }

        func part(_ value: Double) -> String {
            (unsplit_usd > 0 || unpriced > 0) && value == 0 ? "—" : AnalyticsFormat.amount(value, usd: true)
        }

        var breakdown: [(series: AnalyticsSeries, label: String)] {
            let parts: [(usd: Double, tokens: Double)] = [(cached_usd, cached), (uncached_usd, uncached), (output_usd, output), (unsplit_usd, 0)]
            var lines: [(series: AnalyticsSeries, label: String)] = []
            for (i, part) in parts.enumerated() where i != 3 || part.usd != 0 {
                var label = "\(AnalyticsPalette.usage[i].name) \(AnalyticsFormat.amount(part.usd, usd: true))"
                if i != 3 {
                    let count = part.tokens >= 1e9 ? String(format: "%.2fB", part.tokens / 1e9) : AnalyticsFormat.amount(part.tokens, usd: false)
                    label += " · \(count) tokens"
                }
                lines.append((AnalyticsPalette.usage[i], label))
            }
            return lines
        }
    }
    struct Agent: Decodable {
        let id, title: String
        let usage: Total
        var name: String {
            let trimmed = title.trimmingCharacters(in: .whitespacesAndNewlines)
            return trimmed.isEmpty ? id : trimmed
        }
        private enum CodingKeys: String, CodingKey { case id, title }
        init(from decoder: Decoder) throws {
            let fields = try decoder.container(keyedBy: CodingKeys.self)
            id = try fields.decode(String.self, forKey: .id)
            title = try fields.decode(String.self, forKey: .title)
            usage = try Total(from: decoder)
        }
    }
    struct Session: Decodable {
        let root: Agent
        let total, subagents: Total
        let subagent_count: Int
        let top_subagents: [Agent]
    }
    let session_count: Int
    let total, subagents: Total
    let models: [String: Total]
    let sessions: [Session]

    var subagentShare: String {
        var share = subagents.usd
        if total.priced_usd > 0 { share += String(format: " (%.0f%%)", 100 * subagents.priced_usd / total.priced_usd) }
        return share
    }

    var topModels: [(name: String, usd: String)] {
        models.sorted { $0.value.priced_usd > $1.value.priced_usd || ($0.value.priced_usd == $1.value.priced_usd && $0.key < $1.key) }
            .prefix(3)
            .map { (name: $0.key.split(separator: "/", maxSplits: 1).last.map(String.init) ?? $0.key, usd: $0.value.usd) }
    }

    var footnote: String {
        var note = "Top \(sessions.count) by cost, including nested subagents · Not a quota reading"
        if total.unpriced > 0 || total.incomplete_tokens > 0 {
            AnalyticsFormat.append(&note, "\(total.unpriced) unpriced · \(total.incomplete_tokens) missing token counts")
        }
        return note
    }
}

struct ChartSample: Equatable {
    var time: Int64
    var parts = [Double](repeating: 0, count: 6)
    var note = ""
    var marker = false
    var reset = false
    var missing = false
    var total: Double { parts.reduce(0, +) }
}

struct ChartSpan: Hashable {
    var start, end: Int64
    var length: Int64 { end - start }
}

struct AnalyticsChart {
    enum Style { case area, bars, running }
    let samples: [ChartSample]
    let keys: [AnalyticsSeries]
    let dollars: Bool
    let style: Style
    let markers: [Int]
    private(set) var span = ChartSpan(start: 0, end: 0)
    private(set) var range = 0..<0
    private(set) var high = 1.0
    private(set) var present = [Bool](repeating: false, count: 6)
    private(set) var revision = UUID()

    init(_ samples: [ChartSample], keys: [AnalyticsSeries], dollars: Bool, bars: Bool, domain: ChartSpan? = nil) {
        let sorted = samples.enumerated().sorted { ($0.element.time, $0.offset) < ($1.element.time, $1.offset) }.map(\.element)
        let style: Style = bars ? .bars : dollars ? .running : .area
        self.samples = sorted
        self.keys = keys
        self.dollars = dollars
        self.style = style
        markers = sorted.indices.filter { sorted[$0].marker || (style == .area && !sorted[$0].note.isEmpty) }
        zoom(domain ?? ChartSpan(start: sorted.first?.time ?? 0, end: sorted.last?.time ?? 0))
    }

    func cumulative() -> AnalyticsChart {
        var sums = [Double](repeating: 0, count: 6)
        var missing = false
        let totals = samples.map { sample -> ChartSample in
            for i in sums.indices { sums[i] += sample.parts[i] }
            missing = missing || sample.missing
            return ChartSample(time: sample.time, parts: sums, missing: missing)
        }
        return AnalyticsChart(totals, keys: keys, dollars: true, bars: false, domain: span)
    }

    private func partition(_ low: Int, _ high: Int, _ before: (ChartSample) -> Bool) -> Int {
        var (low, high) = (low, high)
        while low < high {
            let mid = (low + high) / 2
            if before(samples[mid]) { low = mid + 1 } else { high = mid }
        }
        return low
    }

    mutating func zoom(_ window: ChartSpan) {
        span = window
        var lower = partition(0, samples.count) { $0.time < window.start }
        let upper = partition(0, samples.count) { $0.time <= window.end }
        if style == .running && lower > 0 && (lower == samples.count || samples[lower].time > window.start) {
            lower -= 1
        }
        range = lower..<max(lower, upper)
        var peak = 0.0
        present = [Bool](repeating: false, count: 6)
        for sample in samples[range] {
            peak = max(peak, sample.total)
            for i in present.indices where sample.parts[i] > 0 { present[i] = true }
        }
        let step = pow(10, floor(log10(max(peak, 0.000001))) - 1)
        high = peak > 0 ? (peak / step).rounded(.up) * step : 1
        revision = UUID()
    }

    var visible: ArraySlice<ChartSample> { samples[range] }
    var legend: [AnalyticsSeries] { keys.indices.filter { present[$0] }.map { keys[$0] } }
    var latest: Double? { samples.last { !$0.missing }?.total }

    func contains(_ time: Int64) -> Bool { (span.start...max(span.start, span.end)).contains(time) }

    func hasPoints(_ window: ChartSpan) -> Bool {
        let i = partition(0, samples.count) { $0.time < window.start }
        return i < samples.count && samples[i].time <= window.end
    }

    func ratio(_ time: Int64) -> Double {
        guard span.end > span.start else { return 0.5 }
        return min(max(Double(time - span.start) / Double(span.length), 0), 1)
    }

    func time(at ratio: Double) -> Int64 {
        span.start + Int64((Double(span.length) * min(max(ratio, 0), 1)).rounded(.down))
    }

    func nearest(_ time: Int64) -> ChartSample? {
        if style == .running {
            let end = partition(range.lowerBound, range.upperBound) { $0.time <= time }
            return end > range.lowerBound ? samples[end - 1] : nil
        }
        let i = partition(range.lowerBound, range.upperBound) { $0.time < time }
        let first = max(i - 1, range.lowerBound)
        return samples[first..<min(first + 2, range.upperBound)].min { $0.time.distance(to: time).magnitude < $1.time.distance(to: time).magnitude }
    }

    func label(_ time: Int64, detail: Bool = false) -> String {
        if detail { return AnalyticsFormat.stamp(time, .dayClock) }
        if span.length >= 2 * 86_400_000 { return AnalyticsFormat.stamp(time, .day) }
        return AnalyticsFormat.stamp(time, span.length < 120_000 ? .clock : .minutes)
    }

    func readout(_ sample: ChartSample) -> String {
        if sample.missing && sample.total == 0 { return "—" }
        if style == .running && sample.missing { return "≥" + AnalyticsFormat.amount(sample.total, usd: true) }
        return AnalyticsFormat.amount(sample.total, usd: dollars)
    }

    func value(_ part: Double) -> String {
        dollars ? AnalyticsFormat.amount(part, usd: true) : String(format: "%.0f", part)
    }
}

struct AnalyticsEpisode {
    let time: Int64
    let title: String
    let summary: String
    let breakdown: String
    let rows: [[String]]
}

struct SessionTimeline {
    static let hour: Int64 = 3_600_000
    var context: AnalyticsChart
    var usage: [AnalyticsChart]
    var mode = 0
    let episodes: [AnalyticsEpisode]
    var selected: Int
    let full: ChartSpan
    private(set) var window: ChartSpan
    let summary: String
    let cacheRate: String
    let cachePartial: Bool
    let gaps: [String]

    var isEmpty: Bool { context.samples.isEmpty && usage[0].samples.isEmpty }
    let unitTitle: String
    var usageTitle: String { mode == 2 ? "Session cost" : unitTitle }
    var zoomed: Bool { window != full }
    var focus: Int64? { episodes.indices.contains(selected) ? episodes[selected].time : nil }
    var canZoomIn: Bool { window.length >= 120_000 }

    func last(_ hours: Int64) -> ChartSpan? {
        guard full.length > hours * Self.hour else { return nil }
        return ChartSpan(start: max(full.end - hours * Self.hour, full.start), end: full.end)
    }

    @discardableResult
    mutating func zoom(_ span: ChartSpan, requirePoints: Bool = true) -> Bool {
        guard span.start < span.end, span != window,
              !requirePoints || context.hasPoints(span) || usage[0].hasPoints(span) else { return false }
        window = span
        context.zoom(span)
        for i in usage.indices { usage[i].zoom(span) }
        if let i = episodes.lastIndex(where: { context.contains($0.time) }) { selected = i }
        return true
    }

    mutating func zoomIn(around focus: Int64?) {
        guard canZoomIn else { return }
        let half = window.length / 4
        let center = focus.flatMap { context.contains($0) ? $0 : nil } ?? window.start + window.length / 2
        let start = min(max(center - half, full.start), full.end - 2 * half)
        zoom(ChartSpan(start: start, end: start + 2 * half))
    }

    mutating func pan(_ direction: Int64) {
        let start = min(max(window.start + direction * (window.length / 2), full.start), full.end - window.length)
        zoom(ChartSpan(start: start, end: start + window.length), requirePoints: false)
    }

    mutating func keep(_ old: SessionTimeline) {
        mode = old.mode
        if old.zoomed { zoom(old.window) }
        if old.selected + 1 < old.episodes.count { selected = min(old.selected, max(episodes.count - 1, 0)) }
    }
}

extension SessionTimeline {
    init(_ data: AnalyticsTimeline) {
        typealias F = AnalyticsFormat
        let points = data.points
        var context: [ChartSample] = []
        var tokens: [ChartSample] = []
        var costs: [ChartSample] = []
        var contextIndex: [Int?] = []
        var sum = 0.0, priced = 0
        var allInput = 0.0, allCached = 0.0
        var partial = false
        let turns = points.contains(where: \.isTurn)
        unitTitle = turns ? (points.contains { !$0.isTurn } ? "Requests and turns" : "Per turn") : "Per request"
        var maintenance = 0, privateUSD = 0.0, unpriced = false
        for p in points {
            if p.maintenance {
                maintenance += 1
                privateUSD += p.usd ?? 0
                unpriced = unpriced || p.usd == nil
            }
            if let c = p.context, !p.maintenance {
                contextIndex.append(context.count)
                context.append(ChartSample(time: p.time, parts: [c.system, c.user, c.assistant, c.calls, c.outputs, c.total_only]))
            } else {
                contextIndex.append(nil)
            }
            let input = p.input.map(Double.init), cached = p.cached.map(Double.init), output = p.output.map(Double.init)
            var note = "\(p.model) · \(F.cost(p.usd))"
            if p.kind != "inference" { F.append(&note, p.activity) }
            if let input, let cached, input > 0 { F.append(&note, String(format: "%.1f%% cached", 100 * cached / input)) }
            if let written = p.written, written > 0 { F.append(&note, "\(F.tokens(written)) written") }
            var parts = [Double](repeating: 0, count: 6)
            if let input, let cached {
                allInput += input
                allCached += cached
                parts[0] = cached
                parts[1] = max(input - cached, 0)
            } else {
                partial = true
                parts[3] = input ?? 0
            }
            parts[2] = output ?? 0
            if p.maintenance {
                F.append(&note, "Input \(F.tokens(p.input)) · Cached \(F.tokens(p.cached)) · Output \(F.tokens(p.output))")
                parts = [0, 0, 0, 0, parts.reduce(0, +), 0]
            }
            tokens.append(ChartSample(time: p.time, parts: parts, note: note, missing: input == nil || cached == nil || output == nil))
            var spend = [Double](repeating: 0, count: 6)
            if let usd = p.usd {
                sum += usd
                priced += 1
                if p.maintenance {
                    spend[4] = usd
                } else if let c = p.cached_usd, let u = p.uncached_usd, let o = p.output_usd {
                    spend[0] = c
                    spend[1] = u
                    spend[2] = o
                } else {
                    spend[3] = usd
                }
            }
            costs.append(ChartSample(time: p.time, parts: spend, note: note, missing: p.usd == nil))
        }
        func index(_ point: Int?) -> Int? {
            guard let point, contextIndex.indices.contains(point) else { return nil }
            return contextIndex[point]
        }
        let edits: Set<String> = ["drop", "replace", "restore"]
        var operations: [Int: (label: String, edited: Bool)] = [:]
        for tool in data.tools {
            var op = "context \(tool.op)"
            if let n = tool.count { op += " ×\(n)" }
            if let point = tool.point {
                var entry = operations[point] ?? ("", false)
                F.append(&entry.label, op)
                entry.edited = entry.edited || edits.contains(tool.op)
                operations[point] = entry
            }
            if let i = index(tool.point) {
                F.append(&context[i].note, op)
            } else if tool.point == nil {
                context.append(ChartSample(time: tool.time, note: op, missing: true))
            }
        }
        for reset in data.resets ?? [] {
            if let i = index(reset.after_point), context[i].time == reset.time {
                context[i].reset = true
                F.append(&context[i].note, "Session reset")
            } else {
                context.append(ChartSample(time: reset.time, note: "Session reset", reset: true, missing: true))
            }
        }
        var episodes: [AnalyticsEpisode] = []
        for e in data.compactions {
            let after = e.after_point.flatMap { points.indices.contains($0) ? points[$0] : nil }
            var outcome = "\(F.tokens(e.before)) → \(F.tokens(e.after))"
            if let before = e.before, before > 0, let result = e.after {
                outcome += String(format: " (%+.1f%%)", Double(result - before) * 100 / Double(before))
            }
            let aggregate = e.requests.contains { points.indices.contains($0) && points[$0].isTurn }
            let units = aggregate ? "records" : "requests"
            let detail = "\(outcome) · \(e.calls) \(units) · \(aggregate ? "Cost" : "Turn") \(F.cost(e.usd)) · Next \(after.map { F.cost($0.usd) } ?? "—")"
            var note = "\(e.kind) · \(detail)"
            if let first = e.point {
                let last = e.after_point ?? points.count
                for tool in data.tools where edits.contains(tool.op) {
                    guard let p = tool.point, p >= first, p < last else { continue }
                    F.append(&note, tool.op)
                    if let n = tool.count { note += " ×\(n)" }
                }
            }
            var time = e.time
            if let i = index(e.after_point) ?? index(e.point) {
                time = context[i].time
                context[i].marker = true
                F.append(&context[i].note, note)
            } else {
                context.append(ChartSample(time: time, note: note, marker: true, missing: true))
            }
            var rows: [[String]] = []
            var included = false
            var peak: (usd: Double, time: Int64)?
            var priorEdit = false
            var priorCached: Int64?
            for i in e.requests where points.indices.contains(i) {
                let p = points[i]
                if let usd = p.usd, peak.map({ usd > $0.usd }) ?? true { peak = (usd, p.time) }
                let operation = operations[i] ?? ("", false)
                var action = operation.label
                if priorEdit {
                    priorEdit = false
                    action = "Cache \(F.tokens(priorCached)) → \(F.tokens(p.cached))  \(action)"
                } else if i == e.after_point {
                    F.append(&action, "First after edit")
                }
                included = included || i == e.after_point
                if operation.edited {
                    priorEdit = true
                    priorCached = p.cached
                }
                if p.maintenance && p.kind != "soft" { F.append(&action, p.activity) }
                if action.isEmpty { action = p.kind == "soft" ? "Summary" : p.model }
                rows.append(Self.row(p, action))
            }
            if !included, let after { rows.append(Self.row(after, "First after edit · outside turn")) }
            var breakdown = ""
            if e.uncached_usd != nil {
                breakdown = "Uncached \(F.cost(e.uncached_usd)) · Cached \(F.cost(e.cached_usd)) · Output \(F.cost(e.output_usd))"
            }
            if let before = e.before, let result = e.after, before > result {
                F.append(&breakdown, "\(before - result) tokens freed")
            }
            if let peak {
                F.append(&breakdown, "Highest \(aggregate ? "record" : "request") \(String(format: "$%.4f", peak.usd)) at \(F.stamp(peak.time))")
            }
            episodes.append(AnalyticsEpisode(time: time, title: "\(F.stamp(e.time, .paddedDayClock))   \(e.kind)",
                                              summary: detail, breakdown: breakdown, rows: rows))
        }
        let times = (context + tokens).map(\.time)
        let start = times.min() ?? 0
        let full = ChartSpan(start: start, end: times.max() ?? start)
        let spend = priced == 0 ? "—" : (priced < points.count ? "≥" : "") + String(format: "$%.2f", sum)
        let charges = AnalyticsChart(costs, keys: AnalyticsPalette.usage, dollars: true, bars: true, domain: full)
        self.context = AnalyticsChart(context, keys: AnalyticsPalette.context, dollars: false, bars: false, domain: full)
        usage = [
            AnalyticsChart(tokens, keys: AnalyticsPalette.usage, dollars: false, bars: true, domain: full),
            charges,
            charges.cumulative(),
        ]
        self.episodes = episodes
        selected = max(episodes.count - 1, 0)
        self.full = full
        window = full
        let included = maintenance > 0 ? " · Maintenance (\(maintenance)): \(unpriced ? "≥" : "")\(F.cost(privateUSD))" : ""
        summary = "\(points.count) records · \(data.tools.count) context operations · \(spend) API equivalent\(included)"
        cacheRate = allInput > 0 ? String(format: "%.1f%%", 100 * allCached / allInput) : "—"
        cachePartial = partial && allInput > 0
        gaps = data.gaps
    }

    static func row(_ p: AnalyticsTimeline.Point, _ action: String) -> [String] {
        var fresh = "—", hit = "—"
        if let input = p.input, let cached = p.cached {
            fresh = AnalyticsFormat.amount(Double(max(input - cached, 0)), usd: false)
            if input > 0 { hit = String(format: "%.1f%%", 100 * Double(cached) / Double(input)) }
        }
        return [AnalyticsFormat.stamp(p.time), action, AnalyticsFormat.tokens(p.cached), fresh,
                AnalyticsFormat.tokens(p.output), hit, AnalyticsFormat.cost(p.usd)]
    }
}

enum AnalyticsResult {
    case timeline(SessionTimeline)
    case ranking(AnalyticsRanking)
}

@MainActor final class AnalyticsCache {
    struct Entry {
        let key: [String]
        let at: Date
        let result: AnalyticsResult
    }
    static let freshness: TimeInterval = 30
    static let capacity = 8
    private(set) var recent: [Entry] = []
    private var pending: [[String]: Task<AnalyticsResult, Error>] = [:]

    func entry(_ key: [String]) -> Entry? { recent.first { $0.key == key } }

    func load(_ key: [String], from bridge: SSHBridge, force: Bool) async throws -> Entry {
        if !force, let hit = entry(key), Date().timeIntervalSince(hit.at) < Self.freshness { return hit }
        let task = pending[key] ?? Task { try await Self.fetch(key, from: bridge) }
        pending[key] = task
        defer { if pending[key] == task { pending[key] = nil } }
        let result = try await task.value
        return store(key, result)
    }

    @discardableResult
    func store(_ key: [String], _ result: AnalyticsResult, at: Date = Date()) -> Entry {
        let entry = Entry(key: key, at: at, result: result)
        recent.removeAll { $0.key == key }
        recent.insert(entry, at: 0)
        if recent.count > Self.capacity { recent.removeLast(recent.count - Self.capacity) }
        return entry
    }

    nonisolated static func fetch(_ key: [String], from bridge: SSHBridge) async throws -> AnalyticsResult {
        let request: [String: Any] = ["op": "analytics", "args": key]
        if key.first == "--top" {
            let report: AnalyticsRanking = try await bridge.call(request)
            return .ranking(report)
        }
        let data: AnalyticsTimeline = try await bridge.call(request, retryStale: true)
        return .timeline(SessionTimeline(data))
    }
}
