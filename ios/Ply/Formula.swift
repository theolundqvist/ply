import RaTeX
import SwiftUI

/// One LaTeX formula in a message. Instances are distinct so that adjacent equal formulas stay separate runs.
final class Formula: Hashable, @unchecked Sendable {
    let tex: String
    let display: Bool
    private let layout: FormulaLayout

    // KaTeX faces have a small x-height; its stylesheet uses 1.21em.
    private static let scale: CGFloat = 1.2
    // Longer inline formulas get their own scrollable row, since they cannot wrap.
    private static let inlineLimit = 15.0

    init?(_ tex: String, display: Bool) {
        let tex = tex.trimmingCharacters(in: .whitespacesAndNewlines)
        guard var layout = FormulaLayout.make(tex, display: display) else { return nil }
        var display = display
        if !display, layout.list.width > Self.inlineLimit, let wide = FormulaLayout.make(tex, display: true) {
            layout = wide
            display = true
        }
        self.tex = tex
        self.display = display
        self.layout = layout
    }

    static func == (a: Formula, b: Formula) -> Bool { a === b }
    func hash(into hasher: inout Hasher) { hasher.combine(ObjectIdentifier(self)) }

    struct Drawing {
        let image: Image
        let ascent: CGFloat
        let descent: CGFloat
    }

    /// Draws at the size of surrounding text, shrunk if needed to fit `limit` points.
    func drawing(_ style: UIFont.TextStyle, limit: CGFloat = .infinity) -> Drawing {
        let size = UIFont.preferredFont(forTextStyle: style).pointSize * Self.scale
        let renderer = RaTeXRenderer(displayList: layout.list, fontSize: min(size, limit / layout.list.width))
        let pad: CGFloat = 1 // Some glyphs overhang their advance width.
        let canvas = CGSize(width: ceil(renderer.width + 2 * pad), height: ceil(renderer.totalHeight + 2 * pad))
        let ascent = renderer.height + pad
        let bitmap = layout.bitmap(canvas, size: renderer.fontSize) { context in
            context.translateBy(x: pad, y: pad)
            renderer.draw(in: context)
        }
        // Templates follow the text color; formulas that choose their own colors keep them.
        let image = Image(bitmap.cgImage!, scale: bitmap.scale, label: Text(verbatim: tex))
            .renderingMode(tex.contains("color") ? .original : .template)
        return Drawing(image: image, ascent: ascent, descent: canvas.height - ascent)
    }

    static func text(_ value: AttributedString, style: UIFont.TextStyle, limit: CGFloat) -> Text {
        var result = Text(verbatim: ""), pending = AttributedString(), found = false
        for run in value.runs {
            guard let formula = run[FormulaKey.self] else {
                pending.append(value[run.range])
                continue
            }
            found = true
            let drawing = formula.drawing(style, limit: limit)
            result = result + Text(pending) + Text(drawing.image).baselineOffset(-drawing.descent)
            pending = AttributedString()
        }
        return found ? result + Text(pending) : Text(value)
    }
}

enum FormulaKey: AttributedStringKey {
    typealias Value = Formula
    static let name = "PlyFormula"
}

private final class FormulaLayout {
    let list: DisplayList
    private var bitmaps: [CGFloat: UIImage] = [:]
    private let lock = NSLock()

    private init(_ list: DisplayList) { self.list = list }

    private final class Entry {
        let layout: FormulaLayout?
        init(_ layout: FormulaLayout?) { self.layout = layout }
    }

    private static let cache: NSCache<NSString, Entry> = {
        let cache = NSCache<NSString, Entry>()
        cache.countLimit = 512
        return cache
    }()

    static func make(_ tex: String, display: Bool) -> FormulaLayout? {
        guard !tex.isEmpty, tex.utf8.count <= FormulaScanner.limit else { return nil }
        let key = (display ? "d" : "i") + tex
        if let hit = cache.object(forKey: key as NSString) { return hit.layout }
        let list = FormulaCrashGuard.shared.run(key) {
            try? RaTeXEngine.shared.parse(tex, displayMode: display, color: UIColor(Color.ink))
        }
        let layout = list.flatMap { list in
            let height = list.height + list.depth
            return list.width > 0 && list.width < 500 && height > 0 && height < 200 ? FormulaLayout(list) : nil
        }
        cache.setObject(Entry(layout), forKey: key as NSString)
        return layout
    }

    func bitmap(_ canvas: CGSize, size: CGFloat, draw: (CGContext) -> Void) -> UIImage {
        lock.withLock {
            if let hit = bitmaps[size] { return hit }
            let image = UIGraphicsImageRenderer(size: canvas).image { draw($0.cgContext) }
            bitmaps[size] = image
            return image
        }
    }
}

/// The layout engine aborts the process on an internal bug. Remember the formula being
/// laid out, so a chat that crashed the app shows that formula as text the next time.
final class FormulaCrashGuard {
    static let shared = FormulaCrashGuard(FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0])
    private let pending: URL
    private let list: URL
    private var blocked: [String]
    private let lock = NSLock()

    init(_ directory: URL) {
        pending = directory.appending(path: "formula-pending")
        list = directory.appending(path: "formula-blocked.json")
        blocked = (try? JSONDecoder().decode([String].self, from: Data(contentsOf: list))) ?? []
        if let crashed = try? String(contentsOf: pending, encoding: .utf8) {
            blocked = Array((blocked + [crashed]).suffix(50))
            try? JSONEncoder().encode(blocked).write(to: list, options: .atomic)
            try? FileManager.default.removeItem(at: pending)
        }
    }

    func run<T>(_ key: String, _ body: () -> T?) -> T? {
        lock.withLock {
            guard !blocked.contains(key) else { return nil }
            try? Data(key.utf8).write(to: pending)
            defer { try? FileManager.default.removeItem(at: pending) }
            return body()
        }
    }
}

struct FormulaRow: View {
    let formula: Formula
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let _ = typeSize
        let drawing = formula.drawing(.body)
        ViewThatFits(in: .horizontal) {
            drawing.image.frame(maxWidth: .infinity)
            ScrollView(.horizontal) { drawing.image }.scrollBounceBehavior(.basedOnSize, axes: .horizontal)
        }
        .alignmentGuide(.firstTextBaseline) { _ in drawing.ascent }
        .contentShape(Rectangle())
        .contextMenu {
            Button("Copy LaTeX", systemImage: "doc.on.doc") { UIPasteboard.general.string = formula.tex }
        }
    }
}

/// Finds formulas before Markdown parsing, which would treat their underscores,
/// backslashes and pipes as markup. Keep the rules in step with `ui/src/chat/math.rs`.
struct FormulaScanner {
    static let limit = 4096
    private static let open: Character = "\u{E002}", close: Character = "\u{E003}"

    private(set) var markdown = ""
    private(set) var formulas: [(source: String, formula: Formula)] = []
    private let bytes: [UInt8]

    init?(_ source: String) {
        guard source.contains("$") || source.contains("\\(") || source.contains("\\["),
              !source.contains(Self.open), !source.contains(Self.close) else { return nil }
        bytes = Array(source.utf8)
        var output: [UInt8] = []
        var copied = 0, at = 0, lineStart = true
        while at < bytes.count {
            if lineStart, let end = fence(at) {
                at = end
                continue
            }
            lineStart = bytes[at] == UInt8(ascii: "\n")
            if let end = literal(at) {
                at = end
            } else if let (end, formula) = formula(at) {
                output += bytes[copied..<at]
                output += "\(Self.open)\(formulas.count)\(Self.close)".utf8
                formulas.append((string(at..<end), formula))
                copied = end
                at = end
            } else if bytes[at] == UInt8(ascii: "\\") {
                // An escaped newline still ends the line.
                at += at + 1 < bytes.count && bytes[at + 1] == UInt8(ascii: "\n") ? 1 : 2
            } else if bytes[at] == UInt8(ascii: "$") {
                at = run(at)
            } else {
                at += 1
            }
        }
        guard !formulas.isEmpty else { return nil }
        output += bytes[copied...]
        markdown = String(decoding: output, as: UTF8.self)
    }

    /// Puts the LaTeX back after parsing, marked for drawing unless it ended up in code.
    func restore(_ value: AttributedString) -> AttributedString {
        var result = AttributedString()
        var cursor = value.startIndex
        for token in value.characters.ranges(of: String(Self.open)) {
            var end = token.upperBound, digits = ""
            while end < value.endIndex, value.characters[end] != Self.close {
                digits.append(value.characters[end])
                end = value.characters.index(after: end)
            }
            guard end < value.endIndex, let index = Int(digits), formulas.indices.contains(index),
                  let run = value[token].runs.first else { continue }
            result.append(value[cursor..<token.lowerBound])
            var piece = AttributedString(formulas[index].source, attributes: run.attributes)
            let code = run.inlinePresentationIntent?.contains(.code) == true
                || run.presentationIntent?.components.contains { if case .codeBlock = $0.kind { true } else { false } } == true
            if !code, run.imageURL == nil { piece[FormulaKey.self] = formulas[index].formula }
            result.append(piece)
            cursor = value.characters.index(after: end)
        }
        result.append(value[cursor...])
        return result
    }

    private func string(_ range: Range<Int>) -> String { String(decoding: bytes[range], as: UTF8.self) }

    private func has(_ text: StaticString, at index: Int) -> Bool {
        let count = text.utf8CodeUnitCount
        guard index + count <= bytes.count else { return false }
        return text.withUTF8Buffer { bytes[index..<(index + count)].elementsEqual($0) }
    }

    /// The end of the run of equal bytes starting at `index`.
    private func run(_ index: Int) -> Int {
        var end = index
        while end < bytes.count, bytes[end] == bytes[index] { end += 1 }
        return end
    }

    private func lineEnd(_ index: Int) -> Int {
        bytes[index...].firstIndex(of: UInt8(ascii: "\n")) ?? bytes.count
    }

    /// Skips a fenced code block whose opening line starts at `start`.
    private func fence(_ start: Int) -> Int? {
        func marker(_ from: Int, _ prefix: String) -> (byte: UInt8, count: Int, end: Int)? {
            var at = from
            while at < bytes.count, prefix.utf8.contains(bytes[at]) { at += 1 }
            guard at < bytes.count, bytes[at] == UInt8(ascii: "`") || bytes[at] == UInt8(ascii: "~") else { return nil }
            let end = run(at)
            return end - at >= 3 ? (bytes[at], end - at, end) : nil
        }
        guard let opening = marker(start, " \t>-*+.)0123456789") else { return nil }
        var at = lineEnd(opening.end)
        if opening.byte == UInt8(ascii: "`"), bytes[opening.end..<at].contains(opening.byte) { return nil }
        while at < bytes.count {
            at += 1
            let end = at < bytes.count ? lineEnd(at) : bytes.count
            if let closing = marker(at, " \t>"), closing.byte == opening.byte, closing.count >= opening.count,
               bytes[closing.end..<end].allSatisfy({ $0 == 32 || $0 == 9 || $0 == 13 }) { return end }
            at = end
        }
        return bytes.count
    }

    /// Skips inline code, link destinations, URLs and HTML tags.
    private func literal(_ at: Int) -> Int? {
        switch bytes[at] {
        case UInt8(ascii: "`"):
            let opened = run(at)
            var next = opened, blank = false
            while next < bytes.count {
                if bytes[next] == UInt8(ascii: "`") {
                    let end = run(next)
                    if end - next == opened - at { return end }
                    next = end
                    blank = false
                    continue
                }
                if bytes[next] == UInt8(ascii: "\n") {
                    if blank { break }
                    blank = true
                } else if bytes[next] != 32, bytes[next] != 9, bytes[next] != 13 { blank = false }
                next += 1
            }
            return opened
        case UInt8(ascii: "]") where has("](", at: at):
            return bytes[at..<lineEnd(at)].firstIndex(of: UInt8(ascii: ")")).map { $0 + 1 }
        case UInt8(ascii: "h") where has("https://", at: at) || has("http://", at: at):
            return bytes[at...].firstIndex { $0 <= 32 || $0 == UInt8(ascii: ")") || $0 == UInt8(ascii: ">") } ?? bytes.count
        case UInt8(ascii: "<"):
            guard at + 1 < bytes.count, bytes[at + 1] == UInt8(ascii: "/") || (bytes[at + 1] | 32) >= 97 && (bytes[at + 1] | 32) <= 122,
                  let end = bytes[at..<lineEnd(at)].firstIndex(of: UInt8(ascii: ">")),
                  !bytes[at..<end].contains(where: { $0 == UInt8(ascii: "$") || $0 == UInt8(ascii: "\\") }) else { return nil }
            return end + 1
        default: return nil
        }
    }

    /// Parses the formula opening at `at` and returns the end of its delimiters.
    private func formula(_ at: Int) -> (Int, Formula)? {
        let start: Int, closing: StaticString, dollar: Bool
        var display = false
        if has("\\(", at: at) { (start, closing, dollar) = (at + 2, "\\)", false) }
        else if has("\\[", at: at) { (start, closing, dollar, display) = (at + 2, "\\]", false, true) }
        else if has("$$$", at: at) { return nil }
        else if has("$$", at: at) { (start, closing, dollar, display) = (at + 2, "$$", false, true) }
        else if has("$", at: at) { (start, closing, dollar) = (at + 1, "$", true) }
        else { return nil }
        guard let stop = find(closing, from: start) else { return nil }
        var end = stop + closing.utf8CodeUnitCount
        let body = string(start..<stop)
        // Without other signs of math, `$5 to 10$` is a price range.
        guard !Self.prose(body, shortest: dollar && body.contains(" ") ? 2 : 3) else { return nil }
        let line = bytes[..<at].lastIndex(of: UInt8(ascii: "\n")).map { $0 + 1 } ?? 0
        let before = string(line..<at)
        var mark = ""
        if display {
            let rest = string(end..<lineEnd(end)).replacing(#/\s+$/#, with: "")
            let alone = ["", ".", ",", ";", ":"].contains(rest)
                && before.allSatisfy { "0123456789 \t>-*+.)".contains($0) }
            // `\[draft\]` is also how Markdown escapes ordinary brackets.
            if has("\\[", at: at), !alone, !body.contains(where: { "\\^=".contains($0) }) { return nil }
            if alone {
                mark = rest
                end += rest.utf8.count
            }
        } else if dollar {
            // Leave prices and shell variables alone.
            func word(_ c: Character?) -> Bool { c.map { $0.isLetter || $0.isNumber || $0 == "_" || $0 == "$" } ?? false }
            if word(before.last) || word(string(end..<lineEnd(end)).first)
                || body.first?.isWhitespace != false || body.last?.isWhitespace != false { return nil }
        }
        var tex = body
        if before.drop(while: \.isWhitespace).hasPrefix(">") {
            let lines = body.split(separator: "\n", omittingEmptySubsequences: false)
            tex = ([lines[0]] + lines.dropFirst().map { $0.drop { $0 == " " || $0 == ">" } }).joined(separator: "\n")
        }
        tex = tex.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !tex.isEmpty else { return nil }
        return Formula(tex + mark, display: display).map { (end, $0) }
    }

    /// Finds an unescaped closing delimiter in the same paragraph.
    private func find(_ closing: StaticString, from start: Int) -> Int? {
        var at = start, blank = false
        let stop = min(bytes.count, start + Self.limit)
        while at < stop {
            if has(closing, at: at) { return at }
            switch bytes[at] {
            case UInt8(ascii: "`"): return nil
            case UInt8(ascii: "\\"):
                blank = false
                at += 1
            case UInt8(ascii: "\n"):
                if blank { return nil }
                blank = true
            case 32, 9, 13, UInt8(ascii: ">"): break
            default: blank = false
            }
            at += 1
        }
        return nil
    }

    /// Whether escaped brackets or dollar signs surround words rather than math.
    private static func prose(_ body: String, shortest: Int) -> Bool {
        !body.contains { "\\^_=<>+".contains($0) }
            && body.split { !$0.isLetter }.contains { $0.count >= shortest && $0.contains(where: \.isLowercase) }
    }
}
