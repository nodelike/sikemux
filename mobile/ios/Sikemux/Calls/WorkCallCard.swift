import SwiftUI

struct WorkCallCardBody: View {
    @Environment(\.palette) private var palette
    @Environment(\.crew) private var crew
    let core: String
    let call: PersonCall
    let canSnooze: Bool
    let onSnooze: () -> Void

    private var callCrew: Crew? { crew?.writtenBy(CallWords.desk(call)) }
    private var senderName: String { WorkCallRules.senderName(call) }
    private var firstName: String { WorkCallRules.firstName(call) }
    private var pages: [PageRef] { CallWords.pages(call) }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            senderCard
            WorkCallTag(call: call, brief: false)
            CallMarksText(
                line: CallWords.title(call),
                strong: palette.ink,
                size: 18.5,
                weight: .semibold,
                tracking: -0.25,
                lineSpacing: 2,
                color: palette.ink,
                crew: callCrew
            )
            .frame(maxWidth: .infinity, alignment: .leading)

            switch call.work {
            case .request(let request):
                requestContent(request)
            case .status(let status):
                statusContent(status)
            default:
                EmptyView()
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var senderCard: some View {
        let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
        let age = Format.age(Format.date(millis: call.raisedAt))
        let subtitle = senderSubtitle(age: age)
        return HStack(spacing: 10) {
            AskerMark(agentId: "", provider: "", name: senderName, size: 28)
                .frame(width: 28, height: 28)
            VStack(alignment: .leading, spacing: 2) {
                Text(senderName)
                    .font(Theme.ui(14, .medium))
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Text(subtitle)
                    .font(Theme.ui(12))
                    .foregroundStyle(palette.tertiary)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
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
        .padding(.horizontal, 11)
        .padding(.vertical, 9)
        .background(shape.fill(palette.raised))
        .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
    }

    private func senderSubtitle(age: String) -> String {
        switch call.work {
        case .request(let request):
            let note = call.fromNote?.trimmingCharacters(in: .whitespacesAndNewlines)
            let agent = request.fromAgent?.trimmingCharacters(in: .whitespacesAndNewlines)
            let parts = [
                note?.isEmpty == false ? note : nil,
                agent?.isEmpty == false ? "via @\(agent!.replacingOccurrences(of: "@", with: ""))" : nil,
                age,
            ].compactMap { $0 }
            return parts.joined(separator: " · ")
        case .status:
            return "On a work request you sent · \(age)"
        default:
            return age
        }
    }

    @ViewBuilder
    private func requestContent(_ request: CallWork.Request) -> some View {
        let details =
            call.context?.trimmingCharacters(in: .whitespacesAndNewlines).nonEmpty
            ?? StoryDeckRules.parseQuestion(call).body?.trimmingCharacters(in: .whitespacesAndNewlines).nonEmpty
        if let details {
            CallMarksText(
                line: details,
                strong: palette.ink,
                size: 14.5,
                lineSpacing: 3,
                color: palette.secondary,
                crew: callCrew
            )
            .frame(maxWidth: .infinity, alignment: .leading)
        }

        let files = request.files ?? []
        if !pages.isEmpty || !files.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                Text("ATTACHED")
                    .font(Theme.ui(10.5, .semibold))
                    .tracking(0.6)
                    .foregroundStyle(palette.tertiary)
                if !pages.isEmpty {
                    PageCard(core: core, pages: pages, subtitle: CallWords.artifactSubtitle(call))
                }
                if !files.isEmpty {
                    Wrap(spacing: 6) {
                        ForEach(Array(files.enumerated()), id: \.offset) { _, path in
                            fileChip(path)
                        }
                    }
                }
            }
            .padding(.top, 4)
        }

        let who = firstName.isEmpty ? "them" : firstName
        Text("Research or Build adds a task and wakes @Chief. Discard tells \(who) you passed.")
            .font(Theme.ui(12.5))
            .lineSpacing(2)
            .foregroundStyle(palette.tertiary)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.top, 4)
    }

    private func fileChip(_ path: String) -> some View {
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        let name = WorkCallRules.fileBasename(path)
        return HStack(spacing: 5) {
            IconView(icon: Icons.file, size: 12)
                .foregroundStyle(palette.tertiary)
            Text(name)
                .font(Theme.ui(12))
                .foregroundStyle(palette.secondary)
                .lineLimit(1)
                .truncationMode(.middle)
        }
        .padding(.horizontal, 8)
        .frame(height: 28)
        .background(shape.fill(palette.raised))
        .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
    }

    @ViewBuilder
    private func statusContent(_ status: CallWork.Status) -> some View {
        Text(WorkCallRules.stageLine(status.stage, who: firstName, task: status.task))
            .font(Theme.ui(14.5))
            .lineSpacing(3)
            .foregroundStyle(palette.secondary)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)

        if let note = call.fromNote?.trimmingCharacters(in: .whitespacesAndNewlines), !note.isEmpty {
            let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
            VStack(alignment: .leading, spacing: 4) {
                Text("NOTE")
                    .font(Theme.ui(10.5, .semibold))
                    .tracking(0.6)
                    .foregroundStyle(palette.tertiary)
                Text(note)
                    .font(Theme.ui(14))
                    .lineSpacing(3)
                    .foregroundStyle(palette.ink)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .background(shape.fill(palette.composer))
            .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
            .padding(.top, 2)
        }
    }
}

struct WorkCallDock: View {
    @Environment(\.palette) private var palette
    let core: String
    let call: PersonCall
    @Bindable var draft: CallDraft
    let canAnswer: Bool
    let onCommitOption: (CallOption?) -> Void

    @StateObject private var focus = ComposerFocus()

    private var target: DictationTarget { .ask(core: core, callId: call.id, agentId: call.asker.agentId) }

    private var armedId: String? {
        draft.explicitChosen.first ?? call.pick ?? call.options.first?.id
    }

    var body: some View {
        VStack(spacing: 8) {
            if WorkCallRules.isWorkRequest(call) {
                noteField
                requestButtons
            } else {
                StoryPrimaryActionButton(
                    label: String(localized: "Got it"),
                    enabled: canAnswer && !draft.sending,
                    onCommit: { onCommitOption(call.options.first) }
                )
            }
        }
        .padding(.horizontal, 12)
        .padding(.top, 6)
        .padding(.bottom, 8)
    }

    private var noteField: some View {
        let who = WorkCallRules.firstName(call)
        let placeholder =
            who.isEmpty
            ? String(localized: "Add a note (optional)…")
            : String(localized: "Add a note for \(who) (optional)…")
        return ComposerBox(
            draft: draft.composer, focus: focus, target: target, placeholder: placeholder, onSend: nil,
            editable: canAnswer && !draft.sending
        ) {
        } primary: {
        }
        .id(call.id)
    }

    private var requestButtons: some View {
        // The words being spoken are not in the note yet.
        let enabled = canAnswer && !draft.sending && VoiceStore.shared.dictation(in: target) == nil
        return HStack(spacing: 8) {
            ForEach(call.options, id: \.id) { option in
                let armed = option.id == armedId
                let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
                Button {
                    Keyboard.dismiss()
                    onCommitOption(option)
                } label: {
                    HStack(spacing: 6) {
                        IconView(icon: WorkCallRules.optionIcon(option), size: 13)
                            .foregroundStyle(armed ? palette.ground : palette.secondary)
                        Text(option.label)
                            .font(Theme.ui(14, armed ? .semibold : .medium))
                            .foregroundStyle(armed ? palette.ground : palette.ink)
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                    .padding(.horizontal, 10)
                    .frame(maxWidth: .infinity)
                    .frame(height: 44)
                    .background(shape.fill(armed ? palette.accent : palette.composer))
                    .overlay(
                        shape.strokeBorder(armed ? palette.accent : palette.borderStrong, lineWidth: 1)
                    )
                }
                .buttonStyle(PressFade())
                .disabled(!enabled)
                .opacity(enabled ? 1 : 0.45)
            }
        }
    }
}

extension String {
    fileprivate var nonEmpty: String? { isEmpty ? nil : self }
}
