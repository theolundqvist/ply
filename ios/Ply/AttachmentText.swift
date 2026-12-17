import Foundation

extension FileRef {
    // Keep in sync with Attachment::marker in ui/src/attachments.rs.
    func marker(_ index: Int) -> String {
        let ext = (label as NSString).pathExtension.lowercased()
        let image = ["png", "jpg", "jpeg", "webp", "bmp", "ico", "gif", "svg", "tiff", "tif", "heic", "avif", "pnm"].contains(ext)
        return "\(image ? "📷" : "File")\u{a0}#\(index + 1)"
    }
}

// Track only the markers we inserted. A literal #1, ticket number or quoted
// marker elsewhere in the message must never be rewritten or remove a file.
struct AttachmentText {
    var text: String
    var files: [FileRef]
    var starts: [String: Int]

    private func span(_ index: Int) -> NSRange? {
        let file = files[index]
        guard let start = starts[file.path] else { return nil }
        let marker = file.marker(index)
        let range = NSRange(location: start, length: marker.utf16.count)
        guard start >= 0, start <= text.utf16.count - range.length,
              (text as NSString).substring(with: range) == marker else { return nil }
        return range
    }

    // TextField reports the entire new string. Compare scalars, so even emoji
    // sharing a surrogate don't leave a partial character in the replacement.
    mutating func edit(_ value: String) {
        let old = text.unicodeScalars, new = value.unicodeScalars
        var prefix = 0, suffix = 0
        for (a, b) in zip(old, new) {
            guard a == b else { break }
            prefix += a.value > 0xffff ? 2 : 1
        }
        for (a, b) in zip(old.reversed(), new.reversed()) {
            guard a == b else { break }
            suffix += a.value > 0xffff ? 2 : 1
        }
        // Deleting the first of two photos leaves a shared “📷 #” prefix.
        // Prefer a complete surviving tag over two partially edited ones.
        let common = min(text.utf16.count, value.utf16.count)
        for i in files.indices {
            if let tag = span(i), tag.location < prefix, prefix < NSMaxRange(tag),
               common - suffix <= tag.location { prefix = tag.location }
        }
        suffix = min(suffix, common - prefix)
        let range = NSRange(location: prefix, length: text.utf16.count - prefix - suffix)
        let changed = NSRange(location: prefix, length: value.utf16.count - prefix - suffix)
        replace(range, with: (value as NSString).substring(with: changed))
    }

    mutating func remove(_ file: FileRef) {
        guard let i = files.firstIndex(where: { $0.path == file.path }) else { return }
        guard var range = span(i) else {
            // Drafts from before inline markers can have untagged files.
            replace(NSRange(location: 0, length: 0), with: "", removing: file)
            return
        }
        let source = text as NSString
        if NSMaxRange(range) < source.length, source.character(at: NSMaxRange(range)) == 32 { range.length += 1 }
        replace(range, with: "")
    }

    @discardableResult
    mutating func replace(_ selection: NSRange, with replacement: String,
                          adding file: FileRef? = nil, removing untagged: FileRef? = nil) -> Int {
        var range = selection
        var left: [FileRef] = [], right: [(FileRef, NSRange)] = []
        for (i, existing) in files.enumerated() {
            guard let tag = span(i) else {
                starts.removeValue(forKey: existing.path)
                if existing != untagged { left.append(existing) }
                continue
            }
            if NSMaxRange(tag) <= selection.location { left.append(existing) }
            else if tag.location >= NSMaxRange(selection) { right.append((existing, tag)) }
            else if selection.length == 0, file != nil {
                // A caret inside a tag is not a request to replace the file.
                left.append(existing)
                range.location = NSMaxRange(tag)
            } else {
                // A backspace or selection through a marker removes it as a unit.
                range = NSUnionRange(range, tag)
                starts.removeValue(forKey: existing.path)
            }
        }
        let output = NSMutableString(string: text)
        var inserted = replacement
        if let file {
            if let previous = (text as NSString).substring(to: range.location).last, !previous.isWhitespace { inserted += " " }
            starts[file.path] = range.location + inserted.utf16.count
            inserted += file.marker(left.count) + " "
            left.append(file)
        }
        output.replaceCharacters(in: range, with: inserted)
        var shift = inserted.utf16.count - range.length
        for (other, tag) in right {
            let start = tag.location + shift
            let marker = other.marker(left.count)
            output.replaceCharacters(in: NSRange(location: start, length: tag.length), with: marker)
            starts[other.path] = start
            shift += marker.utf16.count - tag.length
            left.append(other)
        }
        text = output as String
        files = left
        return range.location + inserted.utf16.count
    }
}
