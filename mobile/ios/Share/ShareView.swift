import SwiftUI

struct ShareView: View {
    @Environment(\.colorScheme) private var colorScheme
    let openApp: () -> Void
    let done: () -> Void

    private var palette: Palette { colorScheme == .light ? .day : .standard }
    /// Cards are white in a light theme (DESIGN.md).
    private var cardFill: Color { colorScheme == .light ? .white : palette.raised }

    var body: some View {
        GeometryReader { space in
            ScrollView {
                card
                    .padding(.horizontal, 20)
                    .padding(.vertical, 24)
                    .frame(maxWidth: .infinity, minHeight: space.size.height)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
        .background(palette.ground.ignoresSafeArea())
    }

    private var card: some View {
        VStack(spacing: 0) {
            IconView(icon: Icons.brand, size: 26)
                .foregroundStyle(palette.ink)
                .frame(width: 52, height: 52)
                .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(palette.sunken))
                .accessibilityHidden(true)
            Text("Sharing is being upgraded")
                .font(Theme.ui(19, .semibold))
                .foregroundStyle(palette.ink)
                .padding(.top, 18)
                .accessibilityAddTraits(.isHeader)
            Text("Soon you can share straight to a chat from here. Nothing was sent this time.")
                .font(Theme.ui(15))
                .foregroundStyle(palette.secondary)
                .lineSpacing(3)
                .padding(.top, 8)
            VStack(spacing: 8) {
                Button(action: openApp) {
                    label("Open Sikemux", ink: palette.ground, fill: palette.accent)
                }
                Button(action: done) {
                    label("Done", ink: palette.ink, fill: palette.active)
                }
            }
            .buttonStyle(PressedFade())
            .padding(.top, 24)
        }
        .multilineTextAlignment(.center)
        .fixedSize(horizontal: false, vertical: true)
        .padding(20)
        .padding(.top, 8)
        .frame(maxWidth: 380)
        .background(RoundedRectangle(cornerRadius: 20, style: .continuous).fill(cardFill))
        .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).strokeBorder(palette.border, lineWidth: 1))
    }

    private func label(_ title: LocalizedStringKey, ink: Color, fill: Color) -> some View {
        Text(title)
            .font(Theme.ui(15.5, .semibold))
            .foregroundStyle(ink)
            .frame(maxWidth: .infinity)
            .frame(height: 48)
            .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(fill))
    }
}

private struct PressedFade: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.opacity(configuration.isPressed ? 0.75 : 1)
    }
}
