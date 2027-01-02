import SwiftUI

let homeCornerClearance: CGFloat = bottomGap + 92

struct HomeCornerOverlay: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    let pendingAsks: Int
    let onAsksTab: Bool
    let onToggleAsks: () -> Void
    let onNewChat: (() -> Void)?

    private static let glide: Animation = .timingCurve(0.22, 0.9, 0.24, 1, duration: 0.30)

    var body: some View {
        ZStack(alignment: .bottomTrailing) {
            VStack(spacing: 0) {
                Spacer(minLength: 0)
                LinearGradient(
                    stops: [
                        .init(color: palette.ground.opacity(0), location: 0),
                        .init(color: palette.ground.opacity(0.72), location: 0.52),
                        .init(color: palette.ground, location: 0.84),
                        .init(color: palette.ground, location: 1),
                    ],
                    startPoint: .top,
                    endPoint: .bottom
                )
                .frame(height: 124)
            }
            .ignoresSafeArea(edges: .bottom)
            .allowsHitTesting(false)

            HStack(spacing: 10) {
                if pendingAsks > 0 {
                    PendingAsksPill(
                        count: pendingAsks,
                        active: onAsksTab,
                        action: onToggleAsks
                    )
                    .transition(
                        still
                            ? .opacity
                            : .asymmetric(
                                insertion: .move(edge: .trailing).combined(with: .opacity).combined(
                                    with: .scale(scale: 0.92)),
                                removal: .move(edge: .trailing).combined(with: .opacity).combined(
                                    with: .scale(scale: 0.92))
                            )
                    )
                }

                if let onNewChat {
                    NewChatFab(action: onNewChat)
                }
            }
            .animation(still ? nil : Self.glide, value: pendingAsks > 0)
            .padding(.trailing, 16)
            .padding(.bottom, bottomGap)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomTrailing)
    }
}

private struct PendingAsksPill: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    let count: Int
    let active: Bool
    let action: () -> Void

    var body: some View {
        let idleBackground =
            blendColor(palette.raised, palette.warn, fraction: palette.isLight ? 0.14 : 0.08)
        let label = count == 1 ? String(localized: "1 ask") : String(localized: "\(count) asks")

        Button {
            Haptics.tap()
            action()
        } label: {
            HStack(spacing: 8) {
                IconView(icon: Icons.bell, size: 17)
                Text(label)
                    .font(Theme.ui(14.5, .semibold))
                    .tracking(-0.1)
                    .monospacedDigit()
            }
            .foregroundStyle(active ? palette.ground : palette.warn)
            .padding(.leading, 13)
            .padding(.trailing, 16)
            .frame(height: 44)
            .background(Capsule().fill(active ? palette.warn : idleBackground))
            .overlay(
                Capsule().strokeBorder(
                    active ? Color.clear : palette.warn.opacity(0.30),
                    lineWidth: 1
                )
            )
            .shadow(
                color: .black.opacity(palette.isLight ? 0.10 : 0.6), radius: palette.isLight ? 8 : 14,
                y: palette.isLight ? 3 : 8
            )
            .contentShape(Capsule())
        }
        .buttonStyle(PressFade())
        .animation(still ? nil : .easeOut(duration: 0.14), value: active)
        .accessibilityLabel("\(label) waiting")
        .accessibilityAddTraits(active ? [.isSelected, .isButton] : .isButton)
    }
}

private struct NewChatFab: View {
    @Environment(\.palette) private var palette
    let action: () -> Void

    var body: some View {
        let topColor = blendColor(palette.accent, .white, fraction: 0.12)
        let bottomColor = blendColor(palette.accent, .black, fraction: 0.08)

        Button {
            Haptics.tap()
            action()
        } label: {
            IconView(icon: Icons.plus, size: 24)
                .foregroundStyle(palette.ground)
                .frame(width: 56, height: 56)
                .background(
                    Circle().fill(
                        LinearGradient(colors: [topColor, bottomColor], startPoint: .top, endPoint: .bottom)
                    )
                )
                .overlay(
                    Circle().strokeBorder(
                        LinearGradient(
                            colors: [.white.opacity(0.36), .clear],
                            startPoint: .top,
                            endPoint: .bottom
                        ),
                        lineWidth: 1
                    )
                )
                .shadow(
                    color: .black.opacity(palette.isLight ? 0.12 : 0.75), radius: palette.isLight ? 8 : 14,
                    y: palette.isLight ? 3 : 8
                )
                .shadow(color: palette.accent.opacity(palette.isLight ? 0.22 : 0.45), radius: 12, y: 6)
                .contentShape(Circle())
        }
        .buttonStyle(PressFade())
        .accessibilityLabel("New chat")
    }
}
