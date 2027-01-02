import SwiftUI

struct AskSnoozeSheet: View {
    @Environment(\.palette) private var palette
    let core: String
    let call: PersonCall
    var nextDeckAtMs: Int? = nil
    let onClose: () -> Void
    @State private var presets: [SnoozePreset] = []
    @State private var failed: String?
    @State private var customOpen = false
    @State private var customDate = Date().addingTimeInterval(3600)

    private var combinedPresets: [SnoozePreset] {
        var list: [SnoozePreset] = []
        let nowMs = Int(Date().timeIntervalSince1970 * 1000)
        if let nextDeckAtMs, nextDeckAtMs > nowMs {
            list.append(SnoozePreset(label: String(localized: "Next batch"), until: nextDeckAtMs))
        }
        for item in presets where !list.contains(where: { $0.label == item.label }) {
            list.append(item)
        }
        return list
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Snooze this ask")
                .font(Theme.ui(16, .semibold))
                .tracking(-0.25)
                .foregroundStyle(palette.ink)
                .padding(.horizontal, 8)
                .padding(.top, 4)
                .padding(.bottom, 10)
            ForEach(combinedPresets, id: \.label) { preset in
                Button {
                    onClose()
                    StoryDeckSession.shared.recordImmediate(core: core, call: call, summary: "Snoozed", snoozed: true)
                    HostCalls.of(core).snooze(call, until: preset.until)
                } label: {
                    HStack {
                        Text(preset.label).font(Theme.ui(15)).foregroundStyle(palette.inkDim)
                        Spacer()
                        Text(AwaySheet.clock(Format.date(millis: preset.until)))
                            .font(Theme.ui(13))
                            .monospacedDigit()
                            .foregroundStyle(palette.tertiary)
                    }
                    .padding(.horizontal, 10)
                    .frame(height: 48)
                    .contentShape(Rectangle())
                }
                .buttonStyle(RowPressStyle())
            }
            Hairline(color: palette.border).padding(.vertical, 4)
            Button {
                Haptics.select()
                customOpen.toggle()
            } label: {
                HStack {
                    Text("Custom day and time").font(Theme.ui(15)).foregroundStyle(palette.inkDim)
                    Spacer()
                    Text(customOpen ? "Hide" : "Pick").font(Theme.meta).foregroundStyle(palette.accent)
                }
                .padding(.horizontal, 10)
                .frame(height: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(RowPressStyle())

            if customOpen {
                VStack(alignment: .leading, spacing: 10) {
                    DatePicker(
                        "Returns",
                        selection: $customDate,
                        in: Date().addingTimeInterval(300)...,
                        displayedComponents: [.date, .hourAndMinute]
                    )
                    .datePickerStyle(.compact)
                    .tint(palette.accent)
                    ActionButton("Snooze until \(AwaySheet.clock(customDate))", kind: .primary) {
                        let until = Int(customDate.timeIntervalSince1970 * 1000)
                        onClose()
                        StoryDeckSession.shared.recordImmediate(
                            core: core,
                            call: call,
                            summary: "Snoozed",
                            snoozed: true
                        )
                        HostCalls.of(core).snooze(call, until: until)
                    }
                }
                .padding(12)
                .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(palette.sunken))
                .padding(.horizontal, 6)
                .padding(.top, 4)
            }
            if let failed {
                Text(failed).font(Theme.ui(13)).foregroundStyle(palette.danger).padding(.horizontal, 8).padding(.top, 8)
            }
        }
        .padding(.bottom, 4)
        .task(id: call.id) {
            guard let connection = Hub.shared.live(core).connection else { return }
            do {
                presets = try await connection.call(PhoneCall.AskSnoozePresets.self, NoParams())
            } catch {
                failed = problem(error)
            }
        }
    }
}
