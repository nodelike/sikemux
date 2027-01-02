import SwiftUI

struct AskListRow: View {
    @Environment(\.palette) private var palette
    let call: PersonCall
    let project: String
    let now: Date
    let onOpen: () -> Void

    var body: some View {
        let askerLabel = CallWords.askerLabel(call)
        let asker: String? = askerLabel.isEmpty ? nil : askerLabel
        let subtitle = [project.isEmpty ? nil : project, asker]
            .compactMap { $0 }
            .joined(separator: " · ")
        Button(action: onOpen) {
            HStack(alignment: .center, spacing: 10) {
                AskerMark(
                    agentId: call.asker.agentId, provider: call.asker.cli, name: CallWords.askerName(call),
                    chief: call.asker.chief == true, asking: !call.isUpdating
                )
                .frame(width: 24, height: 24)
                VStack(alignment: .leading, spacing: 2) {
                    Text(CallWords.title(call))
                        .font(Theme.ui(15, .medium))
                        .tracking(-0.15)
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)
                        .truncationMode(.tail)
                    if !subtitle.isEmpty {
                        Text(subtitle)
                            .font(Theme.meta)
                            .foregroundStyle(palette.tertiary)
                            .lineLimit(1)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if call.work != nil { WorkCallTag(call: call, brief: true) }
                Text(call.isUpdating ? CallWords.updating : Format.age(Format.date(millis: call.raisedAt), now: now))
                    .font(Theme.ui(12.5))
                    .monospacedDigit()
                    .foregroundStyle(palette.tertiary)
                    .fixedSize()
            }
            .padding(.horizontal, 4)
            .padding(.vertical, 12)
            .contentShape(Rectangle())
        }
        .buttonStyle(RowPressStyle())
    }
}

/// An ask snoozed out of the list, dimmed: its question, when it comes back, and Unsnooze.
struct SnoozedAskRow: View {
    @Environment(\.palette) private var palette
    let call: PersonCall
    let onOpen: () -> Void
    let onUnsnooze: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Button(action: onOpen) {
                HStack(spacing: 10) {
                    AskerMark(
                        agentId: call.asker.agentId, provider: call.asker.cli, name: CallWords.askerName(call),
                        chief: call.asker.chief == true, asking: false
                    )
                    .frame(width: 20, height: 20)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(CallWords.title(call))
                            .font(Theme.ui(14))
                            .foregroundStyle(palette.inkDim)
                            .lineLimit(1)
                        if let until = call.snoozedUntil {
                            Text("Until \(AwaySheet.clock(Format.date(millis: until)))")
                                .font(Theme.meta)
                                .foregroundStyle(palette.tertiary)
                                .lineLimit(1)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(RowPressStyle())
            Button(action: onUnsnooze) {
                Text("Unsnooze")
                    .font(Theme.ui(13, .medium))
                    .foregroundStyle(palette.secondary)
                    .padding(.horizontal, 10)
                    .frame(height: 30)
                    .background(Capsule().fill(palette.raised))
                    .contentShape(Capsule())
            }
            .buttonStyle(RowPressStyle())
        }
        .padding(.horizontal, 4)
        .padding(.vertical, 8)
        .opacity(0.85)
    }
}

/// Open calls a host puts to the person, in the project in view or in every project: each its question with the
/// project and how long it has waited. Tapping opens the call to answer it.
struct CallsTab: View {
    let core: String
    let view: DeviceView
    let scope: ProjectInfo?
    var onBack: (() -> Void)? = nil

    var body: some View {
        let calls = HostCalls.of(core)
        let open = calls.open(in: scope).map { StoryDeckItem(core: core, call: $0) }
        let snoozed = calls.snoozed(in: scope).map { (core: core, call: $0) }
        StoryDeckView(items: open, snoozed: snoozed, coreScope: core, onBack: onBack)
    }
}
