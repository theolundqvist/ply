import XCTest
@testable import Ply

final class PullRequestLinkTests: XCTestCase {
    func testNativeLinksDoNotRequireInbox() throws {
        for raw in ["prcockpit://pr/org/app/42?comment=7", "prcockpit://github.com/org/app/pull/42/files", "pr://org/app/42",
                    "prcockpit://https://github.com/org/app/pull/42/checks"] {
            XCTAssertEqual(PullRequestLink.key(from: try XCTUnwrap(URL(string: raw))), "org/app#42")
        }
    }

    func testOnlyInstalledCockpitTakesGitHubPulls() throws {
        let url = try XCTUnwrap(URL(string: "https://GitHub.com/org/app/pull/42/files?x=1#discussion_r123"))
        XCTAssertNil(PullRequestLink.key(from: url))
        XCTAssertNil(PullRequestLink.key(from: url, allowGitHub: false))
        XCTAssertEqual(PullRequestLink.key(from: url, allowGitHub: true), "org/app#42")
        for raw in ["https://github.com/org/app/issues/42", "https://github.com.example/org/app/pull/42",
                    "https://user@github.com/org/app/pull/42", "https://github.com:8080/org/app/pull/42",
                    "https://github.com/org//app/pull/42", "https://github.com/org/app/pull/42.patch",
                    "prcockpit://pr/org/app/0", "prcockpit://pr/org/../42", "prcockpit://pr/org/app/42/more"] {
            XCTAssertNil(PullRequestLink.key(from: try XCTUnwrap(URL(string: raw)), allowGitHub: true), raw)
        }
    }

    func testChatPreservesBareAndLabeledTargets() throws {
        let native = "prcockpit://pr/org/app/42"
        let github = "https://github.com/org/app/pull/43"
        let source = "👋 (\(native)), \(github) and [PR](\(native))."
        let block = try XCTUnwrap(MarkdownBlock.parse(source).first)
        let links = block.text.runs.filter { $0.link != nil }
        XCTAssertEqual(links.compactMap { $0.link?.absoluteString }, [native, github, native])
        XCTAssertEqual(links.map { String(block.text[$0.range].characters) }, [native, github, "PR"])
    }

    func testLinkLabelDoesNotOverrideExplicitDestination() throws {
        let block = try XCTUnwrap(MarkdownBlock.parse("[prcockpit://pr/org/app/1](https://example.org)").first)
        XCTAssertEqual(block.text.runs.compactMap { $0.link?.absoluteString }, ["https://example.org"])
        XCTAssertTrue(PullRequestLink.bare(in: "notprcockpit://pr/org/app/1 prcockpit://pr/org/app/0").isEmpty)
    }

    func testLocalhostLinksOpenPreviewsAndLookalikesDoNot() throws {
        let source = "Open http://localhost:5173/a?b=1#c, `http://127.0.0.1:80` or http://[::1]:3000/x."
        let block = try XCTUnwrap(MarkdownBlock.parse(source).first)
        let links = block.text.runs.compactMap(\.link)
        XCTAssertEqual(links.map(\.absoluteString), ["http://localhost:5173/a?b=1#c", "http://127.0.0.1:80", "http://[::1]:3000/x"])
        XCTAssertEqual(links.compactMap(PreviewLink.target).map(\.absoluteString),
                       ["http://localhost:5173/a?b=1#c", "http://127.0.0.1:80", "http://localhost:3000/x"])
        XCTAssertTrue(PullRequestLink.bare(in: "http://localhost.evil.com http://localhost-x/").isEmpty)
        XCTAssertNil(PreviewLink.target(try XCTUnwrap(URL(string: "http://localhost@evil.com/"))))
    }
}
