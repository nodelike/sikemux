import SwiftUI

struct CallRows: View {
    @Environment(\.palette) private var palette
    let calls: [PersonCall]
    var opens = false
    let onPress: (PersonCall) -> Void
    @State private var open = false

    private static let row: CGFloat = 40

    var body: some View {
        let ordered = calls.sorted(by: PersonCall.listedBefore)
        VStack(spacing: 0) {
            if ordered.count == 1, let call = ordered.first {
                callRow(call, leading: bell)
            } else if let newest = ordered.first {
                Button {
                    Haptics.select()
                    withAnimation(.easeInOut(duration: 0.14)) { open.toggle() }
                } label: {
                    HStack(spacing: 8) {
                        bell
                        if open {
                            Text(CallWords.counted(ordered))
                                .font(Theme.ui(13.5, .medium))
                                .foregroundStyle(palette.ink)
                                .lineLimit(1)
                            Spacer(minLength: 8)
                        } else {
                            (Text(CallWords.counted(ordered))
                                .font(Theme.ui(13.5, .medium))
                                .foregroundStyle(palette.ink)
                                + Text(" · ")
                                .font(Theme.ui(13.5))
                                .foregroundStyle(palette.inkFaint)
                                + Text(CallWords.newest(CallWords.title(newest)))
                                .font(Theme.ui(13.5))
                                .foregroundStyle(palette.secondary))
                                .lineLimit(1)
                                .truncationMode(.tail)
                            Spacer(minLength: 8)
                            age(newest)
                        }
                        IconView(icon: Icons.chevron, size: 10)
                            .foregroundStyle(palette.tertiary)
                            .rotationEffect(.degrees(open ? -90 : 90))
                    }
                    .padding(.leading, 12)
                    .padding(.trailing, 10)
                    .padding(.vertical, 8)
                    .frame(minHeight: Self.row)
                    .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
                .accessibilityValue(open ? "expanded" : "collapsed")

                if open {
                    ForEach(ordered, id: \.id) { call in
                        Rectangle().fill(palette.border).frame(height: 1)
                        callRow(call, leading: mark(call))
                    }
                }
            }
        }
    }

    private func callRow<Leading: View>(_ call: PersonCall, leading: Leading) -> some View {
        Button {
            Haptics.select()
            onPress(call)
        } label: {
            HStack(spacing: 8) {
                leading
                Text(CallWords.title(call))
                    .font(Theme.ui(13.5))
                    .foregroundStyle(opens ? palette.ink : palette.secondary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Spacer(minLength: 8)
                if call.work != nil { WorkCallTag(call: call, brief: true) }
                if let proof = call.proof { ProofBadgeChip(badge: proof) }
                age(call)
                if opens {
                    IconView(icon: Icons.chevron, size: 10).foregroundStyle(palette.tertiary)
                }
            }
            .padding(.leading, 12)
            .padding(.trailing, 10)
            .padding(.vertical, 8)
            .frame(minHeight: Self.row)
            .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
    }

    private var bell: some View {
        IconView(icon: Icons.bell, size: 13)
            .foregroundStyle(calls.allSatisfy(\.isUpdating) ? palette.tertiary : palette.warn)
            .frame(width: 14, height: 14)
    }

    private func mark(_ call: PersonCall) -> some View {
        AskerMark(
            agentId: call.asker.agentId, provider: call.asker.cli, name: CallWords.askerName(call),
            chief: call.asker.chief == true, asking: !call.isUpdating, size: 14)
    }

    private func age(_ call: PersonCall) -> some View {
        Text(call.isUpdating ? CallWords.updating : Format.age(Format.date(millis: call.raisedAt)))
            .font(Theme.ui(12))
            .monospacedDigit()
            .foregroundStyle(call.isUpdating ? palette.secondary : palette.tertiary)
            .lineLimit(1)
    }
}
