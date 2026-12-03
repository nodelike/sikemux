import SwiftUI

extension Palette {
    /// The person's bubble: the accent warmed toward the ink, laid faintly over the sunken ground and opaque, as the
    /// Mac fills it, so a pane picture never shows through.
    var bubbleFill: Color { accent.mixed(with: ink, 0.25).mixed(with: sunken, 0.1) }
}

enum Bubble {
    static let radius: CGFloat = 16
    static let tail: CGFloat = 6

    static let mine = UnevenRoundedRectangle(
        topLeadingRadius: radius, bottomLeadingRadius: radius, bottomTrailingRadius: tail, topTrailingRadius: radius)
    static let theirs = UnevenRoundedRectangle(
        topLeadingRadius: radius, bottomLeadingRadius: tail, bottomTrailingRadius: radius, topTrailingRadius: radius)
}

extension View {
    /// The words of a message in a bubble, the person's or someone else's.
    func sentWords(_ palette: Palette) -> some View {
        font(Theme.ui(14)).lineSpacing(22 - 14 * 1.22).foregroundStyle(palette.ink)
    }

    /// The person's bubble: no border unless it failed to send, its tail at the bottom right.
    func mineBubble(_ palette: Palette, failed: Bool = false) -> some View {
        padding(.vertical, 10).padding(.horizontal, 14)
            .background(Bubble.mine.fill(palette.bubbleFill))
            .overlay { if failed { Bubble.mine.strokeBorder(palette.danger, lineWidth: 1) } }
    }

    /// What someone else said to the person: a bordered bubble with its tail at the bottom left.
    func theirBubble(_ palette: Palette) -> some View {
        padding(.vertical, 10).padding(.horizontal, 14)
            .background(Bubble.theirs.fill(palette.composer))
            .overlay(Bubble.theirs.strokeBorder(palette.border.opacity(0.8), lineWidth: 1))
    }

    /// At most `share` of the transcript's width, at the right like the person's own messages.
    func sentWidth(_ share: CGFloat = 0.84, alignment: Alignment = .trailing) -> some View {
        containerRelativeFrame(.horizontal, alignment: alignment) { width, _ in width * share }
    }
}

struct LetterFrame<Content: View>: View {
    @Environment(\.palette) private var palette
    var separated = false
    @ViewBuilder let content: () -> Content

    var body: some View {
        let rule = palette.ink.opacity(0.14)
        VStack(alignment: .leading, spacing: 0) {
            if separated {
                Rectangle().fill(rule).frame(height: 1).padding(.bottom, 8)
            }
            content()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.leading, 12)
        .padding(.vertical, 2)
        .overlay(alignment: .leading) {
            Rectangle().fill(rule).frame(width: 1)
        }
        .padding(.leading, 4)
    }
}

struct From<Who: View, Content: View>: View {
    @Environment(\.palette) private var palette
    var at: Int?
    var separated = false
    @ViewBuilder let who: () -> Who
    @ViewBuilder let content: () -> Content

    var body: some View {
        LetterFrame(separated: separated) {
            VStack(alignment: .leading, spacing: 4) {
                head
                content()
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var head: some View {
        HStack(spacing: 8) {
            who()
            Spacer(minLength: 0)
            if let at {
                Text(ChatWords.clock(at)).font(Theme.ui(11.5)).monospacedDigit().foregroundStyle(palette.inkFaint)
                    .padding(.leading, 8)
            }
        }
        .frame(minHeight: 22)
    }
}
