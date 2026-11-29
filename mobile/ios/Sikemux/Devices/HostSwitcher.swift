import SwiftUI

/// Counts pending asks (open calls + blocked agents without a duplicate call) and working agents for a host view.
func hostActivityCounts(_ view: DeviceView?) -> (asks: Int, working: Int) {
    guard let view else { return (0, 0) }
    let openCalls = (view.calls ?? []).filter { $0.state == .open }
    let callAgents = Set(openCalls.map(\.asker.agentId))
    let blocked = view.inbox.agents.filter { agent in
        agent.snoozedUntil == nil && agent.settledAt == nil
            && (agent.group == .blocked || agent.turn?.state == .needsYou)
            && !callAgents.contains(agent.agentId)
    }
    .count
    return (openCalls.count + blocked, view.inbox.working)
}

/// Horizontal strip of 1-tap host switcher pills rendered directly under the Home header when 2+ hosts are paired:
/// All (unified view) + one pill per host with status dot and live asks/working badge, plus a pinned hosts button.
struct HostSwitcher: View {
    @Environment(\.palette) private var palette
    let devices: [PairedDevice]
    let accountHosts: [WireDevice]
    let selectedCore: String?
    let onSelect: (String?) -> Void
    let onOpenHosts: () -> Void
    let onManageHost: (PairedDevice) -> Void

    var body: some View {
        if devices.count >= 2 {
            HStack(spacing: 0) {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        allPill
                        ForEach(devices) { device in
                            let onAccount = accountHosts.first { $0.key == device.core }
                            let label = onAccount.map(\.name).flatMap { $0.isEmpty ? nil : $0 } ?? device.displayName
                            HostPill(
                                device: device, label: label, selected: selectedCore == device.core,
                                onSelect: { onSelect(device.core) }, onManage: { onManageHost(device) })
                        }
                    }
                    .padding(.leading, 16)
                    .padding(.trailing, 8)
                }
                Button {
                    Haptics.tap()
                    onOpenHosts()
                } label: {
                    IconView(icon: Icons.more, size: 16)
                        .foregroundStyle(palette.tertiary)
                        .frame(width: 32, height: 32)
                        .background(
                            RoundedRectangle(cornerRadius: 9, style: .continuous).fill(palette.raised.opacity(0.72))
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 9, style: .continuous).strokeBorder(
                                palette.border, lineWidth: 1)
                        )
                        .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
                .padding(.leading, 4)
                .padding(.trailing, 16)
                .accessibilityLabel("Manage hosts")
            }
            .padding(.bottom, 8)
        }
    }

    private var allPill: some View {
        let on = selectedCore == nil
        return Button {
            if !on { Haptics.select() }
            onSelect(nil)
        } label: {
            Text("All")
                .font(Theme.ui(13, .medium))
                .foregroundStyle(on ? palette.ink : palette.secondary)
                .padding(.horizontal, 11)
                .frame(minHeight: 32)
                .background(
                    RoundedRectangle(cornerRadius: 9, style: .continuous).fill(
                        on ? palette.active : palette.raised.opacity(0.72))
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 9, style: .continuous).strokeBorder(
                        on ? palette.borderStrong : palette.border, lineWidth: 1)
                )
                .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
        .accessibilityAddTraits(on ? [.isSelected, .isButton] : .isButton)
    }
}

private struct HostPill: View {
    @Environment(\.palette) private var palette
    let device: PairedDevice
    let label: String
    let selected: Bool
    let onSelect: () -> Void
    let onManage: () -> Void
    @State private var held = false

    var body: some View {
        let live = Hub.shared.live(device.core)
        let status = HostStatus(live, device: device)
        let showOnline = status.online || (status.stale && live.quietReconnect)
        let connecting = !showOnline && status.connecting && status.problem == nil
        let counts = hostActivityCounts(live.view)

        Button {
            if held {
                held = false
            } else {
                Haptics.select()
                onSelect()
            }
        } label: {
            HStack(spacing: 6) {
                pillDot(online: showOnline, connecting: connecting)
                Text(label)
                    .font(Theme.ui(13, .medium))
                    .foregroundStyle(selected ? palette.ink : palette.secondary)
                    .lineLimit(1)
                    .frame(maxWidth: 140)
                if counts.asks > 0 {
                    Text("\(counts.asks)")
                        .font(Theme.ui(11, .semibold))
                        .monospacedDigit()
                        .foregroundStyle(palette.warn)
                } else if counts.working > 0 {
                    Text("\(counts.working)")
                        .font(Theme.ui(11, .semibold))
                        .monospacedDigit()
                        .foregroundStyle(palette.live)
                }
            }
            .padding(.horizontal, 11)
            .frame(minHeight: 32)
            .background(
                RoundedRectangle(cornerRadius: 9, style: .continuous).fill(
                    selected ? palette.active : palette.raised.opacity(0.72))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 9, style: .continuous).strokeBorder(
                    selected ? palette.borderStrong : palette.border, lineWidth: 1)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
        .simultaneousGesture(
            LongPressGesture().onEnded { _ in
                held = true
                Haptics.tap()
                onManage()
            }
        )
        .accessibilityLabel(label)
        .accessibilityAddTraits(selected ? [.isSelected, .isButton] : .isButton)
    }

    @ViewBuilder
    private func pillDot(online: Bool, connecting: Bool) -> some View {
        if online {
            Circle().fill(palette.live).frame(width: 7, height: 7)
        } else if connecting {
            Circle().fill(palette.warn).frame(width: 7, height: 7)
        } else {
            Circle().strokeBorder(palette.rest, lineWidth: 1.5).frame(width: 7, height: 7)
        }
    }
}
