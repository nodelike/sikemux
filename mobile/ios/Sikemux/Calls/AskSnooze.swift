import SwiftUI

/// Snoozing one ask out of the list: the host's times for an ask, each with the time it comes back.
struct AskSnoozeSheet: View {
    @Environment(\.palette) private var palette
    let core: String
    let call: PersonCall
    let onClose: () -> Void
    @State private var presets: [SnoozePreset] = []
    @State private var failed: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Snooze this ask")
                .font(Theme.ui(16, .semibold))
                .tracking(-0.25)
                .foregroundStyle(palette.ink)
                .padding(.horizontal, 8)
                .padding(.top, 4)
                .padding(.bottom, 10)
            ForEach(presets, id: \.label) { preset in
                Button {
                    onClose()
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
