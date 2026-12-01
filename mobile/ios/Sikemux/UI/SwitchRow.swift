import SwiftUI

struct AuraSwitchStyle: ToggleStyle {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    @Environment(\.isEnabled) private var enabled

    private static let trackWidth: CGFloat = 42
    private static let trackHeight: CGFloat = 24
    private static let thumbSize: CGFloat = 18
    private static let thumbInset: CGFloat = 3
    private static var travel: CGFloat { trackWidth - thumbSize - thumbInset * 2 }

    func makeBody(configuration: Configuration) -> some View {
        let on = configuration.isOn
        let onThumb = palette.isLight ? palette.ground : palette.ink
        Button {
            Haptics.select()
            if still {
                configuration.isOn.toggle()
            } else {
                withAnimation(.spring(response: 0.24, dampingFraction: 0.82)) {
                    configuration.isOn.toggle()
                }
            }
        } label: {
            ZStack(alignment: .leading) {
                Capsule()
                    .fill(on ? palette.accent : palette.sunken)
                    .overlay(Capsule().strokeBorder(on ? palette.accent : palette.borderStrong, lineWidth: 1))
                    .frame(width: Self.trackWidth, height: Self.trackHeight)
                Circle()
                    .fill(on ? onThumb : palette.tertiary)
                    .frame(width: Self.thumbSize, height: Self.thumbSize)
                    .offset(x: on ? Self.thumbInset + Self.travel : Self.thumbInset)
            }
            .frame(minWidth: 44, minHeight: 36)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .opacity(enabled ? 1 : 0.45)
        .accessibilityAddTraits(.isToggle)
        .accessibilityValue(on ? "On" : "Off")
    }
}

struct SwitchRow<Detail: View>: View {
    @Environment(\.palette) private var palette
    let icon: IconDef
    let title: String
    @Binding var isOn: Bool
    var disabled = false
    @ViewBuilder var detail: Detail

    var body: some View {
        HStack(spacing: 12) {
            IconView(icon: icon, size: 18)
                .foregroundStyle(palette.secondary)
                .frame(width: 18, height: 18)
            VStack(alignment: .leading, spacing: 2) {
                Text(LocalizedStringKey(title))
                    .font(Theme.ui(14.5, .medium))
                    .tracking(-0.15)
                    .foregroundStyle(palette.ink)
                detail
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Toggle(title, isOn: $isOn)
                .labelsHidden()
                .toggleStyle(AuraSwitchStyle())
                .disabled(disabled)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .frame(minHeight: 46)
    }
}

extension SwitchRow where Detail == EmptyView {
    init(icon: IconDef, title: String, isOn: Binding<Bool>, disabled: Bool = false) {
        self.init(icon: icon, title: title, isOn: isOn, disabled: disabled) { EmptyView() }
    }
}
