import SwiftUI

/// One question an agent asked and how the person answered it.
struct Answered {
    var id: String
    var question: String
    var questionTree: PartTree?
    var answer: String
    var files: [String] = []
}

/// Settled ask milestone card with answer pill chips, collapsible question inspection, and an optional
/// emerald vertical wakeup spine into the resumed agent turn.
struct AnsweredQuestions: View {
    @Environment(\.palette) private var palette
    @Environment(\.displayScale) private var scale
    @Environment(TranscriptContext.self) private var context
    let id: String
    let agentId: String
    let cli: String
    /// Who asked, when it was not this chat's own agent.
    let asker: String?
    let answers: [Answered]
    var at: Int?
    var hasResumed = false
    var resumedHandle: String?

    private static let mark: CGFloat = 16

    var body: some View {
        let defaultOpen = context.detail == .full
        let open = context.folds.isOpen("ask/\(id)", defaultOpen)
        let headline = answers.first.flatMap { ChatDetailFolding.questionHeadline($0.question) }
        let chips = answers.compactMap { ChatDetailFolding.thoughtPreview($0.answer, maxChars: 60) }
        let attachmentCount = answers.reduce(0) { $0 + $1.files.count }
        let shape = RoundedRectangle(cornerRadius: Radius.row, style: .continuous)

        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    ZStack {
                        Circle()
                            .fill(palette.live.opacity(0.14))
                            .overlay(Circle().strokeBorder(palette.live.opacity(0.32), lineWidth: 1))
                        IconView(icon: Icons.check, size: 10)
                            .foregroundStyle(palette.live)
                    }
                    .frame(width: 18, height: 18)

                    Text("Ask answered")
                        .font(Theme.ui(12.5, .semibold))
                        .foregroundStyle(palette.live)
                        .fixedSize()

                    if let headline {
                        Text("·")
                            .font(Theme.ui(12.5))
                            .foregroundStyle(palette.inkFaint)
                        Text(headline)
                            .font(Theme.ui(12.5))
                            .foregroundStyle(palette.secondary)
                            .lineLimit(1)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    } else {
                        Spacer(minLength: 0)
                    }

                    if let at {
                        Text(ChatWords.clock(at))
                            .font(Theme.ui(11))
                            .monospacedDigit()
                            .foregroundStyle(palette.inkFaint)
                            .fixedSize()
                    }
                }

                HStack(spacing: 6) {
                    ForEach(Array(chips.prefix(3).enumerated()), id: \.offset) { _, chip in
                        Text(chip)
                            .font(Theme.ui(12, .medium))
                            .foregroundStyle(palette.ink)
                            .lineLimit(1)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3.5)
                            .background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(palette.sunken))
                            .overlay(
                                RoundedRectangle(cornerRadius: 6, style: .continuous)
                                    .strokeBorder(palette.live.opacity(0.3), lineWidth: 1)
                            )
                    }
                    if attachmentCount > 0 {
                        HStack(spacing: 4) {
                            IconView(icon: Icons.file, size: 11).foregroundStyle(palette.tertiary)
                            Text(ChatDetailFolding.attachmentCountLabel(attachmentCount))
                                .font(Theme.ui(11.5))
                                .foregroundStyle(palette.tertiary)
                                .lineLimit(1)
                        }
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3.5)
                        .background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(palette.sunken))
                        .overlay(
                            RoundedRectangle(cornerRadius: 6, style: .continuous)
                                .strokeBorder(palette.border, lineWidth: 1)
                        )
                    }
                    Spacer(minLength: 0)
                    Button {
                        Haptics.select()
                        withAnimation(.easeOut(duration: 0.16)) {
                            context.folds.set("ask/\(id)", !open)
                        }
                    } label: {
                        HStack(spacing: 4) {
                            Text(open ? "Hide question" : "Inspect question")
                                .font(Theme.ui(12, .medium))
                                .foregroundStyle(palette.tertiary)
                                .fixedSize()
                            IconView(icon: Icons.chevron, size: 9.5)
                                .foregroundStyle(palette.tertiary)
                                .rotationEffect(.degrees(open ? 90 : 0))
                        }
                        .frame(minHeight: 24)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(open ? "Hide question" : "Inspect question")
                    .accessibilityValue(open ? "expanded" : "collapsed")
                }
                .padding(.leading, 26)

                if open {
                    Hairline(color: palette.border)
                        .padding(.top, 2)
                    questionThread
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(shape.fill(palette.raised))
            .overlay(shape.strokeBorder(palette.border, lineWidth: 1 / scale))

            if hasResumed {
                wakeupSpine
            }
        }
        .padding(.top, 10)
        .padding(.bottom, hasResumed ? 4 : 6)
    }

    private var questionThread: some View {
        VStack(alignment: .leading, spacing: 6) {
            if let asker {
                Text("@\(asker)").font(Theme.ui(12)).foregroundStyle(palette.tertiary).padding(.leading, Self.mark + 10)
            }
            ForEach(Array(answers.enumerated()), id: \.offset) { index, answered in
                VStack(alignment: .leading, spacing: 6) {
                    HStack(alignment: .top, spacing: 10) {
                        Group {
                            if index == 0 {
                                AgentFaceView(agentId: agentId, provider: cli, size: Self.mark).padding(.top, 13)
                            } else {
                                Color.clear.frame(height: 0)
                            }
                        }
                        .frame(width: Self.mark)
                        LongText(
                            id: answered.id, text: answered.question, md: answered.questionTree, live: false,
                            style: ProseStyle(size: 14, lineHeight: 22, color: palette.ink)
                        )
                        .textSelection(.enabled)
                        .theirBubble(palette)
                    }
                    .sentWidth(0.86, alignment: .leading)
                    VStack(alignment: .trailing, spacing: 6) {
                        if !answered.files.isEmpty { SentAttachments(paths: answered.files) }
                        if !answered.answer.isEmpty {
                            Text(answered.answer).sentWords(palette).textSelection(.enabled)
                                .fixedSize(horizontal: false, vertical: true)
                                .mineBubble(palette)
                        }
                    }
                    .sentWidth(0.86)
                    .frame(maxWidth: .infinity, alignment: .trailing)
                }
            }
        }
        .padding(.top, 2)
    }

    private var wakeupSpine: some View {
        VStack(alignment: .leading, spacing: 0) {
            Capsule()
                .fill(palette.live.opacity(0.45))
                .frame(width: 1.5, height: 16)
                .padding(.leading, 1.75)
            HStack(spacing: 6) {
                Circle()
                    .fill(palette.live)
                    .frame(width: 5, height: 5)
                Text(resumedHandle.map { "Resumed \($0)" } ?? "Resumed")
                    .font(Theme.ui(11.5, .medium))
                    .foregroundStyle(palette.live.opacity(0.9))
                    .lineLimit(1)
            }
        }
        .padding(.leading, 20)
        .padding(.top, 2)
        .accessibilityElement(children: .combine)
    }
}
