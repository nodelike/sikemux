import SwiftUI

struct StoryDeckProgressBar: View {
    @Environment(\.palette) private var palette
    let total: Int
    let currentIndex: Int
    let hasPlaybook: Bool
    let onOpenPlaybook: () -> Void

    var body: some View {
        let bars = max(1, min(10, total))
        HStack(spacing: 8) {
            HStack(spacing: 4) {
                ForEach(0..<bars, id: \.self) { idx in
                    let fill: Color =
                        if idx < currentIndex {
                            palette.accent.opacity(0.55)
                        } else if idx == currentIndex {
                            palette.accent
                        } else {
                            palette.border
                        }
                    Capsule().fill(fill).frame(height: 3)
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
                    IconView(icon: Icons.settings, size: 15)
                        .foregroundStyle(palette.secondary)
                        .frame(width: 30, height: 30)
                        .contentShape(Circle())
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Attention and Playbook")
            }
        }
    }
}

struct StoryDeckMetaRow: View {
    @Environment(\.palette) private var palette
    let core: String
    let call: PersonCall
    let canSnooze: Bool
    let onOpenChat: () -> Void
    let onSnooze: () -> Void

    var body: some View {
        let highStakes = StoryDeckRules.isHighStakes(call)
        let kindLabel = StoryDeckRules.kindLabel(call)
        HStack(spacing: 6) {
            CallWho(core: core, call: call)
                .fixedSize(horizontal: true, vertical: false)
            Text(kindLabel)
                .font(Theme.ui(11.5, .medium))
                .foregroundStyle(highStakes ? palette.warn : palette.secondary)
                .lineLimit(1)
                .fixedSize(horizontal: true, vertical: false)
                .padding(.horizontal, 7)
                .padding(.vertical, 2)
                .background(
                    RoundedRectangle(cornerRadius: 6, style: .continuous)
                        .fill(highStakes ? palette.warn.opacity(0.14) : palette.raised)
                )
            Spacer(minLength: 4)
            Button(action: onOpenChat) {
                Text(CallWords.openChat)
                    .font(Theme.ui(12.5, .medium))
                    .foregroundStyle(palette.secondary)
                    .lineLimit(1)
                    .fixedSize(horizontal: true, vertical: false)
                    .padding(.horizontal, 9)
                    .padding(.vertical, 5)
                    .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(palette.raised))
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
        let shape = RoundedRectangle(cornerRadius: 11, style: .continuous)
        if !holdRequired {
            Button(action: onCommit) {
                Text(label)
                    .font(Theme.ui(15, .semibold))
                    .foregroundStyle(palette.ground)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity)
                    .frame(height: 46)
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
                        .font(Theme.ui(15, .semibold))
                        .foregroundStyle(fillProgress > 0.55 ? palette.ground : palette.ink)
                        .lineLimit(1)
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
        VStack(alignment: .leading, spacing: 12) {
            Text("Why it came up")
                .font(Theme.ui(17, .semibold))
                .foregroundStyle(palette.ink)
            if let context = call.context, !context.isEmpty {
                CallMarksText(line: context, strong: palette.ink, size: 14, color: palette.secondary, crew: callCrew)
            }
            if let brief = call.brief {
                ForEach([brief.tried, brief.shows, brief.cannotUndo].filter { !$0.isEmpty }, id: \.self) { line in
                    CallMarksText(line: line, strong: palette.ink, size: 14, color: palette.secondary, crew: callCrew)
                }
            }
            ForEach(Array((call.evidence ?? []).filter { !$0.what.isEmpty }.enumerated()), id: \.offset) { _, item in
                CallMarksText(line: item.what, strong: palette.ink, size: 14, color: palette.secondary, crew: callCrew)
            }
            if let against = call.against, !against.isEmpty {
                SectionLabel(CallWords.againstIt).padding(.horizontal, -8)
                CallMarksText(line: against, strong: palette.ink, size: 14, color: palette.secondary, crew: callCrew)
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
