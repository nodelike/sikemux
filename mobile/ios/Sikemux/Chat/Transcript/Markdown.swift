import SwiftUI
import UIKit

/// How a run of markdown is set: its size, line height, colour and face.
struct ProseStyle: Equatable {
    var size: CGFloat = 14.5
    var lineHeight: CGFloat = 23
    var color: Color
    var italic = false

    var font: Font { italic ? Theme.italic(size) : Theme.ui(size) }
    var spacing: CGFloat { max(0, lineHeight - size * 1.22) }

    static func prose(_ palette: Palette) -> ProseStyle { ProseStyle(color: palette.ink) }
    /// An agent's reply, set a touch looser than other prose.
    static func reply(_ palette: Palette) -> ProseStyle { ProseStyle(lineHeight: 24.5, color: palette.ink) }
    /// What an agent said between its calls, once its reply stands under them.
    static func aside(_ palette: Palette) -> ProseStyle {
        ProseStyle(size: 13, lineHeight: 20, color: palette.secondary)
    }
    static func thought(_ palette: Palette) -> ProseStyle {
        ProseStyle(size: 12.5, lineHeight: 19, color: palette.tertiary)
    }
}

/// Text from a host that sends no tree, as the paragraphs its blank lines make.
func plainBlocks(_ text: String) -> [MdElement] {
    text.replacingOccurrences(of: "\r\n", with: "\n")
        .components(separatedBy: "\n\n")
        .filter { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        .map { .p(.init(c: [.text($0)])) }
}

/// Words the core's tree spells out, inline: `code` as the Mac's purple chip, **bold** as semibold, links in the
/// accent, files as links the transcript opens.
struct Inline {
    let palette: Palette
    let style: ProseStyle
    var paths = true
    /// The places the find bar found, and where in the part's words this run starts.
    var marks: Marks?
    var cursor: FindCursor?
    /// The `why` links the core checked in this answer.
    var why: [WhyChip] = []
    /// The host's agents, whose `@name` the words draw as their chip.
    var crew: Crew?
    /// Whether a tap can open an artifact on the chat's host.
    var opensArtifacts = false

    func string(_ nodes: [MdNode]) -> AttributedString {
        var out = AttributedString()
        for node in nodes { out += string(node) }
        return out
    }

    /// Words as written; `counts` says whether the find bar counts them among the part's words.
    private func plain(_ text: String, counts: Bool = true) -> AttributedString {
        var run = AttributedString(text)
        guard counts, let marks, let cursor else { return run }
        let start = cursor.at
        let length = text.utf16.count
        cursor.at += length
        for range in marks.ranges where range.lowerBound < start + length && range.upperBound > start {
            let from = max(range.lowerBound - start, 0)
            let to = min(range.upperBound - start, length)
            guard to > from, let found = Range(NSRange(location: from, length: to - from), in: run) else { continue }
            run.markFound(found, current: marks.current == range.lowerBound, palette)
        }
        return run
    }

    /// Words with each agent they name by `@name` drawn as its chip; the find bar still counts the name as written.
    private func named(_ text: String) -> AttributedString {
        guard let crew, text.contains("@") else { return plain(text) }
        var out = AttributedString()
        for (words, agent) in crew.split(text) {
            let run = plain(words)
            out += agent.map { AgentChip.run($0, palette: palette, size: style.size) } ?? run
        }
        return out
    }

    private func inner(_ paths: Bool) -> Inline {
        Inline(
            palette: palette, style: style, paths: paths, marks: marks, cursor: cursor, why: why, crew: crew,
            opensArtifacts: opensArtifacts)
    }

    private func string(_ node: MdNode) -> AttributedString {
        switch node {
        case .text(let text): return named(text)
        case .element(let element): return string(element)
        }
    }

    func string(_ element: MdElement) -> AttributedString {
        switch element {
        case .code(let code):
            if code.v.hasPrefix("@"), let parts = crew?.split(code.v), parts.count == 1, parts[0].agent != nil {
                return named(code.v)
            }
            return chip(code.v)
        case .strong(let strong):
            var run = string(strong.c)
            run.font = Theme.ui(style.size, .semibold)
            run.foregroundColor = palette.ink
            return run
        case .em(let em):
            var run = string(em.c)
            run.font = Theme.italic(style.size)
            return run
        case .del(let del):
            var run = string(del.c)
            run.strikethroughStyle = .single
            run.foregroundColor = palette.tertiary
            return run
        case .faint(let faint):
            var run = string(faint.c)
            run.foregroundColor = palette.tertiary
            return run
        case .br:
            return plain("\n")
        case .fnref(let ref):
            var run = plain("\(ref.n)", counts: false)
            run.font = Theme.ui(10)
            run.baselineOffset = 4
            run.foregroundColor = palette.accent
            return run
        case .path(let path):
            let start = cursor?.at
            let label = path.code == true ? chip(visibleText(path.c)) : inner(false).string(path.c)
            guard paths, HostFiles.namesFile(path.href) else { return label }
            // A place the find bar found keeps the path as written, so its mark stands on the words it found.
            if let marks, let start, let end = cursor?.at,
                marks.ranges.contains(where: { $0.lowerBound < end && $0.upperBound > start })
            {
                var run = FileGlyph.mark(size: 12) + AttributedString(" ") + label
                run.link = TranscriptLink.file(path.href, shown: true)
                if path.code != true { run.foregroundColor = palette.accent }
                return run
            }
            return PathChip.run(visibleText(path.c), href: path.href, palette: palette)
        case .img(let image):
            if let url = TranscriptLink.openable(image.src) {
                let label = plain(image.alt.isEmpty ? image.src : image.alt, counts: false)
                return linked(label, url, mark: ServiceMark.of(url))
            }
            if paths, let url = TranscriptLink.file(image.src) {
                var run = plain(image.alt.isEmpty ? image.src : image.alt, counts: false)
                run.link = url
                run.foregroundColor = palette.accent
                return run
            }
            return plain(image.alt, counts: false)
        case .a(let link):
            if link.href.hasPrefix(WhyLink.prefix) {
                // The find bar still counts the link's words, so what follows keeps its place.
                _ = inner(false).string(link.c)
                return WhyLink.chip(link.href, in: why, palette: palette)
            }
            var label = inner(false).string(link.c)
            if let url = TranscriptLink.openable(link.href) {
                return linked(label, url, mark: ServiceMark.of(url))
            } else if opensArtifacts, let url = ArtifactLink.url(link.href) {
                return linked(label, url, mark: "IconPresentation")
            } else if link.file == true, paths {
                label = FileGlyph.mark(size: 12) + AttributedString(" ") + label
                label.link = TranscriptLink.file(link.href)
                label.foregroundColor = palette.accent
            }
            return label
        default:
            return element.children.map(string) ?? AttributedString()
        }
    }

    /// A link as the Mac's reply draws it: lavender and underlined, after the mark of where it leads.
    private func linked(_ label: AttributedString, _ url: URL, mark: String?) -> AttributedString {
        let ink = palette.accent.mixed(with: palette.ink, 0.5)
        var words = label
        words.foregroundColor = ink
        words.underlineStyle = Text.LineStyle(pattern: .solid, color: ink.opacity(0.4))
        if let mark {
            words = FileGlyph.mark(icon: mark, size: 12, tint: ink) + AttributedString(" ") + words
        }
        words.link = url
        return words
    }

    private func chip(_ text: String) -> AttributedString {
        var run = AttributedString(text)
        run.font = Theme.mono(12.5)
        run.foregroundColor = palette.accent
        run.backgroundColor = palette.accentSoft
        guard marks != nil else { return run }
        var marked = plain(text)
        marked.font = Theme.mono(12.5)
        let plainRanges = marked.runs.filter { $0.backgroundColor == nil }.map(\.range)
        for range in plainRanges {
            marked[range].foregroundColor = palette.accent
            marked[range].backgroundColor = palette.accentSoft
        }
        return marked
    }
}

func visibleText(_ nodes: [MdNode]) -> String {
    nodes.map { FindText.words($0, separated: false) }.joined()
}

func visibleText(_ element: MdElement) -> String {
    FindText.words(.element(element), separated: false)
}

/// An answer's blocks, each drawn again only when the core changed it, so a streaming message redraws just its tail.
struct MarkdownView: View {
    @Environment(\.palette) private var palette
    let blocks: [MdElement]
    let style: ProseStyle
    /// The places the find bar found in this part, while it is open.
    var marks: Marks?
    /// The end still coming in, drawn fainter.
    var fading: Fading = []

    var body: some View {
        let starts = marks.map { _ in FindText.starts(blocks.map(MdNode.element), separated: true, top: true) }
        VStack(alignment: .leading, spacing: 12) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { index, block in
                BlockView(
                    block: block, style: style, palette: palette, marks: marks?.from(starts![index]),
                    fading: index == blocks.count - 1 ? fading : [], first: index == 0,
                    lead: index > 0 && Self.isTitle(blocks[index - 1]) && Self.isParagraph(block)
                ).equatable()
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private static func isTitle(_ block: MdElement) -> Bool {
        if case .h(let heading) = block { heading.l == 1 } else { false }
    }

    private static func isParagraph(_ block: MdElement) -> Bool {
        if case .p = block { true } else { false }
    }
}

/// Headings as the Mac's editorial reply sets them, against the text's size: ### is a numbered title with a quiet aside.
private let headingScales: [CGFloat] = [1.52, 1.24, 1.1]
/// The room above a heading that follows other blocks, against the text's size.
private let headingRoom: [CGFloat] = [0.61, 1.5, 1.0]

struct BlockView: View, Equatable {
    let block: MdElement
    let style: ProseStyle
    let palette: Palette
    var marks: Marks?
    var fading: Fading = []
    /// Nothing stands above it, so a heading needs no room over it.
    var first = true
    /// The paragraph straight under the text's title, set a touch larger.
    var lead = false
    /// How deep a list sits inside other lists; only the outermost one's bullets take the accent.
    var depth = 0
    /// Whether this block sits inside a quote, so nested quotes do not draw a second Copy button.
    var inQuote = false

    nonisolated static func == (a: BlockView, b: BlockView) -> Bool {
        a.block == b.block && a.style == b.style && a.palette == b.palette && a.marks == b.marks
            && a.fading.map(\.text) == b.fading.map(\.text) && a.fading.map(\.opacity) == b.fading.map(\.opacity)
            && a.first == b.first && a.lead == b.lead && a.depth == b.depth && a.inQuote == b.inQuote
    }

    @Environment(\.whyChips) private var why
    @Environment(\.crew) private var crew
    @Environment(\.opensArtifacts) private var opensArtifacts

    private var inline: Inline {
        Inline(
            palette: palette, style: style, marks: marks, cursor: marks.map { FindCursor($0.base) }, why: why,
            crew: crew, opensArtifacts: opensArtifacts)
    }

    var body: some View {
        switch block {
        case .pre(let pre):
            CodeBlock(lang: pre.lang ?? "", name: pre.name, text: pre.v)
        case .h(let heading):
            HeadingBlock(heading: heading, style: style, palette: palette, marks: marks, fading: fading, first: first)
        case .ul(let list):
            ListBlock(
                items: list.c, first: nil, style: style, palette: palette, marks: marks, depth: depth, inQuote: inQuote)
        case .ol(let list):
            ListBlock(
                items: list.c, first: list.start ?? 1, style: style, palette: palette, marks: marks, depth: depth,
                inQuote: inQuote)
        case .quote(let quote):
            let quoted = ProseStyle(size: style.size, lineHeight: style.lineHeight, color: style.color, italic: true)
            let body = Contents(
                nodes: quote.c, style: quoted, palette: palette, marks: marks, separated: true, depth: depth,
                inQuote: true
            )
            .padding(.leading, 16)
            .overlay(alignment: .leading) { Rectangle().fill(palette.accent).frame(width: 2) }
            if !inQuote {
                let plain = plainQuoteText(quote.c)
                if !plain.isEmpty {
                    HStack(alignment: .top, spacing: 6) {
                        body.frame(maxWidth: .infinity, alignment: .leading)
                        CopyButton(value: plain, label: String(localized: "quote"), size: 13)
                            .padding(.top, -1)
                    }
                } else {
                    body
                }
            } else {
                body
            }
        case .hr:
            Hairline(color: palette.borderStrong).padding(.vertical, 4)
        case .table(let table):
            TableBlock(table: table, style: style)
        case .fndef(let note):
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text("\(note.n)").font(Theme.ui(10)).foregroundStyle(palette.accent).frame(
                    minWidth: 14, alignment: .leading)
                Contents(
                    nodes: note.c,
                    style: ProseStyle(size: 12.5, lineHeight: style.lineHeight, color: palette.secondary),
                    palette: palette, marks: marks)
            }
            .padding(.leading, 2)
        case .details(let details):
            DetailsBlock(details: details, style: style, marks: marks)
        case .p(let paragraph):
            let set =
                lead ? ProseStyle(size: style.size * 1.07, lineHeight: style.lineHeight, color: style.color) : style
            let words = Inline(
                palette: palette, style: set, marks: marks, cursor: marks.map { FindCursor($0.base) }, why: why,
                crew: crew, opensArtifacts: opensArtifacts)
            if let pieces = paragraphPieces(paragraph.c, isLight: palette.isLight) {
                PictureParagraph(pieces: pieces, inline: words, style: set, fading: fading)
            } else {
                Prose(text: words.string(paragraph.c).fading(fading, color: set.color), style: set)
            }
        case .img(let image):
            if let source = PictureSource(image, isLight: palette.isLight) {
                PictureStrip(items: [StripPicture(image: image, source: source, link: nil)])
            } else {
                Prose(text: inline.string(block), style: style)
            }
        default:
            Prose(text: inline.string(block), style: style)
        }
    }
}

/// A heading at its level's size against the text's: ## stands larger with room above; ### sets a leading number in
/// the list marker column and draws a closing italic run as a quiet aside.
private struct HeadingBlock: View {
    @Environment(\.whyChips) private var why
    @Environment(\.crew) private var crew
    @Environment(\.opensArtifacts) private var opensArtifacts
    let heading: MdElement.H
    let style: ProseStyle
    let palette: Palette
    var marks: Marks?
    var fading: Fading
    let first: Bool

    var body: some View {
        let level = heading.l
        let aside = level == 3
        let scale = headingScales[safe: level - 1]
        let size = scale.map { style.size * $0 } ?? style.size
        let set = ProseStyle(
            size: size, lineHeight: scale.map { _ in size * (aside ? 1.4 : 1.3) } ?? style.lineHeight,
            color: level >= 5 ? palette.inkDim : palette.ink)
        let tracking: CGFloat = level == 1 ? -0.33 : level == 2 ? -0.18 : aside ? -0.1 : 0
        let section = aside ? Self.sectionNumber(in: heading.c) : nil
        let bodyNodes = section?.nodes ?? heading.c
        let split = aside ? Self.splitTrailingAside(bodyNodes) : (title: bodyNodes, aside: [])
        let cursor = marks.map { FindCursor($0.base + (section?.skippedUtf16 ?? 0)) }
        let inline = Inline(
            palette: palette, style: set, marks: marks, cursor: cursor, why: why, crew: crew,
            opensArtifacts: opensArtifacts)
        let titleWords = Self.set(inline.string(split.title), font: Theme.ui(size, .semibold), tracking: tracking)
        let words =
            split.aside.isEmpty
            ? titleWords
            : titleWords + Self.quietAside(inline.string(split.aside), font: Theme.italic(size), ink: palette.inkDim)
        let drawn = words.fading(fading, color: set.color)
        Group {
            if let number = section?.number {
                HStack(alignment: .firstTextBaseline, spacing: 0) {
                    Text(String(format: "%02d", number))
                        .font(Theme.mono(12.5))
                        .foregroundStyle(palette.accent)
                        .frame(width: 22, alignment: .leading)
                    Prose(text: drawn, style: set)
                }
            } else {
                Prose(text: drawn, style: set)
            }
        }
        .padding(.top, first ? 0 : style.size * (headingRoom[safe: level - 1] ?? 0.4))
        .accessibilityAddTraits(.isHeader)
    }

    /// The heading's face and spacing on its prose; code and agent chips keep their own, and links their spacing.
    private static func set(_ words: AttributedString, font: Font, tracking: CGFloat) -> AttributedString {
        var out = words
        for run in words.runs where run[PillSpan.self] == nil && run.font != Theme.mono(12.5) {
            if run.font == nil { out[run.range].font = font }
            if run.link == nil { out[run.range].tracking = tracking }
        }
        return out
    }

    /// A level-three heading's closing italic words, set at regular weight in dim ink.
    private static func quietAside(_ words: AttributedString, font: Font, ink: Color) -> AttributedString {
        var out = words
        for run in words.runs where run[PillSpan.self] == nil && run.font != Theme.mono(12.5) {
            out[run.range].font = font
            if run.foregroundColor == nil { out[run.range].foregroundColor = ink }
        }
        return out
    }

    /// A level-three heading's leading `1. ` or `12. ` number, stripped from its text as a list's numbers are.
    private static func sectionNumber(in nodes: [MdNode]) -> (number: Int, nodes: [MdNode], skippedUtf16: Int)? {
        guard case .text(let first) = nodes.first else { return nil }
        let bytes = Array(first.utf8)
        let digits = bytes.prefix { $0 >= UInt8(ascii: "0") && $0 <= UInt8(ascii: "9") }.count
        guard digits == 1 || digits == 2 else { return nil }
        guard bytes.count >= digits + 2,
            bytes[digits] == UInt8(ascii: "."),
            bytes[digits + 1] == UInt8(ascii: " ")
        else { return nil }
        let numberText = String(decoding: bytes[..<digits], as: UTF8.self)
        guard let number = Int(numberText) else { return nil }
        var restStart = digits + 2
        while restStart < bytes.count && bytes[restStart] == UInt8(ascii: " ") { restStart += 1 }
        let title = String(decoding: bytes[restStart...], as: UTF8.self)
        guard !title.isEmpty || nodes.count > 1 else { return nil }
        let skippedUtf16 = first.utf16.count - title.utf16.count
        let stripped: [MdNode] = (title.isEmpty ? [] : [.text(title)]) + Array(nodes.dropFirst())
        return (number, stripped, skippedUtf16)
    }

    /// Splits closing italic nodes from a heading unless the whole heading is italic.
    private static func splitTrailingAside(_ nodes: [MdNode]) -> (title: [MdNode], aside: [MdNode]) {
        var end = nodes.count - 1
        while end >= 0 {
            if case .text(let text) = nodes[end], text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                end -= 1
            } else {
                break
            }
        }
        guard end >= 0 else { return (nodes, []) }
        var asideStart = end + 1
        while asideStart > 0 {
            if case .element(.em) = nodes[asideStart - 1] {
                asideStart -= 1
            } else {
                break
            }
        }
        guard asideStart <= end else { return (nodes, []) }
        let hasTitle = visibleText(Array(nodes[..<asideStart])).contains { !$0.isWhitespace }
        guard hasTitle else { return (nodes, []) }
        return (Array(nodes[..<asideStart]), Array(nodes[asideStart...]))
    }
}

/// Words set in the transcript's prose, selectable as the Mac's are.
struct Prose: View {
    @Environment(\.palette) private var palette
    @Environment(\.displayScale) private var scale
    let text: AttributedString
    let style: ProseStyle

    var body: some View {
        FileGlyph.text(text, ink: palette.inkDim, scale: scale)
            .font(style.font)
            .foregroundStyle(style.color)
            .lineSpacing(style.spacing)
            .pillRenderer(palette: palette)
            .frame(maxWidth: .infinity, alignment: .leading)
            .fixedSize(horizontal: false, vertical: true)
    }
}

private func isBlock(_ node: MdNode) -> Bool {
    guard case .element(let element) = node else { return false }
    switch element {
    case .p, .h, .quote, .ul, .ol, .pre, .hr, .table, .fndef, .details: return true
    default: return false
    }
}

/// An item's or a footnote's contents: runs of words as one line, blocks under them.
struct Contents: View {
    @Environment(\.whyChips) private var why
    @Environment(\.crew) private var crew
    @Environment(\.opensArtifacts) private var opensArtifacts
    let nodes: [MdNode]
    let style: ProseStyle
    let palette: Palette
    var marks: Marks?
    /// The find bar counts a line between each of these nodes, as between a quote's blocks.
    var separated = false
    var depth = 0
    var inQuote = false

    private enum Group {
        case words([MdNode], Int)
        case block(MdElement, Int)
    }

    private var groups: [Group] {
        let starts = marks.map { FindText.starts(nodes, separated: separated, top: false, at: $0.base) } ?? []
        var groups: [Group] = []
        for (index, node) in nodes.enumerated() {
            let start = starts.isEmpty ? 0 : starts[index]
            if isBlock(node), case .element(let element) = node {
                groups.append(.block(element, start))
            } else if case .words(var run, let from) = groups.last {
                run.append(node)
                groups[groups.count - 1] = .words(run, from)
            } else {
                groups.append(.words([node], start))
            }
        }
        return groups
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(Array(groups.enumerated()), id: \.offset) { _, group in
                switch group {
                case .words(let run, let start):
                    let words = Inline(
                        palette: palette, style: style, marks: marks?.from(start),
                        cursor: marks.map { _ in FindCursor(start) }, why: why, crew: crew,
                        opensArtifacts: opensArtifacts)
                    if let pieces = paragraphPieces(run, isLight: palette.isLight) {
                        PictureParagraph(pieces: pieces, inline: words, style: style)
                    } else {
                        Prose(text: words.string(run), style: style)
                    }
                case .block(let block, let start):
                    BlockView(
                        block: block, style: style, palette: palette, marks: marks?.from(start), depth: depth,
                        inQuote: inQuote)
                }
            }
        }
    }
}

private struct ListBlock: View {
    let items: [MdNode]
    /// The first item's number, for a numbered list.
    let first: Int?
    let style: ProseStyle
    let palette: Palette
    var marks: Marks?
    let depth: Int
    var inQuote = false

    var body: some View {
        let starts = marks.map { FindText.starts(items, separated: true, top: false, at: $0.base) } ?? []
        let visible: [(offset: Int, item: MdElement.Li)] = items.enumerated().compactMap { offset, node in
            guard case .element(.li(let item)) = node, hasVisibleContent(item.c) else { return nil }
            return (offset, item)
        }
        if !visible.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(visible.enumerated()), id: \.element.offset) { index, entry in
                    let item = entry.item
                    HStack(alignment: .firstTextBaseline, spacing: 6) {
                        if let checked = item.checked {
                            ZStack {
                                RoundedRectangle(cornerRadius: 4)
                                    .fill(checked ? palette.selected : .clear)
                                    .strokeBorder(checked ? palette.borderSelected : palette.borderStrong, lineWidth: 1)
                                if checked { IconView(icon: Icons.check, size: 11).foregroundStyle(palette.accent) }
                            }
                            .frame(width: 15, height: 15)
                            .alignmentGuide(.firstTextBaseline) { $0.height - 3 }
                            .accessibilityLabel(checked ? "done" : "not done")
                        } else if let first {
                            Text(String(format: "%02d", first + index))
                                .font(Theme.mono(11))
                                .foregroundStyle(palette.accent)
                                .frame(minWidth: 16, alignment: .leading)
                        } else {
                            Text("•")
                                .font(style.font)
                                .foregroundStyle(depth > 0 ? palette.inkDim : palette.accent)
                                .frame(width: 8, alignment: .center)
                        }
                        Contents(
                            nodes: item.c,
                            style: item.checked == true
                                ? ProseStyle(
                                    size: style.size, lineHeight: style.lineHeight, color: palette.tertiary,
                                    italic: style.italic) : style, palette: palette,
                            marks: starts.isEmpty ? nil : marks?.from(starts[entry.offset]), depth: depth + 1,
                            inQuote: inQuote)
                    }
                }
            }
        }
    }
}

private func isZeroWidth(_ scalar: UnicodeScalar) -> Bool {
    scalar == "\u{200B}" || scalar == "\u{200C}" || scalar == "\u{200D}" || scalar == "\u{FEFF}"
}

func hasVisibleContent(_ nodes: [MdNode]) -> Bool {
    nodes.contains(where: nodeHasVisibleContent)
}

private func nodeHasVisibleContent(_ node: MdNode) -> Bool {
    switch node {
    case .text(let text):
        return text.unicodeScalars.contains { !CharacterSet.whitespacesAndNewlines.contains($0) && !isZeroWidth($0) }
    case .element(let element):
        switch element {
        case .code(let code): return !code.v.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        case .pre(let pre): return !pre.v.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        case .br: return false
        case .hr, .table, .details, .img, .fnref: return true
        default: return hasVisibleContent(element.children ?? [])
        }
    }
}

func plainQuoteText(_ nodes: [MdNode]) -> String {
    plainNodes(nodes, between: "\n\n")
}

private func plainNodes(_ nodes: [MdNode], between: String) -> String {
    var blocks: [String] = []
    var inline = ""
    func flushInline() {
        let trimmed = inline.trimmingCharacters(in: .whitespacesAndNewlines)
        inline = ""
        if !trimmed.isEmpty { blocks.append(trimmed) }
    }
    for node in nodes {
        if !isBlock(node) {
            inline += plainInline(node)
            continue
        }
        flushInline()
        if case .element(let element) = node {
            let block = plainBlock(element)
            if !block.isEmpty { blocks.append(block) }
        }
    }
    flushInline()
    return blocks.joined(separator: between)
}

private func plainBlock(_ element: MdElement) -> String {
    switch element {
    case .ul(let list):
        return plainList(list.c, start: nil)
    case .ol(let list):
        return plainList(list.c, start: list.start ?? 1)
    case .pre(let pre):
        var text = pre.v
        while text.hasSuffix("\n") { text.removeLast() }
        return text
    case .table(let table):
        return tableSource(table)
    case .hr:
        return ""
    case .img(let image):
        return image.alt
    default:
        return plainNodes(element.children ?? [], between: "\n\n")
    }
}

private func plainList(_ items: [MdNode], start: Int?) -> String {
    var lines: [String] = []
    var visibleIndex = 0
    for node in items {
        guard case .element(.li(let item)) = node, hasVisibleContent(item.c) else { continue }
        let marker = start.map { "\($0 + visibleIndex). " } ?? "- "
        visibleIndex += 1
        let indent = String(repeating: " ", count: marker.count)
        let body = plainNodes(item.c, between: "\n")
        let bodyLines = body.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        let first = marker + (bodyLines.first ?? "")
        let rest = bodyLines.dropFirst().map { $0.isEmpty ? "" : indent + $0 }
        lines.append(([first] + rest).joined(separator: "\n"))
    }
    return lines.joined(separator: "\n")
}

private func plainInline(_ node: MdNode) -> String {
    switch node {
    case .text(let text):
        return text
    case .element(let element):
        switch element {
        case .code(let code): return code.v
        case .br: return "\n"
        case .fnref(let ref): return superscriptDigits(ref.n)
        case .img(let image): return image.alt
        case .a(let link):
            let words = link.c.map(plainInline).joined()
            let trimmed = words.trimmingCharacters(in: .whitespacesAndNewlines)
            var bare = link.href
            for scheme in ["https://", "http://", "mailto:"] {
                if bare.hasPrefix(scheme) { bare = String(bare.dropFirst(scheme.count)) }
            }
            if trimmed.isEmpty || trimmed == link.href || trimmed == bare { return link.href }
            return "\(words) (\(link.href))"
        default:
            return (element.children ?? []).map(plainInline).joined()
        }
    }
}

private func superscriptDigits(_ number: Int) -> String {
    let digits = Array("⁰¹²³⁴⁵⁶⁷⁸⁹")
    return String(
        String(number).compactMap { char in
            char.wholeNumberValue.flatMap { $0 >= 0 && $0 < digits.count ? digits[$0] : nil }
        })
}

private struct DetailsBlock: View {
    @Environment(\.palette) private var palette
    let details: MdElement.Details
    let style: ProseStyle
    var marks: Marks?
    @State private var open: Bool?

    var body: some View {
        let shown = open ?? (details.open == true)
        VStack(alignment: .leading, spacing: 8) {
            Button {
                open = !shown
            } label: {
                HStack(spacing: 6) {
                    IconView(icon: Icons.chevron, size: 10)
                        .foregroundStyle(palette.inkFaint)
                        .rotationEffect(.degrees(shown ? 90 : 0))
                    (details.summary.isEmpty ? Text("Details") : Text(verbatim: details.summary))
                        .font(Theme.ui(style.size, .semibold))
                        .foregroundStyle(palette.ink)
                }
            }
            .buttonStyle(.plain)
            .accessibilityValue(shown ? "expanded" : "collapsed")
            if shown || marks != nil {
                Contents(nodes: details.c, style: style, palette: palette, marks: marks, separated: true)
            }
        }
    }
}

/// A fence as the Mac draws it: one card headed by the file it shows, its folder quiet beside it, and a Copy pill,
/// then the code with its lines numbered, or a patch's rows tinted by sign with the changed words marked.
struct CodeBlock: View, Equatable {
    @Environment(\.palette) private var palette
    let lang: String
    /// The file the block shows, when its fence names one.
    let name: String?
    let text: String

    nonisolated static func == (a: CodeBlock, b: CodeBlock) -> Bool {
        a.lang == b.lang && a.name == b.name && a.text == b.text
    }

    private static let shells: Set = [
        "console", "terminal", "shell-session", "shellsession", "sh-session", "fish", "nu", "ksh", "csh", "tcsh",
    ]
    private static let commands: Set = ["sh", "bash", "zsh", "shell"]

    /// What a block without a file name is called, and whether its lines are numbered: commands to type are a Terminal.
    private static func title(_ lang: String, _ code: String) -> (title: String, numbered: Bool) {
        let lower = lang.lowercased()
        let typed = lang.isEmpty ? code.hasPrefix("$ ") : shells.contains(lower) || commands.contains(lower)
        return typed ? (String(localized: "Terminal"), false) : (lang.isEmpty ? String(localized: "Code") : lang, true)
    }

    var body: some View {
        let code = text.hasSuffix("\n") ? String(text.dropLast()) : text
        let named =
            name.map { (title: $0, numbered: true) } ?? Self.title(lang.removingPercentEncoding ?? lang, code)
        let cut = name?.lastIndex(of: "/").flatMap { $0 > named.title.startIndex ? $0 : nil }
        let folder = cut.map { String(named.title[..<$0]) }
        let file = cut.map { String(named.title[named.title.index(after: $0)...]) } ?? named.title
        let lines =
            named.numbered && code.contains("\n")
            ? code.split(separator: "\n", omittingEmptySubsequences: false).count : 0
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                IconView(icon: named.numbered ? Icons.file : Icons.terminal, size: 13).foregroundStyle(palette.inkFaint)
                Text(file).font(Theme.ui(12, .medium)).foregroundStyle(palette.ink).lineLimit(1)
                    .layoutPriority(1)
                if let folder {
                    Text(folder).font(Theme.ui(11.5)).foregroundStyle(palette.inkFaint).lineLimit(1)
                        .truncationMode(.head)
                }
                Spacer(minLength: 0)
                CopyButton(value: code, label: String(localized: "code"), worded: true)
            }
            .padding(.leading, 14)
            .padding(.trailing, 8)
            .frame(height: 38)
            if let patch = DiffText.fenced(text, lang.isEmpty ? nil : lang) {
                DiffRows(lines: patch, numbered: false)
            } else {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(alignment: .top, spacing: 16) {
                        if lines > 0 {
                            Text((1...lines).map { String($0) }.joined(separator: "\n"))
                                .multilineTextAlignment(.trailing)
                                .foregroundStyle(palette.inkFaint.mixed(with: palette.raised, 0.5))
                                .frame(width: 24, alignment: .trailing)
                        }
                        Text(code).foregroundStyle(palette.ink).fixedSize()
                    }
                    .font(Theme.mono(12))
                    .lineSpacing(20 - 12 * 1.32)
                    .padding(.leading, lines > 0 ? 0 : 16)
                    .padding(.trailing, 16)
                    .padding(.bottom, 14)
                }
            }
        }
        .background(palette.raised)
        .clipShape(RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(palette.border, lineWidth: 1))
    }
}

/// The marks the Mac puts before a link to these services, from its own icons.
enum ServiceMark {
    private static let services: [([String], String)] = [
        (["github.com"], "IconGithub"),
        (["bitbucket.org"], "IconBitbucket"),
        (["atlassian.net"], "IconJira"),
        (["gitlab.com"], "IconGitlab"),
        (["codeberg.org"], "IconForgejo"),
        (["gitea.com"], "IconGitea"),
        (["linear.app"], "IconLinear"),
        (["vercel.com", "vercel.app"], "IconVercel"),
        (["slack.com"], "IconSlack"),
        (["aws.amazon.com", "amazonaws.com"], "IconAws"),
        (["grok.com"], "IconGrok"),
        (["apple.com"], "IconApple"),
        (["play.google.com"], "IconGoogleplay"),
    ]

    /// The name of the mark of the service a web link leads to.
    static func of(_ url: URL) -> String? {
        guard let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https",
            let host = url.host?.lowercased()
        else { return nil }
        return services.first { service in service.0.contains { host == $0 || host.hasSuffix(".\($0)") } }?.1
    }
}

/// A table sized from its text up front, scrolling sideways in its own box when it is wider than the screen.
private struct TableBlock: View {
    @Environment(\.palette) private var palette
    @Environment(\.displayScale) private var scale
    @Environment(\.whyChips) private var why
    @Environment(\.crew) private var crew
    @Environment(\.opensArtifacts) private var opensArtifacts
    let table: MdElement.Table
    let style: ProseStyle

    private static let cellChar: CGFloat = 7.4
    /// A heading cell is set in spaced capitals, wider than the rows' text.
    private static let headChar: CGFloat = 9
    private static let cellPad: CGFloat = 20
    private static let copyRoom: CGFloat = 28

    private var widths: [CGFloat] {
        table.align.indices.map { column in
            var width = CGFloat(visibleText(table.head?[safe: column] ?? []).count) * Self.headChar
            for row in table.rows {
                width = max(width, CGFloat(visibleText(row[safe: column] ?? []).count) * Self.cellChar)
            }
            let room = column == table.align.count - 1 ? Self.copyRoom : 0
            return min(240, max(56, width.rounded(.up) + Self.cellPad)) + room
        }
    }

    var body: some View {
        let widths = widths
        ScrollView(.horizontal, showsIndicators: false) {
            VStack(alignment: .leading, spacing: 0) {
                if let head = table.head {
                    row(head, widths: widths, head: true)
                        .background(palette.active)
                        .overlay(alignment: .bottom) { Rectangle().fill(palette.borderStrong).frame(height: 1) }
                }
                ForEach(Array(table.rows.enumerated()), id: \.offset) { index, cells in
                    row(cells, widths: widths, head: false)
                        .overlay(alignment: .bottom) {
                            if index < table.rows.count - 1 { Rectangle().fill(palette.border).frame(height: 1) }
                        }
                }
            }
        }
        .overlay(alignment: .topTrailing) {
            CopyButton(value: tableSource(table), label: String(localized: "table"), size: 12).background(
                palette.raised
            ).padding(3)
        }
        .clipShape(RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(palette.border, lineWidth: 1))
    }

    private func row(_ cells: [[MdNode]], widths: [CGFloat], head: Bool) -> some View {
        HStack(alignment: .top, spacing: 0) {
            ForEach(Array(widths.enumerated()), id: \.offset) { column, width in
                let nodes = cells[safe: column] ?? []
                let set =
                    head
                    ? ProseStyle(size: 12, lineHeight: 19, color: palette.secondary)
                    : ProseStyle(size: 13.5, lineHeight: 19, color: style.color)
                let words =
                    head
                    ? AttributedString(visibleText(nodes).uppercased())
                    : Inline(
                        palette: palette, style: set, why: why, crew: crew, opensArtifacts: opensArtifacts
                    ).string(nodes)
                FileGlyph.text(words, ink: palette.inkDim, scale: scale)
                    .font(head ? Theme.ui(12, .semibold) : set.font)
                    .tracking(head ? 0.6 : 0)
                    .foregroundStyle(set.color)
                    .lineSpacing(set.spacing)
                    .pillRenderer(palette: palette)
                    .multilineTextAlignment(alignment(column))
                    .frame(width: width - 20, alignment: frameAlignment(column))
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .padding(.trailing, head && column == widths.count - 1 ? Self.copyRoom : 0)
                    .overlay(alignment: .trailing) {
                        if column < widths.count - 1 { Rectangle().fill(palette.border).frame(width: 1) }
                    }
            }
        }
    }

    private func alignment(_ column: Int) -> TextAlignment {
        switch table.align[safe: column] ?? nil {
        case .center: .center
        case .right: .trailing
        default: .leading
        }
    }

    private func frameAlignment(_ column: Int) -> Alignment {
        switch table.align[safe: column] ?? nil {
        case .center: .center
        case .right: .trailing
        default: .leading
        }
    }
}

/// The table written back as markdown, so it pastes into a doc or another agent as a table.
func tableSource(_ table: MdElement.Table) -> String {
    func inline(_ node: MdNode) -> String {
        switch node {
        case .text(let text): return text.replacingOccurrences(of: "|", with: "\\|")
        case .element(let element):
            switch element {
            case .code(let code): return "`\(code.v.replacingOccurrences(of: "|", with: "\\|"))`"
            case .strong(let e): return "**\(inlines(e.c))**"
            case .em(let e): return "*\(inlines(e.c))*"
            case .del(let e): return "~~\(inlines(e.c))~~"
            case .a(let e): return "[\(inlines(e.c))](\(e.href))"
            case .img(let e): return "![\(e.alt)](\(e.src))"
            case .br: return "<br>"
            case .fnref(let e): return "[^\(e.n)]"
            default: return element.children.map(inlines) ?? ""
            }
        }
    }
    func inlines(_ nodes: [MdNode]) -> String { nodes.map(inline).joined() }
    func row(_ cells: [[MdNode]]) -> String { "| " + cells.map(inlines).joined(separator: " | ") + " |" }
    let rule = table.align.map { align in
        switch align {
        case .center: ":---:"
        case .right: "---:"
        case .left: ":---"
        default: "---"
        }
    }
    let head = table.head ?? table.align.map { _ in [] }
    return ([row(head), "| " + rule.joined(separator: " | ") + " |"] + table.rows.map(row)).joined(separator: "\n")
}

extension Array {
    subscript(safe index: Int) -> Element? { indices.contains(index) ? self[index] : nil }
}

/// The glyph a file or a service the transcript names wears before its words, as the Mac's file refs and links do.
enum FileGlyph: AttributedStringKey {
    struct Glyph: Hashable, Sendable {
        /// An icon's name, as `Icons.named` takes it.
        let icon: String
        let size: CGFloat
        /// The colour drawn into a mark that keeps its own; nil takes the line's ink.
        let tint: Color?
        /// An agent's own mark, drawn in place of the icon.
        var agent: Crew.Named?
        /// Cache key for a rounded image thumbnail drawn in place of the icon.
        var thumbKey: String?
        /// Clear room before and after the icon, which a chip's box draws behind.
        var lead: CGFloat = 0
        var trail: CGFloat = 0
    }

    typealias Value = Glyph
    static let name = "sikemux.fileGlyph"

    /// A place for the file glyph inside a run of words, drawn by `text`.
    static func mark(size: CGFloat) -> AttributedString {
        mark(icon: "IconFile", size: size, tint: nil)
    }

    /// A place for the icon `icon` inside a run of words, drawn in its own colours with `tint` for the rest.
    static func mark(
        icon: String, size: CGFloat, tint: Color?, lead: CGFloat = 0, trail: CGFloat = 0
    ) -> AttributedString {
        var mark = AttributedString("\u{FFFC}")
        mark[FileGlyph.self] = Glyph(icon: icon, size: size, tint: tint, lead: lead, trail: trail)
        return mark
    }

    /// A place for `width` of clear room inside a run of words, as a chip's box keeps after its name.
    static func space(_ width: CGFloat) -> AttributedString {
        var mark = AttributedString("\u{FFFC}")
        mark[FileGlyph.self] = Glyph(icon: "", size: 1, tint: .clear, lead: width)
        return mark
    }

    /// A place for `agent`'s own mark inside a run of words.
    static func agent(_ agent: Crew.Named, accent: Color, size: CGFloat) -> AttributedString {
        var mark = AttributedString("\u{FFFC}")
        mark[FileGlyph.self] = Glyph(icon: "", size: size, tint: accent, agent: agent)
        return mark
    }

    /// A place for a rounded thumbnail image inside a run of words.
    @MainActor static func thumbnail(key: String, image: UIImage, size: CGFloat) -> AttributedString {
        if thumbnails.count > 128 { thumbnails.removeAll() }
        thumbnails[key] = image
        var mark = AttributedString("\u{FFFC}")
        mark[FileGlyph.self] = Glyph(icon: "", size: size, tint: .clear, thumbKey: key)
        return mark
    }

    /// The words as one `Text`, with each glyph's place drawn as its icon and each `PillSpan` tagged for rounded rendering.
    @MainActor static func text(_ words: AttributedString, ink: Color, scale: CGFloat) -> Text {
        let hasSpecial = words.runs.contains { $0[FileGlyph.self] != nil || $0[PillSpan.self] != nil }
        guard hasSpecial else { return Text(words) }
        var out = Text("")
        for run in words.runs {
            let pill = run[PillSpan.self]
            if let glyph = run[FileGlyph.self], let image = image(glyph, scale: scale) {
                let drawn =
                    glyph.tint == nil
                    ? Text(Image(uiImage: image).renderingMode(.template)).foregroundStyle(ink)
                    : Text(Image(uiImage: image).renderingMode(.original))
                let shifted = drawn.baselineOffset(glyph.thumbKey != nil || glyph.agent != nil ? -2.5 : -1.5)
                if #available(iOS 18.0, *), let pill {
                    out = Text("\(out)\(shifted.customAttribute(PillAttribute(pill: pill)))")
                } else {
                    out = Text("\(out)\(shifted)")
                }
            } else {
                var segment = AttributedString(words[run.range])
                if #available(iOS 18.0, *), let pill {
                    segment.backgroundColor = nil
                    out = Text("\(out)\(Text(segment).customAttribute(PillAttribute(pill: pill)))")
                } else {
                    out = Text("\(out)\(Text(segment))")
                }
            }
        }
        return out
    }

    private struct Drawn: Hashable {
        let glyph: Glyph
        let scale: CGFloat
    }

    @MainActor private static var drawn: [Drawn: UIImage] = [:]
    @MainActor private static var thumbnails: [String: UIImage] = [:]

    @MainActor private static func image(_ glyph: Glyph, scale: CGFloat) -> UIImage? {
        let key = Drawn(glyph: glyph, scale: scale)
        if let found = drawn[key] { return found }
        let renderer: ImageRenderer<AnyView>
        if let thumbKey = glyph.thumbKey, let thumb = thumbnails[thumbKey] {
            renderer = ImageRenderer(
                content: AnyView(
                    Image(uiImage: thumb)
                        .resizable()
                        .scaledToFill()
                        .frame(width: glyph.size, height: glyph.size)
                        .clipShape(RoundedRectangle(cornerRadius: 3, style: .continuous))
                )
            )
        } else if let agent = glyph.agent {
            renderer = ImageRenderer(
                content: AnyView(NamedMark(agent: agent, accent: glyph.tint ?? .black, size: glyph.size)))
        } else if let icon = Icons.named(glyph.icon) {
            renderer = ImageRenderer(
                content: AnyView(
                    IconView(icon: icon, size: glyph.size).foregroundStyle(glyph.tint ?? .black)
                        .padding(.leading, glyph.lead).padding(.trailing, glyph.trail)))
        } else {
            guard glyph.lead + glyph.trail > 0 else { return nil }
            renderer = ImageRenderer(
                content: AnyView(Color.clear.frame(width: glyph.lead + glyph.trail, height: 1)))
        }
        renderer.scale = scale
        guard let image = renderer.uiImage else { return nil }
        let shown = glyph.tint == nil ? image.withRenderingMode(.alwaysTemplate) : image
        drawn[key] = shown
        return shown
    }
}
