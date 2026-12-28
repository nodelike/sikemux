import SwiftUI

/// What led to an ask and the case against it, read before its choices.
struct StoryDeckContextBlock: View {
    @Environment(\.palette) private var palette
    let context: StoryDeckContext
    let action: String?
    let crew: Crew?

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(context.lines, id: \.self) { line in
                words(line, strong: palette.ink)
            }
            ForEach(context.against, id: \.self) { against in
                words("**\(CallWords.againstIt)** \(against)", strong: palette.tertiary)
            }
            if let action {
                SectionLabel(CallWords.whatRuns).padding(.horizontal, -8).padding(.top, 4)
                Text(action)
                    .font(Theme.mono(12.5))
                    .foregroundStyle(palette.ink)
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(palette.sunken))
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func words(_ line: String, strong: Color) -> some View {
        CallMarksText(line: line, strong: strong, size: 13.5, lineSpacing: 3, color: palette.secondary, crew: crew)
            .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// An ask's choices as one group of rows, each with its line of detail. Only the radio marks the chosen one.
struct StoryDeckChoices: View {
    @Environment(\.palette) private var palette
    let call: PersonCall
    let parsed: StoryDeckQuestion
    let chosen: [String]
    let enabled: Bool
    let crew: Crew?
    let onChoose: (String) -> Void

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
        VStack(spacing: 0) {
            ForEach(Array(call.options.enumerated()), id: \.element.id) { index, option in
                if index > 0 {
                    Rectangle().fill(palette.border).frame(height: 1)
                }
                row(index: index, option: option)
            }
        }
        .frame(maxWidth: .infinity)
        .background(shape.fill(palette.composer))
        .clipShape(shape)
        .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
    }

    private func row(index: Int, option: CallOption) -> some View {
        let label = option.label.trimmingCharacters(in: .whitespacesAndNewlines)
        return Button {
            Haptics.select()
            onChoose(option.id)
        } label: {
            VStack(alignment: .leading, spacing: 2) {
                HStack(alignment: .top, spacing: 10) {
                    CallChoiceMark(on: chosen.contains(option.id)).padding(.top, 1)
                    Text("\(StoryDeckRules.optionLetter(index)) · \(label)")
                        .font(Theme.ui(14.5))
                        .foregroundStyle(palette.ink)
                        .lineSpacing(2)
                        .lineLimit(2)
                        .truncationMode(.tail)
                        .multilineTextAlignment(.leading)
                        .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
                    if call.pick == option.id { pickTag }
                }
                if let detail = StoryDeckRules.detail(option, in: call, parsed: parsed) {
                    CallMarksText(
                        line: detail, strong: palette.secondary, size: 12.5, lineSpacing: 2, color: palette.tertiary,
                        crew: crew
                    )
                    .multilineTextAlignment(.leading)
                    .padding(.leading, 28)
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
    }

    private var pickTag: some View {
        HStack(spacing: 4) {
            ChiefMark(size: 11, color: palette.accent)
            Text(CallWords.pick)
        }
        .font(Theme.ui(11.5, .medium))
        .foregroundStyle(palette.accent)
        .fixedSize()
        .padding(.horizontal, 6)
        .padding(.vertical, 2)
        .background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(palette.accentSoft))
    }
}
