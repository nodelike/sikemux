import SwiftUI

struct StoryDeckProgressBar: View {
    @Environment(\.palette) private var palette
    let total: Int
    let currentIndex: Int
    let hasPlaybook: Bool
    var onBack: (() -> Void)? = nil
    let onOpenPlaybook: () -> Void

    var body: some View {
        let bars = max(1, min(10, total))
        HStack(spacing: 8) {
            if let onBack {
                Button {
                    Haptics.tap()
                    onBack()
                } label: {
                    IconView(icon: Icons.chevron, size: 18)
                        .rotationEffect(.degrees(180))
                        .foregroundStyle(palette.secondary)
                        .frame(width: 38, height: 38)
                        .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Back")
            }
            HStack(spacing: 4) {
                ForEach(0..<bars, id: \.self) { idx in
                    let fill: Color =
                        if idx < currentIndex {
                            palette.tertiary
                        } else if idx == currentIndex {
                            palette.accent
                        } else {
                            palette.borderStrong
                        }
                    Capsule().fill(fill).frame(height: 2.5)
                }
            }
            Text("\(min(currentIndex + 1, total)) of \(total)")
                .font(Theme.mono(11))
                .foregroundStyle(palette.tertiary)
                .fixedSize()
            if hasPlaybook {
                Button {
                    Haptics.tap()
                    onOpenPlaybook()
                } label: {
                    IconView(icon: Icons.settings, size: 16)
                        .foregroundStyle(palette.secondary)
                        .frame(width: 34, height: 34)
                        .contentShape(Circle())
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Attention and Playbook")
            }
        }
        .frame(maxWidth: .infinity, minHeight: 42)
    }
}

struct StoryDeckEmptyTopBar: View {
    @Environment(\.palette) private var palette
    let hasPlaybook: Bool
    var onBack: (() -> Void)? = nil
    let onOpenPlaybook: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            if let onBack {
                Button {
                    Haptics.tap()
                    onBack()
                } label: {
                    IconView(icon: Icons.chevron, size: 18)
                        .rotationEffect(.degrees(180))
                        .foregroundStyle(palette.secondary)
                        .frame(width: 38, height: 38)
                        .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Back")
            }
            Text(CallWords.calls)
                .font(Theme.ui(16, .semibold))
                .tracking(-0.25)
                .foregroundStyle(palette.ink)
                .lineLimit(1)
            Spacer(minLength: 0)
            if hasPlaybook {
                Button {
                    Haptics.tap()
                    onOpenPlaybook()
                } label: {
                    IconView(icon: Icons.settings, size: 16)
                        .foregroundStyle(palette.secondary)
                        .frame(width: 34, height: 34)
                        .contentShape(Circle())
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Attention and Playbook")
            }
        }
        .frame(maxWidth: .infinity, minHeight: 42)
    }
}

struct StoryDeckMetaRow: View {
    @Environment(\.palette) private var palette
    @Environment(\.crew) private var crew
    let core: String
    let call: PersonCall
    let canSnooze: Bool
    let onOpenChat: () -> Void
    let onSnooze: () -> Void

    var body: some View {
        let kindLabel = StoryDeckRules.kindLabel(call)
        let asker =
            crew?.agent(call.asker.agentId)
            ?? Crew.Named(
                id: call.asker.agentId,
                written: call.asker.name.hasPrefix("@") ? call.asker.name : "@\(call.asker.name)",
                chief: call.asker.chief == true,
                provider: call.asker.cli,
                face: nil,
                project: nil
            )
        HStack(spacing: 6) {
            HStack(spacing: 6) {
                AgentPill(agent: asker, size: 13)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Text(Format.age(Format.date(millis: call.raisedAt)))
                    .font(Theme.ui(12.5))
                    .monospacedDigit()
                    .foregroundStyle(palette.warn)
                    .fixedSize()
                Text(kindLabel)
                    .font(Theme.ui(11, .medium))
                    .foregroundStyle(palette.warn)
                    .lineLimit(1)
                    .fixedSize()
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(
                        RoundedRectangle(cornerRadius: 5, style: .continuous)
                            .fill(palette.warn.opacity(0.12))
                    )
            }
            .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)

            Button(action: onOpenChat) {
                Text(CallWords.openChat)
                    .font(Theme.ui(12.5, .medium))
                    .foregroundStyle(palette.secondary)
                    .lineLimit(1)
                    .fixedSize()
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(palette.composer))
                    .overlay(
                        RoundedRectangle(cornerRadius: 14, style: .continuous)
                            .strokeBorder(palette.border, lineWidth: 1)
                    )
            }
            .buttonStyle(PressFade())
            if canSnooze {
                Button {
                    Haptics.select()
                    onSnooze()
                } label: {
                    IconView(icon: Icons.clock, size: 16)
                        .foregroundStyle(palette.secondary)
                        .frame(width: 30, height: 30)
                        .contentShape(Circle())
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Snooze ask")
            }
        }
        .frame(maxWidth: .infinity)
    }
}

struct StoryPrimaryActionButton: View {
    @Environment(\.palette) private var palette
    let label: String
    let holdRequired: Bool
    let enabled: Bool
    let onCommit: () -> Void
    let onReleasedEarly: () -> Void

    @State private var fillProgress: CGFloat = 0
    @State private var holdTask: Task<Void, Never>?
    @State private var completedHold = false

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
        if !holdRequired {
            Button(action: onCommit) {
                Text(label)
                    .font(Theme.ui(15.5, .semibold))
                    .foregroundStyle(palette.ground)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .padding(.horizontal, 14)
                    .frame(maxWidth: .infinity)
                    .frame(height: 48)
                    .background(shape.fill(palette.accent))
            }
            .buttonStyle(PressFade())
            .disabled(!enabled)
            .opacity(enabled ? 1 : 0.45)
        } else {
            GeometryReader { geo in
                ZStack(alignment: .leading) {
                    shape.fill(palette.warn.opacity(0.18))
                    Rectangle()
                        .fill(palette.warn)
                        .frame(width: geo.size.width * fillProgress)
                    Text(label)
                        .font(Theme.ui(15.5, .semibold))
                        .foregroundStyle(fillProgress > 0.55 ? palette.ground : palette.ink)
                        .lineLimit(1)
                        .truncationMode(.tail)
                        .padding(.horizontal, 14)
                        .frame(maxWidth: .infinity)
                }
                .clipShape(shape)
                .overlay(shape.strokeBorder(palette.warn.opacity(0.65), lineWidth: 1))
                .contentShape(Rectangle())
                .gesture(
                    DragGesture(minimumDistance: 0)
                        .onChanged { _ in
                            guard enabled, holdTask == nil, !completedHold else { return }
                            startHold()
                        }
                        .onEnded { _ in
                            endHold()
                        }
                )
            }
            .frame(height: 48)
            .opacity(enabled ? 1 : 0.45)
        }
    }

    private func startHold() {
        Haptics.select()
        completedHold = false
        withAnimation(.linear(duration: StoryDeckRules.holdConfirmSeconds)) {
            fillProgress = 1
        }
        holdTask = Task {
            try? await Task.sleep(for: .milliseconds(Int(StoryDeckRules.holdConfirmSeconds * 1000)))
            guard !Task.isCancelled else { return }
            completedHold = true
            holdTask = nil
            Haptics.success()
            onCommit()
            fillProgress = 0
        }
    }

    private func endHold() {
        if let task = holdTask {
            task.cancel()
            holdTask = nil
            withAnimation(.easeOut(duration: 0.14)) { fillProgress = 0 }
            if !completedHold {
                Haptics.failure()
                onReleasedEarly()
            }
        }
        completedHold = false
    }
}

struct StoryWhySheet: View {
    @Environment(\.palette) private var palette
    @Environment(\.crew) private var crew
    let core: String
    let call: PersonCall
    let onClose: () -> Void

    var body: some View {
        let pages = CallWords.pages(call)
        let callCrew = crew?.writtenBy(CallWords.desk(call))
        let parsed = StoryDeckRules.parseQuestion(call)
        let pickOption = StoryDeckRules.pickOption(call)
        let questionLines: [String] = {
            var list: [String] = []
            if let heading = parsed.heading, !heading.isEmpty, heading != pickOption?.label {
                list.append(heading)
            }
            if let body = parsed.body, !body.isEmpty { list.append(body) }
            list.append(contentsOf: parsed.extraLines.filter { !$0.isEmpty })
            return list
        }()
        let whyLines: [String] = {
            var list: [String] = []
            if let inlinePick = parsed.inlinePick, !inlinePick.isEmpty { list.append(inlinePick) }
            if let context = call.context, !context.isEmpty { list.append(context) }
            if let brief = call.brief {
                list.append(contentsOf: [brief.tried, brief.shows, brief.cannotUndo].filter { !$0.isEmpty })
            }
            list.append(contentsOf: (call.evidence ?? []).map(\.what).filter { !$0.isEmpty })
            return Array(NSOrderedSet(array: list).compactMap { $0 as? String })
        }()
        let againstLines: [String] = {
            var list: [String] = []
            if let inlineAgainst = parsed.inlineAgainst, !inlineAgainst.isEmpty { list.append(inlineAgainst) }
            if let against = call.against, !against.isEmpty, !list.contains(against) { list.append(against) }
            return list
        }()

        VStack(alignment: .leading, spacing: 12) {
            Text(pickOption?.label ?? CallWords.title(call))
                .font(Theme.ui(17, .semibold))
                .foregroundStyle(palette.ink)
            if let about = call.about {
                let handle = about.name.hasPrefix("@") ? about.name : "@\(about.name)"
                Text("About \(handle)")
                    .font(Theme.meta)
                    .foregroundStyle(palette.tertiary)
            }
            if !questionLines.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(Array(questionLines.enumerated()), id: \.offset) { _, line in
                        CallMarksText(
                            line: line, strong: palette.ink, size: 14, color: palette.secondary, crew: callCrew
                        )
                    }
                }
            }
            if !whyLines.isEmpty {
                Text((call.pick != nil || parsed.inlinePick != nil) ? "WHY THIS PICK" : "WHY IT CAME UP")
                    .font(Theme.ui(11.5, .semibold))
                    .foregroundStyle(palette.live)
                ForEach(Array(whyLines.enumerated()), id: \.offset) { _, line in
                    CallMarksText(
                        line: line, strong: palette.ink, size: 14, color: palette.secondary, crew: callCrew
                    )
                }
            }
            if !againstLines.isEmpty {
                SectionLabel("Against it").padding(.horizontal, -8)
                ForEach(Array(againstLines.enumerated()), id: \.offset) { _, against in
                    CallMarksText(
                        line: against, strong: palette.ink, size: 14, color: palette.secondary, crew: callCrew
                    )
                }
            }
            if call.options.count > 1 {
                SectionLabel("Options").padding(.horizontal, -8)
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(call.options, id: \.id) { option in
                        let detail = option.detail?.trimmingCharacters(in: .whitespacesAndNewlines)
                        let line =
                            (detail?.isEmpty == false)
                            ? "**\(option.label)**: \(detail!)" : "**\(option.label)**"
                        CallMarksText(
                            line: line, strong: palette.ink, size: 13.5, color: palette.secondary, crew: callCrew
                        )
                    }
                }
            }
            if let action = call.action, !action.isEmpty {
                SectionLabel(CallWords.whatRuns).padding(.horizontal, -8)
                Text(action)
                    .font(Theme.mono(12.5))
                    .foregroundStyle(palette.ink)
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(palette.sunken))
            }
            if let page = pages.first {
                let pageTitle = page.title.isEmpty ? "Artifact" : page.title
                ActionButton("Open full artifact: \(pageTitle)", kind: .primary) {
                    onClose()
                    Router.shared.push(.artifact(core: core, id: page.id, title: pageTitle))
                }
            }
        }
        .padding(.horizontal, 4)
        .padding(.bottom, 8)
    }
}

struct StoryAllClearView: View {
    @Environment(\.palette) private var palette
    let recent: [DeckDecisionRecord]
    let snoozed: [(core: String, call: PersonCall)]
    let nextDeckAtMs: Int?
    let onUndoDecision: (DeckDecisionRecord) -> Void
    let onOpenSnoozed: (String, PersonCall) -> Void
    let onUnsnooze: (String, PersonCall) -> Void

    var body: some View {
        VStack(spacing: 14) {
            IconView(icon: Icons.circleCheck, size: 34)
                .foregroundStyle(palette.live)
                .padding(.top, 28)
            Text("All clear")
                .font(Theme.ui(20, .semibold))
                .foregroundStyle(palette.ink)
            Text(subtitle)
                .font(Theme.ui(14))
                .foregroundStyle(palette.secondary)
                .multilineTextAlignment(.center)
            if !recent.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    SectionLabel("Just handled").padding(.horizontal, -8)
                    ForEach(recent) { record in
                        HStack(spacing: 10) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(CallWords.title(record.call))
                                    .font(Theme.ui(14, .medium))
                                    .foregroundStyle(palette.ink)
                                    .lineLimit(1)
                                Text(record.summary)
                                    .font(Theme.meta)
                                    .foregroundStyle(palette.tertiary)
                                    .lineLimit(1)
                            }
                            Spacer(minLength: 8)
                            if record.undoable {
                                Button("Undo") { onUndoDecision(record) }
                                    .font(Theme.ui(13, .medium))
                                    .foregroundStyle(palette.accent)
                                    .padding(.horizontal, 10)
                                    .padding(.vertical, 5)
                                    .background(Capsule().fill(palette.raised))
                                    .buttonStyle(PressFade())
                            }
                        }
                        .padding(12)
                        .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(palette.overlay))
                        .overlay(
                            RoundedRectangle(cornerRadius: 12, style: .continuous)
                                .strokeBorder(palette.border, lineWidth: 1)
                        )
                    }
                }
                .padding(.top, 6)
            }
            if !snoozed.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    SectionLabel("Snoozed (\(snoozed.count))").padding(.horizontal, -8)
                    ForEach(snoozed, id: \.call.id) { entry in
                        SnoozedAskRow(
                            call: entry.call,
                            onOpen: { onOpenSnoozed(entry.core, entry.call) },
                            onUnsnooze: { onUnsnooze(entry.core, entry.call) }
                        )
                    }
                }
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.bottom, 24)
    }

    private var subtitle: String {
        var parts = [recent.isEmpty ? CallWords.noCalls : String(localized: "\(recent.count) handled this session.")]
        if let nextDeckAtMs {
            parts.append(String(localized: "Next deck at \(AwaySheet.clock(Format.date(millis: nextDeckAtMs)))."))
        }
        return parts.joined(separator: " ")
    }
}
