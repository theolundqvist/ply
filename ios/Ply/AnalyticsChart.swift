import SwiftUI

private enum ChartLayout {
    static let left: CGFloat = 52
    static let top: CGFloat = 10
    static let right: CGFloat = 8
    static let axis: CGFloat = 26
}

struct AnalyticsChartView: View {
    let chart: AnalyticsChart
    let focus: Int64?
    @Binding var inspection: Int64?
    var height: CGFloat = 150

    var body: some View {
        GeometryReader { geometry in
            let width = geometry.size.width
            ZStack(alignment: .topLeading) {
                ChartPlot(chart: chart, height: height).equatable()
                ChartCursor(chart: chart, time: inspection ?? focus, height: height)
            }
            .contentShape(Rectangle())
            .onTapGesture(coordinateSpace: .local) { location in inspect(location.x, width: width) }
            .gesture(ChartScrub { x in inspect(x, width: width) })
        }
        .frame(height: ChartLayout.top + height + ChartLayout.axis)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(chart.legend.map(\.name).joined(separator: ", "))
        .accessibilityHint("Press and drag to inspect values")
    }

    private func inspect(_ x: CGFloat, width: CGFloat) {
        let plot = width - ChartLayout.left - ChartLayout.right
        guard plot > 0, let sample = chart.nearest(chart.time(at: Double((x - ChartLayout.left) / plot))) else { return }
        if inspection != sample.time { inspection = sample.time }
    }
}

// Press-and-hold before scrubbing so a quick vertical swipe still scrolls the page.
private struct ChartScrub: UIGestureRecognizerRepresentable {
    let moved: (CGFloat) -> Void

    func makeUIGestureRecognizer(context: Context) -> UILongPressGestureRecognizer {
        let press = UILongPressGestureRecognizer()
        press.minimumPressDuration = 0.18
        return press
    }

    func handleUIGestureRecognizerAction(_ recognizer: UILongPressGestureRecognizer, context: Context) {
        guard recognizer.state == .began || recognizer.state == .changed else { return }
        moved(context.converter.localLocation.x)
    }
}

private struct ChartCursor: View {
    let chart: AnalyticsChart
    let time: Int64?
    let height: CGFloat

    var body: some View {
        Canvas { context, size in
            guard let time, chart.contains(time) else { return }
            let plot = size.width - ChartLayout.left - ChartLayout.right
            let x = ChartLayout.left + CGFloat(chart.ratio(time)) * plot
            context.fill(Path(CGRect(x: x - 0.5, y: ChartLayout.top, width: 1, height: height)),
                         with: .color(Color(rgb: AnalyticsPalette.hairline)))
        }
        .allowsHitTesting(false)
    }
}

private struct ChartPlot: View, Equatable {
    let chart: AnalyticsChart
    let height: CGFloat
    @Environment(\.displayScale) private var scale

    nonisolated static func == (a: ChartPlot, b: ChartPlot) -> Bool {
        a.chart.revision == b.chart.revision && a.height == b.height
    }

    var body: some View {
        Canvas { context, size in
            let plot = max(size.width - ChartLayout.left - ChartLayout.right, 1)
            grid(&context, plot: plot)
            labels(&context, size: size, plot: plot)
            stacks(&context, plot: plot)
            dots(&context, plot: plot)
        }
        .allowsHitTesting(false)
    }

    private var baseline: CGFloat { ChartLayout.top + height }

    private func x(_ time: Int64, _ plot: CGFloat) -> CGFloat {
        ChartLayout.left + CGFloat(chart.ratio(time)) * plot
    }

    private func y(_ value: Double) -> CGFloat {
        baseline - CGFloat(min(max(value / chart.high, 0), 1)) * height
    }

    private func grid(_ context: inout GraphicsContext, plot: CGFloat) {
        let line = Color(rgb: AnalyticsPalette.grid)
        for f: CGFloat in [0, 0.5, 1] {
            context.fill(Path(CGRect(x: ChartLayout.left, y: ChartLayout.top + f * height, width: plot, height: 1 / scale)), with: .color(line))
        }
    }

    private func labels(_ context: inout GraphicsContext, size: CGSize, plot: CGFloat) {
        let font = Font.system(size: 10).monospacedDigit()
        for i in 0..<3 {
            let f = CGFloat(i) / 2
            let text = Text(AnalyticsFormat.axis(chart.high * Double(1 - f), usd: chart.dollars)).font(font).foregroundStyle(Color.dim)
            context.draw(text, at: CGPoint(x: ChartLayout.left - 6, y: ChartLayout.top + f * height), anchor: .trailing)
        }
        let span = chart.span
        let ticks = span.end == span.start ? 0 : Int(min(max((size.width - ChartLayout.left) / 118, 2), 8))
        var prior = ""
        for i in 0...ticks {
            let time = span.start + span.length * Int64(i) / Int64(max(ticks, 1))
            let label = chart.label(time)
            if label == prior { continue }
            prior = label
            let center = min(x(time, plot), size.width - 39)
            context.draw(Text(label).font(font).foregroundStyle(Color.dim), at: CGPoint(x: center, y: baseline + 6), anchor: .top)
        }
    }

    private func stacks(_ context: inout GraphicsContext, plot: CGFloat) {
        let visible = chart.range
        let pixel = 1 / scale
        let bar = max(pixel, ((min(plot / CGFloat(max(visible.count, 1)), 13) - 1) * scale).rounded() / scale)
        var layers = [Path](repeating: Path(), count: chart.keys.count)
        var ticks = Path()
        for i in visible {
            let sample = chart.samples[i]
            let next: ChartSample? = i + 1 < visible.upperBound ? chart.samples[i + 1] : nil
            let center = x(sample.time, plot)
            var (low, high) = (center, center + pixel)
            if chart.style == .running {
                high = next.map { x($0.time, plot) } ?? ChartLayout.left + plot
            } else if chart.style == .bars || visible.count == 1 {
                (low, high) = (center - bar / 2, center + bar / 2)
            } else if let next {
                high = max(x(next.time, plot), center + pixel)
            }
            var bottom = baseline
            var sum = 0.0
            for k in chart.keys.indices where sample.parts[k] > 0 {
                sum += sample.parts[k]
                let top = y(sum)
                layers[k].addRect(CGRect(x: low, y: top, width: high - low, height: bottom - top))
                bottom = top
            }
            if sample.missing && chart.style == .bars {
                let width = max(bar, 2)
                ticks.addRect(CGRect(x: center - width / 2, y: baseline - 2, width: width, height: 2))
            }
        }
        for k in layers.indices { context.fill(layers[k], with: .color(Color(rgb: chart.keys[k].rgb))) }
        context.fill(ticks, with: .color(.gold))
    }

    private func dots(_ context: inout GraphicsContext, plot: CGFloat) {
        func dot(_ sample: ChartSample, radius: CGFloat, color: Color) {
            let rect = CGRect(x: x(sample.time, plot) - radius, y: y(sample.total) - radius, width: 2 * radius, height: 2 * radius)
            context.fill(Path(ellipseIn: rect), with: .color(color))
        }
        let command = Color(rgb: AnalyticsPalette.marker)
        for i in chart.markers where chart.range.contains(i) {
            let sample = chart.samples[i]
            if sample.reset {
                let left = x(sample.time, plot)
                context.fill(Path(CGRect(x: left, y: 0, width: 2, height: baseline)), with: .color(Color(rgb: 0xc499ff)))
                if !sample.marker { continue }
            }
            dot(sample, radius: sample.marker ? 4 : 2, color: sample.marker ? .gold : command)
        }
        if chart.style != .bars, let last = chart.visible.last, !last.missing {
            dot(last, radius: 3, color: .ink)
        }
    }
}

struct AnalyticsLegend: View {
    let series: [AnalyticsSeries]

    var body: some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 86), spacing: 10, alignment: .leading)], alignment: .leading, spacing: 4) {
            ForEach(series.indices, id: \.self) { i in
                HStack(spacing: 5) {
                    RoundedRectangle(cornerRadius: 2).fill(Color(rgb: series[i].rgb)).frame(width: 8, height: 8)
                    Text(series[i].name).font(.caption).foregroundStyle(Color(rgb: 0xcacaca))
                }
            }
        }
    }
}

struct AnalyticsReadout: View {
    let time: Int64
    let context: AnalyticsChart
    let usage: AnalyticsChart
    let usageTitle: String
    let clear: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(context.label(time, detail: true)).font(.subheadline.bold())
                Spacer()
                Button("Clear inspection", systemImage: "xmark.circle.fill", action: clear)
                    .labelStyle(.iconOnly).foregroundStyle(Color.dim)
            }
            if let sample = context.nearest(time) {
                ReadoutSection(title: "Context window", chart: context, sample: sample, time: time)
            }
            if let sample = usage.nearest(time) {
                ReadoutSection(title: usageTitle, chart: usage, sample: sample, time: time)
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(Color(rgb: 0x242424))
        .overlay(alignment: .top) { Color(rgb: 0x454545).frame(height: 0.5) }
    }
}

private struct ReadoutSection: View {
    let title: String
    let chart: AnalyticsChart
    let sample: ChartSample
    let time: Int64

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(alignment: .firstTextBaseline) {
                Text(title).font(.caption.bold()).foregroundStyle(Color.dim)
                if sample.time != time {
                    Text(chart.label(sample.time, detail: true)).font(.caption2).foregroundStyle(Color.dim)
                }
                Spacer()
                Text(chart.readout(sample)).font(.subheadline.bold().monospacedDigit())
            }
            let parts = breakdown
            if !parts.characters.isEmpty {
                Text(parts).font(.caption.monospacedDigit())
            }
            if !sample.note.isEmpty {
                Text(sample.note).font(.caption).foregroundStyle(sample.marker ? Color.gold : Color.ink).lineLimit(3)
            }
            if sample.missing {
                Text("Incomplete usage").font(.caption).foregroundStyle(Color.gold)
            }
        }
    }

    private var breakdown: AttributedString {
        var text = AttributedString()
        for k in chart.keys.indices where sample.parts[k] > 0 {
            if !text.characters.isEmpty { text.append(Self.segment(" · ", .dim)) }
            text.append(Self.segment("\(chart.keys[k].name) \(chart.value(sample.parts[k]))", Color(rgb: chart.keys[k].rgb)))
        }
        return text
    }

    private static func segment(_ text: String, _ color: Color) -> AttributedString {
        var run = AttributedString(text)
        run[AttributeScopes.SwiftUIAttributes.ForegroundColorAttribute.self] = color
        return run
    }
}
