import SwiftUI

struct InsetSectionLabel: View {
    @Environment(\.palette) private var palette
    let text: String
    var first = false

    init(_ text: String, first: Bool = false) {
        self.text = text
        self.first = first
    }

    var body: some View {
        Text(LocalizedStringKey(text))
            .textCase(.uppercase)
            .font(Theme.ui(10.5, .semibold))
            .tracking(0.85)
            .foregroundStyle(palette.inkFaint)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 6)
            .padding(.top, first ? 2 : 14)
            .padding(.bottom, 6)
    }
}

struct InsetCard<Content: View>: View {
    @Environment(\.palette) private var palette
    @ViewBuilder var content: Content

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: Radius.card, style: .continuous)
        VStack(spacing: 0) { content }
            .frame(maxWidth: .infinity)
            .background(shape.fill(palette.raised))
            .clipShape(shape)
            .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
    }
}

struct InsetDivider: View {
    @Environment(\.palette) private var palette
    var inset: CGFloat = 44

    var body: some View {
        Hairline(color: palette.border)
            .padding(.leading, inset)
    }
}

struct InsetRowLabel<End: View>: View {
    @Environment(\.palette) private var palette
    let icon: IconDef
    let title: String
    var iconColor: Color?
    var titleColor: Color?
    @ViewBuilder var end: End

    var body: some View {
        HStack(spacing: 12) {
            IconView(icon: icon, size: 18)
                .foregroundStyle(iconColor ?? palette.secondary)
                .frame(width: 18, height: 18)
            Text(LocalizedStringKey(title))
                .font(Theme.ui(14.5, .medium))
                .tracking(-0.15)
                .foregroundStyle(titleColor ?? palette.ink)
                .lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
            end
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .frame(minHeight: 46)
        .contentShape(Rectangle())
    }
}

struct InsetActionRow<End: View>: View {
    let icon: IconDef
    let title: String
    var iconColor: Color?
    var titleColor: Color?
    var disabled = false
    var action: () -> Void
    @ViewBuilder var end: End

    var body: some View {
        Button(action: action) {
            InsetRowLabel(icon: icon, title: title, iconColor: iconColor, titleColor: titleColor) { end }
        }
        .buttonStyle(InsetRowPressStyle())
        .disabled(disabled)
        .opacity(disabled ? 0.55 : 1)
    }
}

extension InsetActionRow where End == EmptyView {
    init(
        icon: IconDef, title: String, iconColor: Color? = nil, titleColor: Color? = nil, disabled: Bool = false,
        action: @escaping () -> Void
    ) {
        self.init(
            icon: icon, title: title, iconColor: iconColor, titleColor: titleColor, disabled: disabled, action: action
        ) { EmptyView() }
    }
}

struct InsetRowPressStyle: ButtonStyle {
    @Environment(\.palette) private var palette

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(configuration.isPressed ? palette.active : .clear)
    }
}
