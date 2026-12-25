import SwiftUI

/// Renders one line of call markdown using Sikemux's code chips, link styling, service marks and `@Agent` pills.
struct CallMarksText: View {
    @Environment(\.palette) private var palette
    @Environment(\.displayScale) private var scale
    let line: String
    let strong: Color
    let size: CGFloat
    var weight: Font.Weight = .regular
    var tracking: CGFloat = 0
    var lineSpacing: CGFloat = 0
    let color: Color
    let crew: Crew?
    var maxLines: Int? = nil

    var body: some View {
        FileGlyph.text(
            CallMarks.line(line, strong: strong, palette: palette, crew: crew, size: size),
            ink: palette.inkDim, scale: scale
        )
        .font(Theme.ui(size, weight))
        .tracking(tracking)
        .lineSpacing(lineSpacing)
        .foregroundStyle(color)
        .lineLimit(maxLines)
        .truncationMode(.tail)
        .pillRenderer(palette: palette)
        .fixedSize(horizontal: false, vertical: true)
    }
}

/// Draws a call's markdown as the Mac's ask sheet does.
enum CallMarks {
    /// One line of a call's words with its bold, italics, code chips, links and `@Agent` pills drawn; a list item gets
    /// its bullet.
    static func line(_ line: String, strong: Color, palette: Palette, crew: Crew?, size: CGFloat) -> AttributedString {
        let (bullet, parsed) = CallLine.parsed(line)
        let linkInk = palette.accent.mixed(with: palette.ink, 0.5)
        var out = AttributedString(bullet)
        for run in parsed.runs {
            let segmentText = String(parsed[run.range].characters)
            let intent = run.inlinePresentationIntent ?? []
            if intent.contains(.code) {
                if segmentText.hasPrefix("@"), let parts = crew?.split(segmentText), parts.count == 1,
                    let agent = parts[0].agent
                {
                    out += AgentChip.run(agent, palette: palette, size: size)
                } else {
                    var chip = AttributedString(segmentText)
                    chip.font = Theme.mono(max(11.5, size - 2))
                    chip.foregroundColor = palette.accent
                    chip.backgroundColor = palette.accentSoft
                    out += chip
                }
                continue
            }
            if let url = run.link {
                var linked = AttributedString(segmentText)
                linked.foregroundColor = linkInk
                linked.underlineStyle = Text.LineStyle(pattern: .solid, color: linkInk.opacity(0.4))
                if let mark = CallLine.mark(url) {
                    linked = FileGlyph.mark(icon: mark, size: 12, tint: linkInk) + AttributedString(" ") + linked
                }
                linked.link = url
                out += linked
                continue
            }
            if let crew, segmentText.contains("@") {
                for (words, agent) in crew.split(segmentText) {
                    if let agent {
                        out += AgentChip.run(agent, palette: palette, size: size)
                    } else {
                        out += styled(words, intent: intent, strong: strong, palette: palette, size: size)
                    }
                }
            } else {
                out += styled(segmentText, intent: intent, strong: strong, palette: palette, size: size)
            }
        }
        return out
    }

    private static func styled(
        _ words: String, intent: InlinePresentationIntent, strong: Color, palette: Palette, size: CGFloat
    ) -> AttributedString {
        var run = AttributedString(words)
        if intent.contains(.stronglyEmphasized) {
            run.font = Theme.ui(size, .semibold)
            run.foregroundColor = strong
        } else if intent.contains(.emphasized) {
            run.font = Theme.italic(size)
        }
        if intent.contains(.strikethrough) {
            run.strikethroughStyle = .single
            run.foregroundColor = palette.tertiary
        }
        return run
    }
}

extension View {
    /// Opens the artifacts and agents a call's words link to on its own host; other links go to the phone.
    func opensCallLinks(
        core: String, leaving: @escaping () -> Void = {}, failed: @escaping (Failure) -> Void
    ) -> some View {
        environment(
            \.openURL,
            OpenURLAction { url in
                if let page = ArtifactLink.page(url) {
                    Haptics.tap()
                    leaving()
                    Router.shared.push(.artifact(core: core, id: page))
                    return .handled
                }
                if let agent = AgentChip.agent(url) {
                    leaving()
                    AgentChat.open(core: core, agent: agent, failed: failed)
                    return .handled
                }
                return .systemAction
            }
        )
    }
}
