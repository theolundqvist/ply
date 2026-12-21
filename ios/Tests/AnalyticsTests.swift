import XCTest
@testable import Ply

final class AnalyticsTests: XCTestCase {
    private let t0: Int64 = 1_700_000_000_000
    private let model = "openai-codex/gpt-6.3-astra"

    private func timeline() throws -> SessionTimeline {
        let json = """
        {"points":[
          {"seq":10,"time":\(t0),"kind":"inference","model":"\(model)","capacity":400000,
           "context":{"system":1000,"user":500,"assistant":0,"calls":0,"outputs":0,"total_only":0},
           "input":1500,"cached":1000,"written":0,"output":200,"usd":0.01,"uncached_usd":0.004,"cached_usd":0.001,"output_usd":0.005},
          {"seq":12,"time":\(t0 + 60_000),"kind":"inference","model":"\(model)","capacity":400000,
           "context":{"system":1000,"user":600,"assistant":900,"calls":200,"outputs":300,"total_only":0},
           "input":3000,"cached":2500,"written":100,"output":100,"usd":0.02,"uncached_usd":0.01,"cached_usd":0.005,"output_usd":0.005},
          {"seq":20,"time":\(t0 + 120_000),"kind":"soft","model":"\(model)","capacity":null,"context":null,
           "input":3000,"cached":500,"written":null,"output":400,"usd":null,"uncached_usd":null,"cached_usd":null,"output_usd":null},
          {"seq":25,"time":\(t0 + 180_000),"kind":"inference","model":"\(model)","capacity":null,
           "context":{"system":800,"user":200,"assistant":100,"calls":50,"outputs":50,"total_only":0},
           "input":1200,"cached":null,"written":null,"output":50,"usd":0.03,"uncached_usd":null,"cached_usd":null,"output_usd":null}],
         "tools":[
          {"seq":13,"time":\(t0 + 70_000),"point":1,"op":"drop","count":3},
          {"seq":30,"time":\(t0 + 400_000),"point":null,"op":"meter","count":null}],
         "compactions":[
          {"seq":11,"time":\(t0 + 30_000),"point":0,"kind":"selective","before":1500,"after":3000,"after_point":1,
           "edits":1,"calls":2,"requests":[0,1],"input":4500,"cached":3500,"written":100,"output":300,
           "usd":0.03,"uncached_usd":0.014,"cached_usd":0.006,"output_usd":0.01},
          {"seq":15,"time":\(t0 + 90_000),"point":1,"kind":"soft","before":3000,"after":1200,"after_point":3,
           "edits":1,"calls":2,"requests":[1,2],"input":6000,"cached":3000,"written":null,"output":500,
           "usd":null,"uncached_usd":null,"cached_usd":null,"output_usd":null}],
         "gaps":["Some requests have no recorded cost or known price."]}
        """
        return SessionTimeline(try JSONDecoder().decode(AnalyticsTimeline.self, from: Data(json.utf8)))
    }

    private func usage(calls: Int, unpriced: Int = 0, incomplete: Int = 0, usd: Double,
                       split: [Double] = [0, 0, 0, 0], tokens: [Int64] = [0, 0, 0]) -> String {
        """
        "calls":\(calls),"unpriced":\(unpriced),"incomplete_tokens":\(incomplete),\
        "cached":\(tokens[0]),"uncached":\(tokens[1]),"output":\(tokens[2]),"priced_usd":\(usd),\
        "cached_usd":\(split[0]),"uncached_usd":\(split[1]),"output_usd":\(split[2]),"unsplit_usd":\(split[3])
        """
    }

    func testPrivateTurnsCountTowardSpendWithoutMovingTheContextWindow() throws {
        let json = """
        {"points":[
          {"time":1,"kind":"turn","aggregate":true,"model":"neon","input":1243455,"usd":0.2,
           "context":{"system":0,"user":0,"assistant":0,"calls":0,"outputs":0,"total_only":311603}},
          {"time":2,"kind":"idle","aggregate":true,"model":"neon","input":134482,"usd":0.41},
          {"time":3,"kind":"turn","aggregate":true,"model":"neon","input":600000,"usd":0.12,
           "context":{"system":0,"user":0,"assistant":0,"calls":0,"outputs":0,"total_only":153082}}],
         "resets":[{"time":3,"after_point":2}],"tools":[],"compactions":[],"gaps":[]}
        """
        let t = SessionTimeline(try JSONDecoder().decode(AnalyticsTimeline.self, from: Data(json.utf8)))
        XCTAssertEqual(t.usageTitle, "Per turn")
        XCTAssertEqual(t.context.samples.map(\.total), [311603, 153082])
        XCTAssertTrue(t.context.samples[1].reset)
        XCTAssertTrue(t.episodes.isEmpty)
        XCTAssertTrue(t.summary.contains("$0.73"))
        XCTAssertTrue(t.summary.contains("Maintenance (1): $0.4100"))
    }

    func testSessionTimelineMatchesDesktopSummaryAndCacheRate() throws {
        XCTAssertTrue(SessionTimeline(AnalyticsTimeline(points: [], tools: [], compactions: [], gaps: [])).isEmpty)
        let t = try timeline()
        XCTAssertFalse(t.isEmpty)
        XCTAssertEqual(t.cacheRate, "53.3%")
        XCTAssertTrue(t.cachePartial)
        XCTAssertTrue(t.summary.hasPrefix("4 records · 2 context operations · ≥$0.06 API equivalent"))
        XCTAssertEqual(t.gaps, ["Some requests have no recorded cost or known price."])
        XCTAssertEqual(t.full, ChartSpan(start: t0, end: t0 + 400_000))
        XCTAssertEqual(t.context.legend.map(\.name), ["System", "User", "Assistant", "Calls", "Outputs"])
        XCTAssertEqual(t.context.latest, 1200)
        XCTAssertEqual(t.context.markers.map { t.context.samples[$0].time }, [t0 + 60_000, t0 + 180_000, t0 + 400_000])
        XCTAssertTrue(t.context.samples[1].note.hasPrefix("context drop ×3 · selective · 1.5k → 3.0k (+100.0%)"))
        XCTAssertEqual(t.usage[0].legend.map(\.name), ["Cached", "Uncached", "Output", "Unsplit", "Private maintenance"])
        XCTAssertEqual(t.usage[0].samples[1].note, "\(model) · $0.0200 · 83.3% cached · 100 written")
        XCTAssertTrue(t.usage[0].samples[2].note.contains("soft · 16.7% cached"))
        XCTAssertEqual(t.usage[0].samples[2].parts[4], 3400)
        XCTAssertTrue(t.usage[0].samples[3].missing)
        XCTAssertEqual(t.usage[1].samples[3].parts, [0, 0, 0, 0.03, 0, 0])
    }

    func testCompactionEpisodesLabelCacheDeltasAndFirstRequestAfterEdit() throws {
        let t = try timeline()
        XCTAssertEqual(t.episodes.count, 2)
        XCTAssertEqual(t.selected, 1)
        XCTAssertEqual(t.focus, t0 + 180_000)

        let selective = t.episodes[0]
        XCTAssertEqual(selective.time, t0 + 60_000)
        XCTAssertEqual(selective.title, "\(AnalyticsFormat.stamp(t0 + 30_000, .paddedDayClock))   selective")
        XCTAssertEqual(selective.summary, "1.5k → 3.0k (+100.0%) · 2 requests · Turn $0.0300 · Next $0.0200")
        XCTAssertEqual(selective.breakdown, "Uncached $0.0140 · Cached $0.0060 · Output $0.0100 · Highest request $0.0200 at \(AnalyticsFormat.stamp(t0 + 60_000))")
        XCTAssertEqual(selective.rows.map { $0[1] }, [model, "context drop ×3 · First after edit"])

        let soft = t.episodes[1]
        XCTAssertEqual(soft.summary, "3.0k → 1.2k (-60.0%) · 2 requests · Turn — · Next $0.0300")
        XCTAssertEqual(soft.breakdown, "1800 tokens freed · Highest request $0.0200 at \(AnalyticsFormat.stamp(t0 + 60_000))")
        XCTAssertEqual(soft.rows.map { $0[1] }, ["context drop ×3", "Cache 2.5k → 500  ", "First after edit · outside turn"])
        XCTAssertEqual(soft.rows[0], [AnalyticsFormat.stamp(t0 + 60_000), "context drop ×3", "2.5k", "500", "100", "83.3%", "$0.0200"])
        XCTAssertEqual(soft.rows[2].dropFirst(2), ["—", "—", "50", "—", "$0.0300"])
    }

    func testNearestPointSnapsToClosestVisibleSampleAndCumulativeOnlyLooksBack() throws {
        var t = try timeline()
        XCTAssertEqual(t.usage[0].nearest(t0 + 100_000)?.time, t0 + 120_000)
        XCTAssertEqual(t.context.nearest(t0 + 100_000)?.time, t0 + 60_000)
        XCTAssertEqual(t.usage[2].nearest(t0 + 179_999)?.time, t0 + 120_000)
        let last = try XCTUnwrap(t.usage[2].nearest(t0 + 400_000))
        XCTAssertEqual(last.total, 0.06, accuracy: 1e-12)
        XCTAssertTrue(last.missing)
        XCTAssertEqual(t.usage[2].readout(last), "≥$0.06")

        XCTAssertTrue(t.zoom(ChartSpan(start: t0 + 100_000, end: t0 + 200_000)))
        let prior = try XCTUnwrap(t.usage[2].nearest(t0 + 100_000))
        XCTAssertEqual(prior.time, t0 + 60_000)
        XCTAssertEqual(prior.total, 0.03, accuracy: 1e-12)
        XCTAssertEqual(t.usage[1].nearest(t0 + 100_000)?.time, t0 + 120_000)
        XCTAssertFalse(t.zoom(ChartSpan(start: t0 + 190_000, end: t0 + 195_000)))
    }

    func testCumulativeKeepsPriorChargesInZoomAndNeverUsesFutureCosts() {
        func sample(_ time: Int64, _ parts: [Double], _ missing: Bool) -> ChartSample {
            ChartSample(time: time, parts: parts, missing: missing)
        }
        var chart = AnalyticsChart([
            sample(40, [0, 0, 4, 0, 0, 0], false),
            sample(10, [1, 0, 0, 0, 0, 0], false),
            sample(20, [0, 2, 0, 0, 0, 0], false),
            sample(20, [0, 0, 0, 8, 0, 0], false),
            sample(30, [0, 0, 0, 0, 0, 0], true),
        ], keys: AnalyticsPalette.usage, dollars: true, bars: true).cumulative()
        XCTAssertEqual(chart.nearest(19)?.total, 1)
        XCTAssertEqual(chart.nearest(20)?.total, 11)
        chart.zoom(ChartSpan(start: 25, end: 40))
        let prior = chart.nearest(25)
        XCTAssertEqual(prior?.parts, [1, 2, 0, 8, 0, 0])
        XCTAssertEqual(prior?.missing, false)
        let last = chart.nearest(40)
        XCTAssertEqual(last?.parts, [1, 2, 4, 8, 0, 0])
        XCTAssertEqual(last?.missing, true)
        XCTAssertEqual(chart.high, 15)
    }

    func testZoomControlsAndRefreshKeepModeWindowAndSelectedCompaction() throws {
        var t = try timeline()
        XCTAssertNil(t.last(1))
        XCTAssertTrue(t.canZoomIn)
        t.zoomIn(around: t0 + 60_000)
        XCTAssertEqual(t.window, ChartSpan(start: t0, end: t0 + 200_000))
        XCTAssertEqual(t.selected, 1)
        t.pan(1)
        XCTAssertEqual(t.window, ChartSpan(start: t0 + 100_000, end: t0 + 300_000))
        t.pan(-1)
        XCTAssertEqual(t.window, ChartSpan(start: t0, end: t0 + 200_000))
        t.zoom(ChartSpan(start: t0, end: t0 + 90_000))
        XCTAssertEqual(t.selected, 0)
        t.mode = 2

        var refreshed = try timeline()
        refreshed.keep(t)
        XCTAssertEqual(refreshed.mode, 2)
        XCTAssertEqual(refreshed.window, ChartSpan(start: t0, end: t0 + 90_000))
        XCTAssertEqual(refreshed.usage[2].span, refreshed.window)
        XCTAssertEqual(refreshed.selected, 0)

        var reset = try timeline()
        t.zoom(t.full)
        reset.keep(t)
        XCTAssertFalse(reset.zoomed)
    }

    func testRankingDecodesLargeCountsAndFormatsLikeTheDesktop() throws {
        let json = """
        {"since":1,"until":2,"provider":"all","window":"7d","session_count":3,
         "total":{\(usage(calls: 5, unpriced: 1, incomplete: 2, usd: 12.5, split: [2.5, 6, 3, 1], tokens: [5_000_000_000, 3_000_000_000, 2_500_000]))},
         "subagents":{\(usage(calls: 2, usd: 5))},
         "models":{"openai-codex/gpt-6.3-astra":{\(usage(calls: 3, usd: 10))},"anthropic/opus":{\(usage(calls: 2, unpriced: 1, usd: 2.5))}},
         "sessions":[{"root":{"id":"root1234abcd","title":"  ",\(usage(calls: 3, usd: 7.5))},
                      "total":{\(usage(calls: 5, usd: 12.5, split: [2.5, 6, 3, 1]))},
                      "subagents":{\(usage(calls: 2, usd: 5))},
                      "subagent_count":1,
                      "top_subagents":[{"id":"child987","title":"Child task",\(usage(calls: 2, unpriced: 2, usd: 0))}]}]}
        """
        let report = try JSONDecoder().decode(AnalyticsRanking.self, from: Data(json.utf8))
        XCTAssertEqual(report.total.cached, 5_000_000_000)
        XCTAssertEqual(report.total.usd, "≥$12.50")
        XCTAssertEqual(report.total.breakdown.map(\.label), [
            "Cached $2.50 · 5.00B tokens", "Uncached $6.00 · 3.00B tokens", "Output $3.00 · 2.50M tokens", "Unsplit $1.00",
        ])
        XCTAssertEqual(report.subagentShare, "$5.00 (40%)")
        XCTAssertEqual(report.topModels.map(\.name), ["gpt-6.3-astra", "opus"])
        XCTAssertEqual(report.topModels.map(\.usd), ["$10.00", "≥$2.50"])
        XCTAssertEqual(report.footnote, "Top 1 by cost, including nested subagents · Not a quota reading · 1 unpriced · 2 missing token counts")
        let session = try XCTUnwrap(report.sessions.first)
        XCTAssertEqual(session.root.name, "root1234abcd")
        XCTAssertEqual(session.root.usage.usd, "$7.50")
        XCTAssertEqual(session.top_subagents.first?.name, "Child task")
        XCTAssertEqual(session.top_subagents.first?.usage.usd, "—")
        XCTAssertEqual(session.total.part(0), "—")
        XCTAssertEqual(report.subagents.part(0), "$0.00")
    }
}
