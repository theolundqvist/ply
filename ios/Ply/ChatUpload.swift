import CoreTransferable
import UIKit
import UniformTypeIdentifiers

struct ChatUpload: Transferable {
    private static let limit = 32 * 1024 * 1024
    private static let tooLarge = Problem("Attachments must be 32 MB or smaller.")
    let name: String
    let bytes: Data

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .movie) { received in
            // The picker owns this URL only for the duration of the import.
            try ChatUpload(file: received.file)
        }
        DataRepresentation(importedContentType: .image) { data in
            try ChatUpload(photo: data)
        }
    }

    init(file: URL) throws {
        if let size = try file.resourceValues(forKeys: [.fileSizeKey]).fileSize, size > Self.limit {
            throw Self.tooLarge
        }
        name = file.lastPathComponent
        bytes = try Data(contentsOf: file, options: .mappedIfSafe)
        guard bytes.count <= Self.limit else { throw Self.tooLarge }
    }

    init(photo: Data) throws {
        guard let jpeg = UIImage(data: photo)?.jpegData(compressionQuality: 0.9) else {
            throw Problem("Cannot read photo.")
        }
        guard jpeg.count <= Self.limit else { throw Self.tooLarge }
        name = "photo.jpg"
        bytes = jpeg
    }
}
