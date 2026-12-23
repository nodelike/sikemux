import SwiftUI

/// Renders an agent thinking block according to `ChatDetail`:
/// - `Quiet`: left-bordered thought prose when unfolded from `Worked for Ns` or live activity.
/// - `Compact` / `Full`: 1-line collapsible fold with a 1-line preview (`defaultOpen` in `Full`).
struct ThoughtBlock: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let id: String
    let text: String
    let md: PartTree?
    let live: Bool

    var body: some View {
        if context.detail == .quiet {
            quietBlock
        } else {
            foldableBlock
        }
    }

    private var quietBlock: some View {
        HStack(alignment: .top, spacing: 10) {
            RoundedRectangle(cornerRadius: 1)
                .fill(palette.borderStrong)
                .frame(width: 1.5)
                .padding(.vertical, 2)
            VStack(alignment: .leading, spacing: 3) {
                Text("Thought")
                    .font(Theme.ui(11, .medium))
                    .foregroundStyle(palette.inkFaint)
                LongText(id: id, text: text, md: md, live: live, style: .thought(palette))
            }
        }
        .padding(.vertical, 6)
    }

    private var foldableBlock: some View {
        let defaultOpen = context.detail == .full
        let open = context.folds.isOpen("thought/\(id)", defaultOpen)
        let preview = ChatDetailFolding.thoughtPreview(text)
        return VStack(alignment: .leading, spacing: 0) {
            Button {
                Haptics.select()
                withAnimation(.easeOut(duration: 0.16)) {
                    context.folds.set("thought/\(id)", !open)
                }
            } label: {
                HStack(spacing: 6) {
                    IconView(icon: Icons.chevron, size: 10)
                        .foregroundStyle(palette.inkDim)
                        .opacity(0.7)
                        .rotationEffect(.degrees(open ? 90 : 0))
                    Text("Thought")
                        .font(Theme.ui(12.5, .medium))
                        .foregroundStyle(palette.inkDim)
                        .fixedSize()
                    if !open, let preview {
                        Text(preview)
                            .font(Theme.ui(12.5))
                            .foregroundStyle(palette.tertiary)
                            .lineLimit(1)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    } else {
                        Spacer(minLength: 0)
                    }
                }
                .frame(minHeight: 24)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(preview.map { "Thought. \($0)" } ?? "Thought")
            .accessibilityValue(open ? "expanded" : "collapsed")
            if open {
                HStack(alignment: .top, spacing: 10) {
                    RoundedRectangle(cornerRadius: 1)
                        .fill(palette.borderStrong)
                        .frame(width: 1.5)
                        .padding(.vertical, 2)
                    LongText(id: id, text: text, md: md, live: live, style: .thought(palette))
                }
                .padding(.leading, 14)
                .padding(.top, 4)
            }
        }
        .padding(.vertical, 4)
    }
}
