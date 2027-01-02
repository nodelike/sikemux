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
            HStack(spacing: 2) {
                ForEach(0..<bars, id: \.self) { idx in
                    let fill: Color =
                        if idx < currentIndex {
                            palette.tertiary
                        } else if idx == currentIndex {
                            palette.accent
                        } else {
                            palette.borderStrong
                        }
                    Rectangle().fill(fill).frame(height: 2)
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

struct StoryPrimaryActionButton: View {
    @Environment(\.palette) private var palette
    let label: String
    let enabled: Bool
    let onCommit: () -> Void

    var body: some View {
        Button(action: onCommit) {
            Text(label)
                .font(Theme.ui(15.5, .semibold))
                .foregroundStyle(palette.ground)
                .lineLimit(1)
                .truncationMode(.tail)
                .padding(.horizontal, 14)
                .frame(maxWidth: .infinity)
                .frame(height: 48)
                .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(palette.accent))
        }
        .buttonStyle(PressFade())
        .disabled(!enabled)
        .opacity(enabled ? 1 : 0.45)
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
                VStack(alignment: .leading, spacing: 0) {
                    SectionLabel("Just handled").padding(.horizontal, -8).padding(.bottom, 6)
                    Rectangle().fill(palette.border).frame(height: 1)
                    ForEach(recent) { record in
                        HStack(spacing: 10) {
                            Text(CallWords.title(record.call))
                                .font(Theme.ui(14))
                                .foregroundStyle(palette.ink)
                                .lineLimit(1)
                                .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
                            Text(record.summary)
                                .font(Theme.ui(13.5))
                                .foregroundStyle(palette.tertiary)
                                .lineLimit(1)
                                .layoutPriority(-1)
                            if record.undoable {
                                Button("Undo") { onUndoDecision(record) }
                                    .font(Theme.ui(13.5))
                                    .foregroundStyle(palette.tertiary)
                                    .frame(minHeight: 32)
                                    .padding(.horizontal, 4)
                                    .contentShape(Rectangle())
                                    .buttonStyle(PressFade())
                            }
                        }
                        .padding(.horizontal, 2)
                        .frame(minHeight: 44)
                        .overlay(alignment: .bottom) {
                            Rectangle().fill(palette.border.opacity(0.6)).frame(height: 1)
                        }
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
            parts.append(String(localized: "Next batch at \(AwaySheet.clock(Format.date(millis: nextDeckAtMs)))."))
        }
        return parts.joined(separator: " ")
    }
}
