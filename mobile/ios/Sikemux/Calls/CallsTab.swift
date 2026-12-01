import SwiftUI

struct AskListRow: View {
    @Environment(\.palette) private var palette
    let call: PersonCall
    let project: String
    let now: Date
    let onOpen: () -> Void

    var body: some View {
        let askerName = call.asker.name
        let asker: String? =
            askerName.isEmpty
            ? nil
            : (askerName.hasPrefix("@") ? askerName : "@\(askerName)")
        let subtitle = [project.isEmpty ? nil : project, asker]
            .compactMap { $0 }
            .joined(separator: " · ")
        Button(action: onOpen) {
            HStack(alignment: .top, spacing: 10) {
                AskerMark(
                    agentId: call.asker.agentId, provider: call.asker.cli,
                    chief: call.asker.chief == true, asking: true
                )
                .frame(width: 24, height: 24)
                .padding(.top, 1)
                VStack(alignment: .leading, spacing: 2) {
                    Text(CallWords.headline(call))
                        .font(Theme.ui(15, .medium))
                        .tracking(-0.15)
                        .foregroundStyle(palette.ink)
                        .lineLimit(2)
                        .multilineTextAlignment(.leading)
                    if !subtitle.isEmpty {
                        Text(subtitle)
                            .font(Theme.meta)
                            .foregroundStyle(palette.tertiary)
                            .lineLimit(1)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                Text(Format.age(Format.date(millis: call.raisedAt), now: now))
                    .font(Theme.ui(12.5))
                    .monospacedDigit()
                    .foregroundStyle(palette.warn)
                    .padding(.top, 2)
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
                        agentId: call.asker.agentId, provider: call.asker.cli,
                        chief: call.asker.chief == true, asking: false
                    )
                    .frame(width: 20, height: 20)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(CallWords.headline(call))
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
    @Environment(\.palette) private var palette
    let core: String
    let view: DeviceView
    let scope: ProjectInfo?

    var body: some View {
        let calls = HostCalls.of(core)
        let open = calls.open(in: scope)
        let snoozed = calls.snoozed(in: scope)
        TimelineView(.periodic(from: .now, by: 60)) { timeline in
            VStack(alignment: .leading, spacing: 0) {
                AwayNoteView()
                if open.isEmpty {
                    EmptyState(icon: Icons.message, text: CallWords.noCalls)
                } else {
                    VStack(spacing: 0) {
                        ForEach(Array(open.enumerated()), id: \.element.id) { index, call in
                            if index > 0 {
                                Hairline(color: palette.border).padding(.leading, 38)
                            }
                            AskListRow(call: call, project: projectName(call), now: timeline.date) {
                                Router.shared.push(.call(core: core, call: call.id))
                            }
                        }
                    }
                    .padding(.top, 4)
                }
                AwayGroup(label: String(localized: "Snoozed"), fold: .snoozedAsks, count: snoozed.count) {
                    ForEach(snoozed, id: \.id) { call in
                        SnoozedAskRow(call: call) {
                            Router.shared.push(.call(core: core, call: call.id))
                        } onUnsnooze: {
                            calls.snooze(call, until: nil)
                        }
                    }
                }
            }
        }
    }

    private func projectName(_ call: PersonCall) -> String {
        view.workspace.projects.first { $0.path == call.project }?.name ?? folderName(call.project)
    }
}
