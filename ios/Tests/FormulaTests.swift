import SwiftUI
import XCTest
@testable import Ply

final class FormulaTests: XCTestCase {
    private func formulas(_ source: String) -> [Formula] {
        MarkdownBlock.parse(source).flatMap { block -> [Formula] in
            if case .math(let formula) = block.kind { return [formula] }
            return ([block.text] + block.rows.flatMap { $0 }).flatMap { $0.runs.compactMap { $0[FormulaKey.self] } }
        }
    }

    func testFindsEveryDelimiter() {
        for (source, tex, display) in [
            ("compute:\n\n\\[\n(10,000 \\times 100)^2 = 10^{12}\n\\]\n\nnext", "(10,000 \\times 100)^2 = 10^{12}", true),
            ("\\[\nN_{\\text{rows}}^2\n+\nN_{\\text{features}}\n\\]", "N_{\\text{rows}}^2\n+\nN_{\\text{features}}", true),
            ("- so $$x_1 = 2$$ holds", "x_1 = 2", true),
            ("> \\[\n> a^2\n> \\]", "a^2", true),
            ("```math\n\\frac{a}{b}\n```", "\\frac{a}{b}", true),
            ("\\[x^2\\].", "x^2.", true),
            ("where \\(d\\) is", "d", false),
            ("where $d_k$, the", "d_k", false),
            ("# Title $x^2$", "x^2", false),
            ("`a|b` then\n\n| a |\n|-|\n| \\(|x|\\) |", "|x|", false),
        ] {
            let found = formulas(source)
            XCTAssertEqual(found.map(\.tex), [tex], source)
            XCTAssertEqual(found.map(\.display), [display], source)
        }
        XCTAssertEqual(formulas("\\(x\\)\\(x\\)").count, 2)
        XCTAssertEqual(formulas("so \\(\(String(repeating: "x + ", count: 30))x\\)").map(\.display), [true])
    }

    func testLeavesOtherTextAlone() {
        for source in [
            "`\\(x\\)` and `$x$`", "```\n\\[\nx^2\n\\]\n```", "- ```\n  $x$\n  ```", "text\n\n    $x$\n", "costs $5 and $10",
            "from $5 to 10$", "$5-$10 or $3/$4", "$HOME/$PATH and $A, $B", "\\[WIP\\] title", "- \\[x\\] done",
            "\\(see note\\)", "\\[ x^2", "\\(x\n\ny\\)", "[a](https://example.org/$x$)", "\\(\\frac{1\\)", "\\\\(x\\\\)", "\\", "$",
        ] {
            XCTAssertEqual(formulas(source).map(\.tex), [], source)
        }
        XCTAssertEqual(MarkdownBlock.parse("text \\(x\\)\n\n    $x$").last.map { String($0.text.characters).trimmingCharacters(in: .newlines) }, "$x$")
    }

    func testDisplayedFormulaSplitsItsParagraph() {
        let blocks = MarkdownBlock.parse("1. before\n   \\[\n   x^2\n   \\]\n   after")
        XCTAssertEqual(blocks.map(\.marker), ["1.", nil, nil])
        XCTAssertEqual(blocks.map(\.depth), [1, 1, 1])
        XCTAssertEqual([blocks.first, blocks.last].map { $0.map { String($0.text.characters) } }, ["before", "after"])
    }

    func testFormulaThatCrashedIsSkippedAfterRelaunch() throws {
        let directory = URL.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        XCTAssertEqual(FormulaCrashGuard(directory).run("bad") { 1 }, 1)
        XCTAssertEqual(FormulaCrashGuard(directory).run("bad") { 1 }, 1)
        try Data("bad".utf8).write(to: directory.appending(path: "formula-pending"))
        for _ in 0..<2 {
            let relaunched = FormulaCrashGuard(directory)
            XCTAssertNil(relaunched.run("bad") { 1 })
            XCTAssertEqual(relaunched.run("good") { 1 }, 1)
        }
    }

    @MainActor func testRendersMessage() throws {
        let source = """
        ## Heading with $E = mc^2$

        Inline \\(d_k\\), $\\sqrt{x^2 + y^2}$, \\(\\frac{a}{b}\\) and $\\sum_{i=1}^{n} x_i$ wrap with **bold $\\alpha$** words around them. Prices like $5 and $10 stay.

        \\[
        \\text{Attention}(Q,K,V) = \\text{softmax}\\left(\\frac{QK^\\top}{\\sqrt{d_k}}\\right)V
        \\]

        - Cost \\(O(n \\log n)\\):
          \\[
          f(x) = \\begin{cases} x^2 & x \\ge 0 \\\\ -x & \\text{annars, på svenska} \\end{cases}
          \\]

        > Quoted $\\hat{y}$ and $\\color{red}{x}$

        | Name | Formula |
        |---|---|
        | Norm | \\(\\|x\\|_2\\) |
        """
        let controller = UIHostingController(rootView: RichText(source: source).padding().frame(width: 390).background(Color.black))
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 390, height: 800)
        window.rootViewController = controller
        window.makeKeyAndVisible()
        window.layoutIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.5))
        defer { window.isHidden = true }
        var drawn = false
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            drawn = window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        XCTAssertTrue(drawn)
        XCTAssertGreaterThan(controller.sizeThatFits(in: CGSize(width: 390, height: CGFloat.infinity)).height, 400)
        let attachment = XCTAttachment(image: image)
        attachment.name = "formulas"
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}
