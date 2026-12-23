import SwiftUI
import UIKit

/// What a chip says and which glyph it wears, matching desktop's `attach.rs`.
enum PillWords {
    private static let wokenURI = "sikemux://woken/"

    static func words(kind: SentChipKind, label: String) -> (key: String, title: String?) {
        switch kind {
        case .image:
            return (label.replacingOccurrences(of: "#", with: ""), nil)
        case .issue, .pull:
            return splitTracked(label)
        case .agent:
            return (label, nil)
        default:
            return (stripSign(label), nil)
        }
    }

    static func words(tokenId: String, label: String) -> (key: String, title: String?) {
        if tokenId.hasPrefix(Mentions.image) {
            return (label.replacingOccurrences(of: "#", with: ""), nil)
        }
        if tokenId.hasPrefix(Mentions.tracked) {
            return splitTracked(label)
        }
        if tokenId.hasPrefix(Mentions.agent) {
            return (label, nil)
        }
        return (stripSign(label), nil)
    }

    static func icon(for kind: SentChipKind) -> String {
        switch kind {
        case .image: "IconImage"
        case .agent: "IconAgent"
        case .command: "IconBolt"
        case .skill: "IconBook"
        case .reply: "IconReply"
        case .chat: "IconMessage"
        case .issue: "IconIssue"
        case .pull: "IconPullRequest"
        case .folder: "IconFolder"
        default: "IconFile"
        }
    }

    static func icon(forTokenId id: String) -> String {
        if id.hasPrefix(Mentions.image) { return "IconImage" }
        if id.hasPrefix(Mentions.agent) { return "IconAgent" }
        if id.hasPrefix("command:") { return "IconBolt" }
        if id.hasPrefix(Mentions.skill) { return "IconBook" }
        if id.hasPrefix("sikemux://reply/") { return "IconReply" }
        if id.hasPrefix(Mentions.earlier) { return "IconMessage" }
        if id.hasPrefix(Mentions.tracked) {
            return id.dropFirst(Mentions.tracked.count).hasPrefix("pull") ? "IconPullRequest" : "IconIssue"
        }
        if id.hasPrefix(Mentions.folder) { return "IconFolder" }
        return "IconFile"
    }

    static func agentId(from carried: String?) -> String? {
        guard let carried, !carried.isEmpty else { return nil }
        if carried.hasPrefix(WireURIs.agentURI) { return String(carried.dropFirst(WireURIs.agentURI.count)) }
        if carried.hasPrefix(wokenURI) { return String(carried.dropFirst(wokenURI.count)) }
        return carried
    }

    private static func splitTracked(_ label: String) -> (key: String, title: String?) {
        guard let space = label.firstIndex(of: " ") else { return (label, nil) }
        let key = String(label[..<space])
        let rawTitle = String(label[label.index(after: space)...])
        if let range = rawTitle.range(of: ": ") {
            let prefix = rawTitle[..<range.lowerBound]
            if prefix.count <= 24 && !prefix.contains(" ") {
                let rest = String(rawTitle[range.upperBound...])
                return (key, rest.isEmpty ? nil : rest)
            }
        }
        return (key, rawTitle.isEmpty ? nil : rawTitle)
    }

    private static func stripSign(_ label: String) -> String {
        guard let first = label.first, "@+/$".contains(first) else { return label }
        return String(label.dropFirst())
    }
}

/// Marks runs inside an `AttributedString` that belong to one inline rounded pill.
enum PillSpan: AttributedStringKey {
    struct Value: Hashable, Sendable {
        var id: String
        /// A file's chip: a lifted box with an edge, where other pills are a soft fill behind their words.
        var boxed = false
    }

    static let name = "sikemux.pillSpan"

    static func wrap(
        _ content: AttributedString, id: String = UUID().uuidString, boxed: Bool = false
    ) -> AttributedString {
        var wrapped = content
        wrapped[PillSpan.self] = Value(id: id, boxed: boxed)
        return wrapped
    }
}

@available(iOS 18.0, *)
struct PillAttribute: TextAttribute {
    let pill: PillSpan.Value
}

/// Draws one rounded pill behind consecutive inline runs sharing the same `PillAttribute`.
@available(iOS 18.0, *)
struct PillTextRenderer: TextRenderer {
    let palette: Palette
    private let cornerRadius: CGFloat = Radius.control * 0.5

    /// A file's box stands taller than a line of small words, so a layer the words are drawn into keeps room for it.
    var displayPadding: EdgeInsets { EdgeInsets(top: 4, leading: 0, bottom: 4, trailing: 0) }

    func draw(layout: Text.Layout, in ctx: inout GraphicsContext) {
        for line in layout {
            let baseline = line.typographicBounds.origin.y
            var group: PillSpan.Value?
            var groupRect = CGRect.null
            let flush = { (context: inout GraphicsContext) in
                guard let pill = group, !groupRect.isNull else { return }
                if pill.boxed {
                    let box = PathChip.box(from: groupRect.minX, to: groupRect.maxX, baseline: baseline)
                    context.fill(
                        Path(roundedRect: box, cornerRadius: 5, style: .continuous), with: .color(palette.raised))
                    context.stroke(
                        Path(roundedRect: box.insetBy(dx: 0.5, dy: 0.5), cornerRadius: 4.5, style: .continuous),
                        with: .color(palette.borderStrong), lineWidth: 1)
                } else {
                    context.fill(
                        Path(
                            roundedRect: groupRect.insetBy(dx: -1.5, dy: -1.5), cornerRadius: cornerRadius,
                            style: .continuous),
                        with: .color(palette.active)
                    )
                }
                group = nil
                groupRect = .null
            }
            for run in line {
                if let pill = run[PillAttribute.self]?.pill {
                    if pill == group {
                        groupRect = groupRect.union(run.typographicBounds.rect)
                    } else {
                        flush(&ctx)
                        group = pill
                        groupRect = run.typographicBounds.rect
                    }
                } else {
                    flush(&ctx)
                }
            }
            flush(&ctx)
            for run in line {
                ctx.draw(run)
            }
        }
    }
}

extension View {
    @ViewBuilder
    func pillRenderer(palette: Palette) -> some View {
        if #available(iOS 18.0, *) {
            self.textRenderer(PillTextRenderer(palette: palette))
        } else {
            self
        }
    }
}

/// A file the prose names, as one chip that moves to the next line whole: its icon, then its name, in a lifted box.
/// The words around it could break after the icon and at every `/` and `-` of the path, each piece with a fill of its
/// own, so the chip is its name alone with every such place closed.
enum PathChip {
    /// The box's left edge to the icon, the icon to the name, and the name to the right edge, edges counted in.
    private static let lead: CGFloat = 6
    private static let gap: CGFloat = 5
    private static let trail: CGFloat = 8
    /// The most letters a name keeps. A chip wider than its line would be split by it, so this fits the narrowest
    /// line a phone sets prose on.
    private static let longest = 34
    private static let joiner: Character = "\u{2060}"

    static func run(_ written: String, href: String, palette: Palette) -> AttributedString {
        var name = AttributedString(unbroken(cut(self.name(written))))
        name.font = Theme.mono(12)
        name.foregroundColor = palette.ink
        // Before iOS 18 nothing draws the box, and the name stands on a flat lift.
        name.backgroundColor = palette.raised
        name.link = TranscriptLink.file(href, shown: true)
        let icon = FileGlyph.mark(
            icon: written.hasSuffix("/") ? "IconFolder" : "IconFile", size: 12, tint: palette.tertiary, lead: lead,
            trail: gap)
        return PillSpan.wrap(icon + name + FileGlyph.space(trail), id: "file:\(href)", boxed: true)
    }

    /// The box behind a chip whose runs span `from` to `to` on a line: 21 high and centred on the chip's icon, which
    /// sits 1.5 under the baseline.
    static func box(from: CGFloat, to: CGFloat, baseline: CGFloat) -> CGRect {
        CGRect(x: from, y: baseline - 15, width: to - from, height: 21)
    }

    /// The file's own name, without the folders it sits in; a folder keeps its closing slash.
    private static func name(_ written: String) -> String {
        var end = written.endIndex
        while end > written.startIndex, written[written.index(before: end)] == "/" {
            end = written.index(before: end)
        }
        guard let slash = written[..<end].lastIndex(of: "/") else { return written }
        return String(written[written.index(after: slash)...])
    }

    private static func cut(_ name: String) -> String {
        name.count > longest ? "\(name.prefix(longest - 1))…" : name
    }

    /// The name with every place a line could break closed, its two ends too, so the icon before it and the room after
    /// it stay with it.
    private static func unbroken(_ name: String) -> String {
        var out = String(joiner)
        var last: Character?
        for letter in name {
            if let last, !(wordy(last) && wordy(letter)) { out.append(joiner) }
            out.append(letter)
            last = letter
        }
        out.append(joiner)
        return out
    }

    private static func wordy(_ letter: Character) -> Bool {
        letter.isASCII && (letter.isLetter || letter.isNumber)
    }
}

/// What a tapped chip opens: the whole path its name stands for, and a way to take it along.
struct PathSheet: View {
    @Environment(\.palette) private var palette
    let path: String
    let onClose: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(verbatim: path).font(Theme.mono(13)).lineSpacing(4).foregroundStyle(palette.ink)
                .textSelection(.enabled)
                .padding(.horizontal, 6)
            MenuItem(icon: Icons.copy, label: "Copy path") {
                UIPasteboard.general.string = path
                Haptics.success()
                onClose()
            }
        }
        .padding(.top, 4)
        .padding(.bottom, 4)
    }
}

/// Renders a desktop-style rounded pill into a crisp `UIImage` for UIKit `NSTextAttachment` composer pills.
@MainActor
enum InlinePillImage {
    struct Spec {
        let key: String
        let title: String?
        let icon: String
        let agent: Crew.Named?
        let thumbnail: UIImage?
        let palette: Palette
        let scale: CGFloat
    }

    static func render(_ spec: Spec) -> UIImage? {
        let view = HStack(spacing: 5) {
            Group {
                if let thumb = spec.thumbnail {
                    Image(uiImage: thumb)
                        .resizable()
                        .scaledToFill()
                        .frame(width: 14, height: 14)
                        .clipShape(RoundedRectangle(cornerRadius: 3, style: .continuous))
                } else if let agent = spec.agent {
                    NamedMark(agent: agent, accent: spec.palette.accent, size: 14)
                } else if let icon = Icons.named(spec.icon) {
                    IconView(icon: icon, size: 12).foregroundStyle(spec.palette.tertiary)
                }
            }
            .frame(width: 15, height: 15)
            Text(spec.key)
                .font(Theme.ui(13, .medium))
                .foregroundStyle(spec.palette.ink)
                .lineLimit(1)
            if let title = spec.title, !title.isEmpty {
                Text(title)
                    .font(Theme.ui(13))
                    .foregroundStyle(spec.palette.secondary)
                    .lineLimit(1)
            }
        }
        .padding(.leading, 4)
        .padding(.trailing, 6)
        .frame(height: 20)
        .frame(maxWidth: 240)
        .fixedSize(horizontal: true, vertical: true)
        .background(
            spec.palette.active,
            in: RoundedRectangle(cornerRadius: Radius.control * 0.5, style: .continuous)
        )
        let renderer = ImageRenderer(content: view)
        renderer.scale = spec.scale
        return renderer.uiImage
    }
}
