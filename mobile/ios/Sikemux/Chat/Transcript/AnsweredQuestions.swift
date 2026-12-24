import SwiftUI

/// One question an agent asked and how the person answered it.
struct Answered {
    var id: String
    var question: String
    var questionTree: PartTree?
    var answer: String
    var files: [String] = []

    /// The question's words on one line, without the marks markdown sets them in.
    var line: String {
        FindText.shown(questionTree?.blocks ?? plainBlocks(question))
            .split(whereSeparator: \.isWhitespace).joined(separator: " ")
    }
}

/// Questions an agent asked and what the person answered, said once on one quiet surface a tap opens in place.
struct AnsweredQuestions: View {
    @Environment(\.palette) private var palette
    @Environment(\.displayScale) private var scale
    @Environment(TranscriptContext.self) private var context
    let id: String
    let agentId: String
    let cli: String
    let asker: String
    let answers: [Answered]
    var at: Int?

    private static let gutter: CGFloat = 16
    private static let gap: CGFloat = 8

    private var open: Bool { context.folds.isOpen("ask/\(id)", context.detail == .full) }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: Radius.row, style: .continuous)
        VStack(alignment: .leading, spacing: 12) {
            ForEach(Array(answers.enumerated()), id: \.offset) { index, answered in
                VStack(alignment: .leading, spacing: 4) {
                    if index == 0 {
                        head(answered) { foldEnd }
                        if open, !answered.line.isEmpty {
                            whole(answered).padding(.leading, Self.gutter + Self.gap)
                        }
                    } else if open {
                        HStack(alignment: .top, spacing: Self.gap) {
                            mark.padding(.top, 3)
                            whole(answered)
                        }
                    } else {
                        head(answered) { EmptyView() }
                    }
                    answer(answered)
                }
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 11)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(shape.fill(palette.raised))
        .overlay(shape.strokeBorder(palette.border, lineWidth: 1 / scale))
        .clipShape(shape)
        .contentShape(shape)
        .onTapGesture { toggle() }
        .padding(.top, 10)
        .padding(.bottom, 6)
    }

    private func toggle() {
        Haptics.select()
        withAnimation(.easeOut(duration: 0.16)) { context.fold("ask/\(id)", !open) }
    }

    private var mark: some View {
        AgentFaceView(agentId: agentId, provider: cli, name: asker, size: Self.gutter)
    }

    /// The question as one line, giving way to the asker's name once the whole question shows below.
    private func head<End: View>(_ answered: Answered, @ViewBuilder end: () -> End) -> some View {
        let line = answered.line
        let named = open || line.isEmpty
        return HStack(spacing: Self.gap) {
            mark
            Text(named ? "@\(asker)" : line)
                .font(Theme.ui(named ? 12 : 13))
                .foregroundStyle(named ? palette.tertiary : palette.secondary)
                .lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
            end()
        }
        .frame(minHeight: 18)
    }

    @ViewBuilder
    private var foldEnd: some View {
        if let at {
            Text(ChatWords.clock(at)).font(Theme.ui(11)).monospacedDigit().foregroundStyle(palette.tertiary)
                .fixedSize()
        }
        IconView(icon: Icons.chevron, size: 10)
            .foregroundStyle(palette.tertiary)
            .rotationEffect(.degrees(open ? 90 : 0))
            .accessibilityElement()
            .accessibilityLabel(open ? "Hide question" : "Show question")
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { toggle() }
    }

    private func whole(_ answered: Answered) -> some View {
        LongText(
            id: answered.id, text: answered.question, md: answered.questionTree, live: false,
            style: ProseStyle(size: 14, lineHeight: 22, color: palette.ink)
        )
        .textSelection(.enabled)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.bottom, 6)
    }

    @ViewBuilder
    private func answer(_ answered: Answered) -> some View {
        let words = answered.answer.trimmingCharacters(in: .whitespacesAndNewlines)
        if !words.isEmpty || !answered.files.isEmpty {
            HStack(alignment: .top, spacing: Self.gap) {
                IconView(icon: Icons.check, size: 12)
                    .foregroundStyle(palette.live)
                    .frame(width: Self.gutter)
                    .padding(.top, 4)
                    .accessibilityLabel("Answered")
                VStack(alignment: .leading, spacing: 6) {
                    if !words.isEmpty {
                        Text(words)
                            .font(Theme.ui(14, .medium))
                            .lineSpacing(20 - 14 * 1.22)
                            .foregroundStyle(palette.ink)
                            .lineLimit(open ? nil : 3)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    if !answered.files.isEmpty {
                        FlowRow(spacing: 8) {
                            ForEach(answered.files, id: \.self) { path in
                                if let picture = HostFiles.imagePath(path) {
                                    SentPicture(path: picture)
                                } else {
                                    FileChip(name: (path as NSString).lastPathComponent)
                                }
                            }
                        }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}
