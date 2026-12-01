import SwiftUI

/// A flat row in a sheet with a switch at its end, separated by hairlines.
struct SwitchRow<Detail: View>: View {
    @Environment(\.palette) private var palette
    let icon: IconDef
    let title: String
    @Binding var isOn: Bool
    var disabled = false
    @ViewBuilder var detail: Detail

    var body: some View {
        HStack(spacing: 12) {
            IconView(icon: icon, size: 18).foregroundStyle(palette.secondary)
            VStack(alignment: .leading, spacing: 0) {
                Text(LocalizedStringKey(title)).font(Theme.ui(15, .medium)).tracking(-0.15).foregroundStyle(palette.ink)
                detail
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Toggle(title, isOn: $isOn)
                .labelsHidden()
                .tint(palette.live)
                .disabled(disabled)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 8)
        .frame(minHeight: 50)
    }
}

extension SwitchRow where Detail == EmptyView {
    init(icon: IconDef, title: String, isOn: Binding<Bool>, disabled: Bool = false) {
        self.init(icon: icon, title: title, isOn: isOn, disabled: disabled) { EmptyView() }
    }
}
