import SwiftUI

struct AnalyticsRankingView: View {
    let report: AnalyticsRanking
    @Binding var expanded: String?
    let open: (AnalyticsContributor) -> Void

    var body: some View {
        if report.sessions.isEmpty {
            Text("No recorded requests in this window.").font(.subheadline).foregroundStyle(Color.dim)
        } else {
            VStack(alignment: .leading, spacing: 12) {
                hero
                AnalyticsBreakdown(total: report.total)
                models
                Text(report.footnote).font(.caption).foregroundStyle(Color.dim)
                Color.rule.frame(height: 0.5)
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(report.sessions.indices, id: \.self) { i in
                        AnalyticsSessionRow(session: report.sessions[i], peak: report.sessions[0].total.priced_usd,
                                            expanded: $expanded, open: open)
                    }
                }
            }
        }
    }

    private var hero: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(report.total.usd).font(.system(size: 30, weight: .bold).monospacedDigit()).foregroundStyle(Color.ply)
                Text("API equivalent").font(.subheadline).foregroundStyle(Color.dim)
            }
            Text("\(report.total.calls) calls · \(report.session_count) sessions").font(.subheadline)
            Text("From subagents \(report.subagentShare)").font(.subheadline)
        }
    }

    private var models: some View {
        let top = report.topModels
        return VStack(alignment: .leading, spacing: 3) {
            Text("Top models").font(.caption).foregroundStyle(Color.dim)
            ForEach(top.indices, id: \.self) { i in
                HStack {
                    Text(top[i].name).lineLimit(1)
                    Spacer()
                    Text(top[i].usd).monospacedDigit()
                }.font(.subheadline)
            }
        }
    }
}

private struct AnalyticsBreakdown: View {
    let total: AnalyticsRanking.Total

    var body: some View {
        let lines = total.breakdown
        VStack(alignment: .leading, spacing: 2) {
            ForEach(lines.indices, id: \.self) { i in
                Text(lines[i].label).foregroundStyle(Color(rgb: lines[i].series.rgb))
            }
        }.font(.caption.monospacedDigit())
    }
}

private struct AnalyticsSessionRow: View {
    let session: AnalyticsRanking.Session
    let peak: Double
    @Binding var expanded: String?
    let open: (AnalyticsContributor) -> Void

    private var isExpanded: Bool { expanded == session.root.id }
    private var children: String {
        session.subagent_count == 0 ? "Subagents —" : "Subagents \(session.subagent_count) · \(session.subagents.usd)"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button { expanded = isExpanded ? nil : session.root.id } label: { header }.buttonStyle(.plain)
            if isExpanded { details }
        }
        .padding(.vertical, 10)
        .overlay(alignment: .bottom) { Color.rule.frame(height: 0.5) }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                    .font(.caption).foregroundStyle(Color.ply).frame(width: 14)
                Text(session.root.name).lineLimit(1)
                Spacer(minLength: 8)
                Text(session.total.usd).monospacedDigit()
            }.font(.subheadline)
            AnalyticsCostBar(total: session.total, peak: peak)
            HStack(spacing: 10) {
                Text("Root \(session.root.usage.usd)")
                Text(children)
                Spacer(minLength: 4)
                Text("\(session.total.calls) calls")
            }.font(.caption.monospacedDigit()).foregroundStyle(Color.dim).lineLimit(1)
        }
        .contentShape(Rectangle())
    }

    private var details: some View {
        VStack(alignment: .leading, spacing: 6) {
            AnalyticsBreakdown(total: session.total)
            Text("Root and \(session.top_subagents.count) of \(session.subagent_count) subagents by direct cost · Tap for full timeline")
                .font(.caption).foregroundStyle(Color.dim)
            AnalyticsColumnsHeader().padding(.leading, 42)
            contributor(session.root, label: "Root")
            ForEach(session.top_subagents.indices, id: \.self) { j in
                contributor(session.top_subagents[j], label: "#\(j + 1)")
            }
        }
        .padding(.leading, 22)
    }

    private func contributor(_ agent: AnalyticsRanking.Agent, label: String) -> some View {
        Button { open(AnalyticsContributor(id: agent.id, title: agent.name)) } label: {
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 8) {
                    Text(label).foregroundStyle(Color.dim).frame(width: 34, alignment: .leading)
                    Text(agent.name).lineLimit(1)
                    Spacer(minLength: 6)
                    Text(String(agent.id.prefix(8))).font(.caption.monospaced()).foregroundStyle(Color.dim)
                    Image(systemName: "chevron.right").font(.caption2).foregroundStyle(Color.dim)
                }.font(.subheadline)
                AnalyticsColumns(total: agent.usage).padding(.leading, 42)
            }
            .padding(.vertical, 4)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

private struct AnalyticsColumnsHeader: View {
    var body: some View {
        HStack(spacing: 6) {
            Text("Calls").foregroundStyle(Color.dim).frame(maxWidth: .infinity, alignment: .leading)
            Text("Cached").foregroundStyle(Color(rgb: AnalyticsPalette.usage[0].rgb)).frame(maxWidth: .infinity, alignment: .trailing)
            Text("Uncached").foregroundStyle(Color(rgb: AnalyticsPalette.usage[1].rgb)).frame(maxWidth: .infinity, alignment: .trailing)
            Text("Output").foregroundStyle(Color(rgb: AnalyticsPalette.usage[2].rgb)).frame(maxWidth: .infinity, alignment: .trailing)
            Text("Total").foregroundStyle(Color.dim).frame(maxWidth: .infinity, alignment: .trailing)
        }
        .font(.caption2)
        .lineLimit(1)
        .minimumScaleFactor(0.8)
    }
}

private struct AnalyticsColumns: View {
    let total: AnalyticsRanking.Total

    var body: some View {
        HStack(spacing: 6) {
            Text("\(total.calls)").foregroundStyle(Color.dim).frame(maxWidth: .infinity, alignment: .leading)
            Text(total.part(total.cached_usd)).foregroundStyle(Color(rgb: AnalyticsPalette.usage[0].rgb)).frame(maxWidth: .infinity, alignment: .trailing)
            Text(total.part(total.uncached_usd)).foregroundStyle(Color(rgb: AnalyticsPalette.usage[1].rgb)).frame(maxWidth: .infinity, alignment: .trailing)
            Text(total.part(total.output_usd)).foregroundStyle(Color(rgb: AnalyticsPalette.usage[2].rgb)).frame(maxWidth: .infinity, alignment: .trailing)
            Text(total.usd).frame(maxWidth: .infinity, alignment: .trailing)
        }
        .font(.caption.monospacedDigit())
        .lineLimit(1)
        .minimumScaleFactor(0.8)
    }
}

private struct AnalyticsCostBar: View {
    let total: AnalyticsRanking.Total
    let peak: Double

    var body: some View {
        let values = [total.cached_usd, total.uncached_usd, total.output_usd, total.unsplit_usd]
        GeometryReader { geometry in
            HStack(spacing: 0) {
                ForEach(values.indices, id: \.self) { i in
                    Color(rgb: AnalyticsPalette.usage[i].rgb)
                        .frame(width: geometry.size.width * CGFloat(peak > 0 ? min(max(values[i] / peak, 0), 1) : 0))
                }
            }
        }
        .frame(height: 4)
        .clipShape(Capsule())
    }
}
