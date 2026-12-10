import SwiftUI

/// What the checks behind an ask said, as the Mac's badge words it: verified, failed or unverified.
struct ProofBadgeChip: View {
    @Environment(\.palette) private var palette
    let badge: ProofBadge

    var body: some View {
        let (icon, iconTint, textTint): (IconDef, Color, Color) =
            switch badge.state {
            case .verified: (Icons.shieldCheck, palette.live, palette.secondary)
            case .failed: (Icons.circleAlert, palette.danger, palette.danger)
            default: (Icons.warning, palette.warn, palette.warn)
            }
        let passed = badge.passed ?? 0
        let label = badge.state == .verified && passed > 1 ? "\(badge.label) (\(passed))" : badge.label
        HStack(spacing: 4) {
            IconView(icon: icon, size: 11).foregroundStyle(iconTint)
            Text(label).font(Theme.ui(11)).monospacedDigit().foregroundStyle(textTint).lineLimit(1)
        }
        .padding(.horizontal, 6)
        .frame(height: 19)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: 4))
        .overlay(RoundedRectangle(cornerRadius: 4).stroke(palette.border, lineWidth: 1))
        .fixedSize()
    }
}
