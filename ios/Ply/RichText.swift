import SwiftUI

extension Color {
    static let messageLink = Color(rgb: 0x80bfff)
    static let messageCode = Color(rgb: 0x83e6a3)
}

struct MarkdownBlock {
    enum Kind {
        case paragraph, heading(Int), code(String?), rule, table([TextAlignment]), math(Formula)
    }

    var kind: Kind = .paragraph
    var text = AttributedString()
    var rows: [[AttributedString]] = []
    var quoted = false
    var depth = 0
    var marker: String?
    var checked: Bool?

    final class Parsed {
        let blocks: [MarkdownBlock]
        init(_ blocks: [MarkdownBlock]) { self.blocks = blocks }
    }

    private static let parsed: NSCache<NSString, Parsed> = {
        let cache = NSCache<NSString, Parsed>()
        cache.countLimit = 256
        return cache
    }()

    static func parse(_ source: String) -> [Self] {
        if let hit = parsed.object(forKey: source as NSString) { return hit.blocks }
        let blocks = build(source)
        parsed.setObject(Parsed(blocks), forKey: source as NSString)
        return blocks
    }

    private static func build(_ source: String) -> [Self] {
        guard let markdown = try? Self.formatted(source) else { return [Self(text: AttributedString(source))] }
        var blocks: [Self] = []
        var marked = Set<Int>()
        var tableID: Int?, rowID: Int?
        for (intent, range) in markdown.runs[\.presentationIntent] {
            var block = Self()
            var ordered = false
            var item: Int?, table: Int?, row: Int?, column: Int?
            var columns: [PresentationIntent.TableColumn] = []
            for part in (intent?.components ?? []).reversed() {
                switch part.kind {
                case .header(let level): block.kind = .heading(level)
                case .codeBlock(let language): block.kind = .code(language)
                case .thematicBreak: block.kind = .rule
                case .blockQuote: block.quoted = true
                case .orderedList: ordered = true
                case .unorderedList: ordered = false
                case .listItem(let ordinal):
                    block.depth += 1
                    item = part.identity
                    block.marker = ordered ? "\(ordinal)." : "•"
                case .table(let definition):
                    table = part.identity
                    columns = definition
                case .tableHeaderRow, .tableRow: row = part.identity
                case .tableCell(let index): column = index
                default: break
                }
            }
            if let item, !marked.insert(item).inserted { block.marker = nil }
            let directListItem = intent?.components.first.map { first in
                if case .listItem = first.kind { return true }
                if case .paragraph = first.kind, let second = intent?.components.dropFirst().first,
                   case .listItem = second.kind { return true }
                return false
            } ?? false
            if let table {
                guard let row, let column, columns.indices.contains(column) else { continue }
                if table != tableID {
                    block.kind = .table(columns.map { column in
                        switch column.alignment {
                        case .center: return .center
                        case .right: return .trailing
                        default: return .leading
                        }
                    })
                    blocks.append(block)
                    tableID = table
                    rowID = nil
                }
                let index = blocks.count - 1
                if row != rowID {
                    blocks[index].rows.append(Array(repeating: AttributedString(), count: columns.count))
                    rowID = row
                }
                let last = blocks[index].rows.count - 1
                blocks[index].rows[last][column] = styled(markdown[range])
            } else {
                if intent == nil && markdown[range].characters.allSatisfy(\.isWhitespace) { continue }
                tableID = nil
                var slice = markdown[range]
                if directListItem, block.marker != nil, let parsed = task(slice) {
                    block.checked = parsed.checked
                    block.marker = nil
                    slice = parsed.rest
                }
                block.text = styled(slice)
                if case .code(let language?) = block.kind, language.lowercased() == "math",
                   let formula = Formula(String(block.text.characters), display: true) {
                    block.kind = .math(formula)
                }
                blocks += block.separated()
            }
        }
        return blocks.isEmpty ? [Self(text: AttributedString(source))] : blocks
    }

    /// Gives displayed formulas in a paragraph their own rows.
    private func separated() -> [Self] {
        guard case .paragraph = kind, text.runs.contains(where: { $0[FormulaKey.self]?.display == true }) else { return [self] }
        var blocks: [Self] = [], pending = AttributedString()
        func add(_ kind: Kind, _ text: AttributedString) {
            var block = self
            block.kind = kind
            block.text = text
            if !blocks.isEmpty {
                block.marker = nil
                block.checked = nil
            }
            blocks.append(block)
        }
        func flush() {
            while let first = pending.characters.first, first.isWhitespace { pending.characters.removeFirst() }
            while let last = pending.characters.last, last.isWhitespace { pending.characters.removeLast() }
            if !pending.characters.isEmpty { add(.paragraph, pending) }
            pending = AttributedString()
        }
        for run in text.runs {
            if let formula = run[FormulaKey.self], formula.display {
                flush()
                add(.math(formula), AttributedString(text[run.range]))
            } else {
                pending.append(text[run.range])
            }
        }
        flush()
        return blocks
    }

    private static func task(_ value: AttributedSubstring) -> (checked: Bool, rest: AttributedSubstring)? {
        guard let first = value.runs.first,
              (first.inlinePresentationIntent ?? []).isEmpty,
              first.link == nil,
              first.imageURL == nil else { return nil }
        let chars = value.characters
        let end = first.range.upperBound
        var cursor = value.startIndex
        guard cursor < end, chars[cursor] == "[" else { return nil }
        cursor = chars.index(after: cursor)
        guard cursor < end else { return nil }
        let state = chars[cursor]
        guard state == " " || state == "x" || state == "X" else { return nil }
        cursor = chars.index(after: cursor)
        guard cursor < end, chars[cursor] == "]" else { return nil }
        cursor = chars.index(after: cursor)
        if cursor == value.endIndex {
            return (state != " ", value[cursor..<value.endIndex])
        }
        guard cursor < end, chars[cursor] == " " || chars[cursor] == "\t" || chars[cursor] == "\n" else { return nil }
        repeat {
            cursor = chars.index(after: cursor)
        } while cursor < end && (chars[cursor] == " " || chars[cursor] == "\t")
        return (state != " ", value[cursor..<value.endIndex])
    }

    // GFM splits on pipes before it recognizes inline code, including in a table header.
    private static let codeSpans = try! NSRegularExpression(pattern: #"(?<![`\\])(`+)(?!`)[^\r\n]*?(?<!`)\1(?!`)"#)

    private static func formatted(_ source: String) throws -> AttributedString {
        guard let scanner = FormulaScanner(source) else { return try markdown(source) }
        return scanner.restore(try markdown(scanner.markdown))
    }

    private static func markdown(_ source: String) throws -> AttributedString {
        guard source.contains("|"), source.contains("`") else { return try AttributedString(markdown: source) }
        var input = source
        var token = "\u{E000}"
        while source.contains(token) { token.append("\u{E001}") }
        let matches = codeSpans.matches(in: source, range: NSRange(source.startIndex..., in: source))
        for match in matches.reversed() {
            guard let range = Range(match.range, in: source), source[range].contains("|") else { continue }
            let code = source[range].replacingOccurrences(of: #"(?<!\\)\|"#, with: token, options: .regularExpression)
            input.replaceSubrange(range, with: code)
        }
        var result = try AttributedString(markdown: input)
        for range in result.characters.ranges(of: token).reversed() {
            result.characters.replaceSubrange(range, with: "|")
        }
        return result
    }

    private static func styled(_ value: AttributedSubstring) -> AttributedString {
        var text = AttributedString(value)
        for run in text.runs.reversed() {
            if run.inlinePresentationIntent?.contains(.code) == true {
                text[run.range].foregroundColor = Color.messageCode
                text[run.range].font = Font.system(.subheadline, design: .monospaced)
            }
            if let link = run.link {
                if ["http", "https", "mailto"].contains(link.scheme?.lowercased() ?? "") || PullRequestLink.key(from: link) != nil || PluginSource.link(link) != nil {
                    text[run.range].foregroundColor = Color.messageLink
                } else {
                    text[run.range].link = nil
                }
            } else if run.imageURL == nil, run.inlinePresentationIntent?.contains(.inlineHTML) != true {
                let raw = String(text[run.range].characters)
                var previous = raw.startIndex, cursor = run.range.lowerBound
                for (range, url) in PullRequestLink.bare(in: raw) {
                    let start = text.characters.index(cursor, offsetBy: raw[previous..<range.lowerBound].count)
                    let end = text.characters.index(start, offsetBy: raw[range].count)
                    text[start..<end].link = url
                    text[start..<end].foregroundColor = Color.messageLink
                    previous = range.upperBound
                    cursor = end
                }
            }
            if run.inlinePresentationIntent?.contains(.inlineHTML) == true {
                let html = String(text[run.range].characters)
                let breaks = html.replacingOccurrences(of: #"(?i)<br\s*/?>"#, with: "\n", options: .regularExpression)
                if breaks != html { text.characters.replaceSubrange(run.range, with: breaks) }
            }
        }
        return text
    }
}

struct RichText: View, Equatable {
    let source: String

    var body: some View {
        let blocks = MarkdownBlock.parse(source)
        VStack(alignment: .leading, spacing: 10) {
            ForEach(blocks.indices, id: \.self) { index in
                let block = blocks[index]
                HStack(alignment: .firstTextBaseline, spacing: 7) {
                    if block.depth > 0 {
                        if let checked = block.checked {
                            Image(systemName: checked ? "checkmark.square.fill" : "square")
                                .foregroundStyle(checked ? Color.ply : Color.dim)
                                .frame(minWidth: 16, alignment: .center)
                                .accessibilityLabel(checked ? "Checked" : "Unchecked")
                        } else {
                            Text(verbatim: block.marker ?? "").monospacedDigit().foregroundStyle(Color.ply)
                                .frame(minWidth: 16, alignment: .trailing)
                        }
                    }
                    content(block)
                }
                .padding(.leading, CGFloat(min(5, max(0, block.depth - 1))) * 18)
                .padding(.leading, block.quoted ? 12 : 0)
                .overlay(alignment: .leading) {
                    if block.quoted { Capsule().fill(Color.ply.opacity(0.65)).frame(width: 3) }
                }
                .foregroundStyle(block.quoted ? Color(rgb: 0xbfbfbf) : Color.ink)
            }
        }
        .textSelection(.enabled).tint(.messageLink)
    }

    @ViewBuilder private func content(_ block: MarkdownBlock) -> some View {
        switch block.kind {
        case .paragraph:
            MediaText(text: block.text).lineSpacing(3).fixedSize(horizontal: false, vertical: true)
        case .heading(let level):
            Formula.text(block.text, style: level == 1 ? .title2 : level == 2 ? .title3 : .headline, limit: 300)
                .font(level == 1 ? .title2 : level == 2 ? .title3 : .headline)
                .fontWeight(.semibold).foregroundStyle(.white).accessibilityAddTraits(.isHeader)
                .fixedSize(horizontal: false, vertical: true)
        case .rule:
            Color.rule.frame(height: 1)
        case .code(let language):
            let code = String(block.text.characters)
            VStack(alignment: .leading, spacing: 0) {
                HStack {
                    Text(language ?? "Code").lineLimit(1)
                    Spacer()
                    Button("Copy code", systemImage: "doc.on.doc") { UIPasteboard.general.string = code }
                        .labelStyle(.iconOnly).buttonStyle(.plain)
                }.font(.caption.monospaced()).foregroundStyle(Color.dim).padding(10)
                ScrollView(.horizontal) {
                    Text(verbatim: code.hasSuffix("\n") ? String(code.dropLast()) : code)
                        .font(.subheadline.monospaced()).foregroundStyle(Color.messageCode).lineSpacing(3)
                        .fixedSize().padding(.horizontal, 10).padding(.bottom, 12)
                }.scrollBounceBehavior(.basedOnSize, axes: .horizontal)
            }
            .background(Color.black.opacity(0.25), in: RoundedRectangle(cornerRadius: 10))
        case .math(let formula):
            FormulaRow(formula: formula)
        case .table(let alignments):
            MessageTable(rows: block.rows.count, columns: alignments.count, alignments: alignments) { row, column in
                MediaText(text: block.rows[row][column], style: .subheadline, limit: 210)
            }
        }
    }
}

struct MessageTable<Cell: View>: View {
    let rows: Int
    let columns: Int
    var alignments: [TextAlignment] = []
    @ViewBuilder let cell: (Int, Int) -> Cell
    @ScaledMetric(relativeTo: .subheadline) private var columnLimit: CGFloat = 236

    var body: some View {
        ScrollView(.horizontal) {
            TableLayout(columns: columns, limit: columnLimit) {
                ForEach(0..<rows, id: \.self) { row in
                    ForEach(0..<columns, id: \.self) { column in
                        let alignment = alignments.isEmpty ? TextAlignment.leading : alignments[column]
                        HStack(spacing: 0) { cell(row, column) }
                            .fixedSize(horizontal: false, vertical: true)
                            .multilineTextAlignment(alignment)
                            .padding(.horizontal, 11).padding(.vertical, 8)
                            .frame(maxWidth: .infinity, maxHeight: .infinity,
                                   alignment: alignment == .leading ? .topLeading : alignment == .trailing ? .topTrailing : .top)
                            .fontWeight(row == 0 ? .semibold : .regular)
                            .background(Color.white.opacity(row == 0 ? 0.08 : row.isMultiple(of: 2) ? 0.025 : 0))
                            .overlay(alignment: .trailing) { if column + 1 < columns { Color.rule.frame(width: 0.5) } }
                            .overlay(alignment: .bottom) { if row + 1 < rows { Color.rule.frame(height: 0.5) } }
                    }
                }
            }
            .font(.subheadline).foregroundStyle(Color.ink).lineSpacing(2)
            .background(Color.surface).clipShape(RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.rule, lineWidth: 0.5))
        }
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
    }
}

private struct TableLayout: Layout {
    let columns: Int
    let limit: CGFloat

    struct Cache {
        var widths: [CGFloat]
        var heights: [CGFloat]
    }

    func makeCache(subviews: Subviews) -> Cache {
        var widths = Array(repeating: CGFloat(48), count: columns)
        var heights = Array(repeating: CGFloat.zero, count: (subviews.count + columns - 1) / columns)
        for (index, cell) in subviews.enumerated() {
            let column = index % columns
            if widths[column] < limit {
                widths[column] = min(limit, max(widths[column], cell.sizeThatFits(.unspecified).width))
            }
        }
        for (index, cell) in subviews.enumerated() {
            let size = cell.sizeThatFits(.init(width: widths[index % columns], height: nil))
            heights[index / columns] = max(heights[index / columns], size.height)
        }
        return Cache(widths: widths, heights: heights)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout Cache) -> CGSize {
        CGSize(width: cache.widths.reduce(0, +), height: cache.heights.reduce(0, +))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout Cache) {
        var point = bounds.origin
        for (index, cell) in subviews.enumerated() {
            let column = index % columns
            let size = ProposedViewSize(width: cache.widths[column], height: cache.heights[index / columns])
            cell.place(at: point, anchor: .topLeading, proposal: size)
            point.x += cache.widths[column]
            if column + 1 == columns {
                point.x = bounds.minX
                point.y += cache.heights[index / columns]
            }
        }
    }
}
