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
    typealias Value = String
    static let name = "sikemux.pillSpan"

    static func wrap(_ content: AttributedString, id: String = UUID().uuidString) -> AttributedString {
        var wrapped = content
        wrapped[PillSpan.self] = id
        return wrapped
    }
}

@available(iOS 18.0, *)
struct PillAttribute: TextAttribute {
    let id: String
}

/// Draws a single unified rounded pill behind consecutive inline runs sharing the same `PillAttribute`.
@available(iOS 18.0, *)
struct PillTextRenderer: TextRenderer {
    let fill: Color
    private let cornerRadius: CGFloat = Radius.control * 0.5

    func draw(layout: Text.Layout, in ctx: inout GraphicsContext) {
        for line in layout {
            var groupId: String?
            var groupRect = CGRect.null
            let flush = { (context: inout GraphicsContext) in
                guard groupId != nil, !groupRect.isNull else { return }
                let pill = groupRect.insetBy(dx: -1.5, dy: -1.5)
                context.fill(
                    Path(roundedRect: pill, cornerRadius: cornerRadius, style: .continuous),
                    with: .color(fill)
                )
                groupId = nil
                groupRect = .null
            }
            for run in line {
                if let tag = run[PillAttribute.self]?.id {
                    if tag == groupId {
                        groupRect = groupRect.union(run.typographicBounds.rect)
                    } else {
                        flush(&ctx)
                        groupId = tag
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
            self.textRenderer(PillTextRenderer(fill: palette.active))
        } else {
            self
        }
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
