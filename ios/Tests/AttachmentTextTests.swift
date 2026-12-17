import SwiftUI
import XCTest
@testable import Ply

final class AttachmentTextTests: XCTestCase {
    private let photo = FileRef(path: "/a", source: nil, name: "photo.JPG", mime: "image/jpeg")
    private let file = FileRef(path: "/b", source: nil, name: "clip.mov", mime: "video/quicktime")

    func testInsertInTextOrderPersistAndSend() throws {
        let suite = UUID().uuidString
        let store = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { store.removePersistentDomain(forName: suite) }
        func draft() -> ChatDraft {
            ChatDraft(server: Server(), agent: "test", pane: nil, cwd: "/", project: nil, store: store)
        }
        let original = draft()
        original.input = "Check 👋 this"
        original.attach(file)
        XCTAssertEqual(original.input, "Check 👋 this File\u{a0}#1 ")
        original.selection = TextSelection(insertionPoint: try XCTUnwrap(original.input.range(of: "this")).lowerBound)
        original.prepareAttachment()
        original.selection = nil // The system picker took focus.
        original.attach(photo)
        let restored = draft()
        XCTAssertEqual(restored.input, "Check 👋 📷\u{a0}#1 this File\u{a0}#2 ")
        XCTAssertEqual(restored.files, [photo, file])
        restored.input = "Also: " + restored.input
        let delivery = try draft().begin(model: "astra", effort: "high", steer: false)
        XCTAssertEqual(delivery.attachments, [photo, file])
        XCTAssertEqual(delivery.text, restored.input)
        let retry = draft()
        retry.input = "Follow up"
        retry.clearPending(delivered: false)
        retry.remove(photo)
        XCTAssertEqual(retry.input, "Also: Check 👋 this File\u{a0}#1 \nFollow up")
        XCTAssertEqual(draft().files, [file])
    }

    func testTypingDuringUploadAndRemovingDoesNotRewriteLiteralTag() throws {
        let suite = UUID().uuidString
        let store = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { store.removePersistentDomain(forName: suite) }
        let draft = ChatDraft(server: Server(), agent: "a", pane: nil, cwd: "/", project: nil, store: store)
        draft.input = "📷\u{a0}#1"
        draft.selection = TextSelection(range: draft.input.startIndex..<draft.input.endIndex)
        draft.prepareAttachment()
        draft.input += " is a literal."
        draft.attach(photo)
        XCTAssertEqual(draft.input, "📷\u{a0}#1 is a literal. 📷\u{a0}#1 ")
        draft.remove(photo)
        XCTAssertEqual(draft.input, "📷\u{a0}#1 is a literal. ")
        XCTAssertTrue(draft.files.isEmpty)
    }

    func testDeletingFirstOfTwoPhotosAndBackspacingThroughSecond() {
        let second = FileRef(path: "/c", source: nil, name: "photo.jpg", mime: "image/jpeg")
        var edit = AttachmentText(text: "", files: [], starts: [:])
        let end = edit.replace(NSRange(location: 0, length: 0), with: "", adding: photo)
        edit.replace(NSRange(location: end, length: 0), with: "", adding: second)
        edit.edit("📷\u{a0}#2 ")
        XCTAssertEqual(edit.files, [second])
        XCTAssertEqual(edit.text, "📷\u{a0}#1 ")
        edit.edit("📷\u{a0}#1")
        edit.edit("📷\u{a0}#")
        XCTAssertTrue(edit.files.isEmpty)
        XCTAssertTrue(edit.text.isEmpty)
    }

    func testRemovalAcrossDigitBoundaryAndOlderDraft() {
        var edit = AttachmentText(text: "", files: [file], starts: [:])
        for i in 1...10 {
            let item = FileRef(path: "/\(i)", source: nil, name: "x.pdf", mime: nil)
            edit.replace(NSRange(location: edit.text.utf16.count, length: 0), with: "", adding: item)
        }
        edit.remove(file)
        XCTAssertTrue(edit.text.hasSuffix("File\u{a0}#9 File\u{a0}#10 "))
        edit.remove(edit.files[8])
        XCTAssertTrue(edit.text.hasSuffix("File\u{a0}#8 File\u{a0}#9 "))
        XCTAssertEqual(edit.files.last?.path, "/10")
    }
}
