import SwiftUI
import UIKit
import XCTest
@testable import Ply

final class ChatLayoutTests: XCTestCase {
    @MainActor func testFollowingUsesTheUnobscuredBottom() {
        for inset: CGFloat in [115, 228, 422] {
            func geometry(remaining: CGFloat) -> ScrollGeometry {
                ScrollGeometry(contentOffset: CGPoint(x: 0, y: 1800 + inset - 800 - remaining),
                               contentSize: CGSize(width: 390, height: 1800),
                               contentInsets: EdgeInsets(top: 0, leading: 0, bottom: inset, trailing: 0),
                               containerSize: CGSize(width: 390, height: 800))
            }
            XCTAssertTrue(Chat.isNearLatest(geometry(remaining: 0)))
            XCTAssertTrue(Chat.isNearLatest(geometry(remaining: -20)))
            XCTAssertFalse(Chat.isNearLatest(geometry(remaining: 80)))
        }
    }

    #if targetEnvironment(simulator)
    @MainActor func testTranscriptExtendsUnderComposerButLeavesRoomAtBottom() async throws {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        let session = try JSONDecoder().decode(Session.self, from: Data(
            #"{"id":"layout-test","title":"Chat","cwd":"/tmp","state":"idle","updated":0}"#.utf8))
        let workspace = Workspace()
        // Leave the route inactive so the actual Chat view lays out without SSH.
        let host = UIHostingController(rootView: Chat(session: session).environment(workspace))
        window.rootViewController = host
        window.isHidden = false
        defer { window.isHidden = true }
        func scrollViews(_ view: UIView) -> [UIScrollView] {
            [view as? UIScrollView].compactMap { $0 } + view.subviews.flatMap { scrollViews($0) }
        }
        for _ in 0..<30 {
            window.layoutIfNeeded()
            if let scroll = scrollViews(host.view).max(by: { $0.bounds.height < $1.bounds.height }),
               scroll.bounds.height > 200 {
                let bottom = scroll.convert(scroll.bounds, to: window).maxY
                let safeBottom = window.safeAreaLayoutGuide.layoutFrame.maxY
                if bottom >= safeBottom - 1, bottom - scroll.adjustedContentInset.bottom < safeBottom - 80 { return }
            }
            try await Task.sleep(for: .milliseconds(30))
        }
        XCTFail("Transcript should extend to the bottom, with the composer in its scroll inset")
    }
    #endif
}
