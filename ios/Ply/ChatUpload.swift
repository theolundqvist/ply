import CoreTransferable
import UIKit
import UniformTypeIdentifiers

struct ChatUpload: Transferable {
    static let limitMB = 128
    static let chunkSize = 768 * 1024
    private static let tooLarge = Problem("Attachments must be \(limitMB) MB or smaller.")
    let name: String
    let size: Int
    let photoJPEG: Data?
    private let read: @Sendable (Range<Int>) throws -> Data

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .movie) { received in
            try ChatUpload(file: received.file)
        }
        DataRepresentation(importedContentType: .image) { data in
            try ChatUpload(photo: data)
        }
    }

    init(file: URL) throws {
        // Photos removes its temporary URL after import. Keep the open descriptor,
        // not an in-memory copy of the movie, through the last acknowledged chunk.
        let handle = try FileHandle(forReadingFrom: file)
        let length = try handle.seekToEnd()
        guard length <= Self.limitMB * 1024 * 1024 else { throw Self.tooLarge }
        photoJPEG = nil
        name = file.lastPathComponent
        size = Int(length)
        read = { range in
            try handle.seek(toOffset: UInt64(range.lowerBound))
            let data = try handle.read(upToCount: range.count) ?? Data()
            guard data.count == range.count else { throw Problem("The file changed during upload.") }
            return data
        }
    }

    init(photo: Data) throws {
        guard let jpeg = UIImage(data: photo)?.jpegData(compressionQuality: 0.9) else {
            throw Problem("Cannot read photo.")
        }
        guard jpeg.count <= Self.limitMB * 1024 * 1024 else { throw Self.tooLarge }
        photoJPEG = jpeg
        name = "photo.jpg"
        size = jpeg.count
        read = { jpeg[$0] }
    }

    struct Receipt: Decodable {
        let token, path, name, mime: String?
        let offset: Int?
    }

    func send(exchange: @escaping ([String: Any]) async throws -> Receipt,
              progress: @MainActor (Int) -> Void) async throws -> FileRef {
        var offset = 0, token: String?
        do {
            repeat {
                try Task.checkCancellation()
                let end = min(offset + Self.chunkSize, size)
                let data = try read(offset..<end)
                var fields: [String: Any] = ["op": "upload", "name": name, "offset": offset,
                                              "base64": data.base64EncodedString(), "final": end == size]
                fields["token"] = token
                let reply = try await exchange(fields)
                if end == size, let path = reply.path {
                    return FileRef(path: path, source: nil, name: reply.name, mime: reply.mime)
                }
                guard end < size, reply.offset == end, let next = reply.token else {
                    throw Problem("Invalid upload receipt.")
                }
                token = next
                offset = end
                try Task.checkCancellation()
                await progress(offset)
            } while offset < size
            throw Problem("Missing upload receipt.")
        } catch {
            // SSHBridge rejects requests from a cancelled task. Discard only the
            // unfinished token, never a completed attachment, on a fresh task.
            if let token {
                _ = await Task { try? await exchange(["op": "upload", "cancel": true, "token": token]) }.value
            }
            throw error
        }
    }
}
