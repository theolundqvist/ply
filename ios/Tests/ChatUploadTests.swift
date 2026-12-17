import UIKit
import XCTest
@testable import Ply

final class ChatUploadTests: XCTestCase {
    func testPhotoBecomesJPEG() async throws {
        let png = UIGraphicsImageRenderer(size: CGSize(width: 4, height: 4)).pngData { context in
            context.fill(CGRect(x: 0, y: 0, width: 4, height: 4))
        }
        let upload = try ChatUpload(photo: png)
        XCTAssertEqual(upload.name, "photo.jpg")
        let ref = try await upload.send(exchange: { request in
            let bytes = try XCTUnwrap(Data(base64Encoded: request["base64"] as? String ?? ""))
            XCTAssertTrue(bytes.starts(with: [0xff, 0xd8]))
            XCTAssertNotNil(UIImage(data: bytes))
            return .init(token: nil, path: "/photo.jpg", name: nil, mime: "image/jpeg", offset: nil)
        }, progress: { _ in XCTFail("Expected a single chunk") })
        // The thumbnail and full-size preview should work without fetching the
        // same JPEG back over SSH or adding image bytes to persisted drafts.
        let bridge = SSHBridge(server: Server()) { _ in throw Problem("Offline") }
        bridge.rememberPhoto(upload, as: ref)
        XCTAssertNil(ref.data)
        let image = try await bridge.mediaBytes(ref, limitMB: 32)
        XCTAssertEqual(image, upload.photoJPEG)
        let preview = try await bridge.download(ref)
        defer { try? FileManager.default.removeItem(at: preview.deletingLastPathComponent()) }
        XCTAssertEqual(try Data(contentsOf: preview), image)
        XCTAssertEqual(preview.lastPathComponent, "photo.jpg")
        XCTAssertThrowsError(try ChatUpload(photo: Data()))
    }

    @MainActor func testMovieSurvivesPickerFileRemovalAndReportsOnlyConfirmedChunks() async throws {
        let chunk = ChatUpload.chunkSize
        let url = URL.temporaryDirectory.appending(component: "\(UUID()).MOV")
        let bytes = Data(repeating: 42, count: chunk) + Data(repeating: 7, count: chunk + 5)
        try bytes.write(to: url)
        let upload = try ChatUpload(file: url)
        try FileManager.default.removeItem(at: url)
        XCTAssertEqual(upload.name, url.lastPathComponent)
        var progress: [Int] = []
        let result = try await upload.send(exchange: { request in
            let start = try XCTUnwrap(request["offset"] as? Int)
            let end = min(start + chunk, bytes.count)
            XCTAssertEqual(request["token"] as? String, start == 0 ? nil : "token")
            XCTAssertEqual(request["base64"] as? String, bytes[start..<end].base64EncodedString())
            XCTAssertEqual(request["final"] as? Bool, end == bytes.count)
            if end == bytes.count {
                return .init(token: nil, path: "/movie.MOV", name: upload.name, mime: "video/quicktime", offset: nil)
            }
            return .init(token: "token", path: nil, name: nil, mime: nil, offset: end)
        }, progress: { progress.append($0) })
        XCTAssertEqual(progress, [chunk, 2 * chunk])
        XCTAssertEqual(result.path, "/movie.MOV")
        XCTAssertEqual(result.label, upload.name)
    }

    func testCancelDiscardsTokenWithoutSendingAnotherChunk() async throws {
        let upload = try movie(size: 47_000_000)
        let discarded = expectation(description: "Discard partial upload")
        let task = Task {
            try await upload.send(exchange: { request in
                if request["cancel"] as? Bool == true {
                    XCTAssertFalse(Task.isCancelled)
                    XCTAssertEqual(request["token"] as? String, "partial")
                    discarded.fulfill()
                } else {
                    XCTAssertEqual(request["offset"] as? Int, 0)
                    withUnsafeCurrentTask { $0?.cancel() }
                }
                return .init(token: "partial", path: nil, name: nil, mime: nil, offset: ChatUpload.chunkSize)
            }, progress: { _ in XCTFail("Cancelled transfer should not update the composer") })
        }
        do { _ = try await task.value; XCTFail("Expected cancellation") } catch is CancellationError {}
        await fulfillment(of: [discarded], timeout: 1)
    }

    func testRejectsOversizeMovieBeforeTransfer() throws {
        let limit: UInt64 = 128 * 1024 * 1024
        XCTAssertEqual(try movie(size: limit).size, Int(limit))
        XCTAssertThrowsError(try movie(size: limit + 1)) { error in
            XCTAssertTrue(error.localizedDescription.contains("128 MB"))
        }
    }

    private func movie(size: UInt64) throws -> ChatUpload {
        let url = URL.temporaryDirectory.appending(component: "\(UUID()).mp4")
        try Data().write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        let file = try FileHandle(forWritingTo: url)
        try file.truncate(atOffset: size)
        try file.close()
        return try ChatUpload(file: url)
    }
}
