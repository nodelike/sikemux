import SikemuxCore
import SwiftUI

/// The account a launcher runs on, as the core names it after the agent: "Claude · Work" is Work.
@MainActor private func accountName(_ launcher: LauncherInfo, core: String) -> String {
    let prefix = "\(Catalog.label(launcher.provider, core: core)) · "
    return launcher.label.hasPrefix(prefix) ? String(launcher.label.dropFirst(prefix.count)) : launcher.label
}

/// The accounts of one agent, for a new chat to start on.
struct AccountPicker: View {
    @Environment(\.palette) private var palette
    @Environment(\.hostCore) private var core
    let accounts: [LauncherInfo]
    let chosen: LauncherInfo
    let onChoose: (LauncherInfo) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                AgentMark(provider: chosen.provider, size: 20)
                Text(Catalog.label(chosen.provider, core: core)).font(Theme.ui(17, .semibold)).tracking(-0.35)
                    .foregroundStyle(palette.ink)
            }
            .padding(.horizontal, 4)
            SheetLabel("Account")
            VStack(spacing: 0) {
                ForEach(Array(accounts.enumerated()), id: \.element.id) { index, launcher in
                    let on = launcher.id == chosen.id
                    Button {
                        onChoose(launcher)
                    } label: {
                        HStack(spacing: 12) {
                            AgentMark(provider: launcher.provider, size: 18)
                            Text(accountName(launcher, core: core))
                                .font(Theme.ui(15.5, .medium))
                                .foregroundStyle(on ? palette.ink : palette.secondary)
                                .lineLimit(1)
                                .frame(maxWidth: .infinity, alignment: .leading)
                            if let need = AgentNeed(launcher) { Text(need.mark).metaStyle(palette) }
                            if on { IconView(icon: Icons.check, size: 17).foregroundStyle(palette.ink) }
                        }
                        .padding(.horizontal, 14)
                        .frame(minHeight: 52)
                        .background(on ? palette.active : .clear)
                        .overlay(alignment: .top) { if index > 0 { Rectangle().fill(palette.border).frame(height: 1) } }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(on ? [.isSelected] : [])
                }
            }
            .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(palette.raised))
            .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(palette.border, lineWidth: 1))
        }
    }
}
