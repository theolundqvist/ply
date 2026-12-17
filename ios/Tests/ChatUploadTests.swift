import UIKit
import XCTest
@testable import Ply

final class ChatUploadTests: XCTestCase {
    func testPhotoBecomesJPEG() throws {
        let png = UIGraphicsImageRenderer(size: CGSize(width: 4, height: 4)).pngData { context in
            context.fill(CGRect(x: 0, y: 0, width: 4, height: 4))
        }
        let upload = try ChatUpload(photo: png)
        XCTAssertEqual(upload.name, "photo.jpg")
        XCTAssertTrue(upload.bytes.starts(with: [0xff, 0xd8]))
        XCTAssertNotNil(UIImage(data: upload.bytes))
        XCTAssertThrowsError(try ChatUpload(photo: Data()))
    }

    func testMovieSurvivesPickerFileRemovalWithoutImageConversion() throws {
        for ext in ["MOV", "mp4"] {
            let url = URL.temporaryDirectory.appending(component: "\(UUID()).\(ext)")
            let bytes = Data(repeating: 42, count: 512 * 1024)
            try bytes.write(to: url)
            let upload = try ChatUpload(file: url)
            try FileManager.default.removeItem(at: url)
            XCTAssertEqual(upload.name, url.lastPathComponent)
            XCTAssertEqual(upload.bytes, bytes)
        }
    }

    func testRejectsOversizeMovie() throws {
        let url = URL.temporaryDirectory.appending(component: "\(UUID()).mov")
        try Data().write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        let file = try FileHandle(forWritingTo: url)
        try file.truncate(atOffset: 32 * 1024 * 1024 + 1)
        try file.close()
        XCTAssertThrowsError(try ChatUpload(file: url)) { error in
            XCTAssertTrue(error.localizedDescription.contains("32 MB"))
        }
    }
}
