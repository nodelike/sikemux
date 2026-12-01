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

/// Horizontal strip of 1-tap host switcher pills rendered directly under the Home header when 2+ hosts exist:
/// All (unified view) + one pill per host (paired or unpaired) with status dot, plus a pinned hosts button.
struct HostSwitcher: View {
    @Environment(\.palette) private var palette
    let devices: [PairedDevice]
    let accountHosts: [WireDevice]
    let unpaired: [WireDevice]
    let selectedCore: String?
    let onSelect: (String?) -> Void
    let onOpenHosts: () -> Void
    let onManageHost: (PairedDevice) -> Void

    var body: some View {
        if devices.count + unpaired.count >= 2 {
            let entries = buildEntries()
            HStack(spacing: 0) {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        allPill
                        ForEach(entries) { entry in
                            HostPill(
                                label: entry.label,
                                dotState: entry.dotState,
                                workingCount: entry.workingCount,
                                selected: selectedCore == entry.core,
                                onSelect: { onSelect(entry.core) },
                                onManage: {
                                    if let device = entry.device {
                                        onManageHost(device)
                                    } else {
                                        onOpenHosts()
                                    }
                                })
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

    private func buildEntries() -> [HostPillEntry] {
        var entries: [HostPillEntry] = []
        entries.reserveCapacity(devices.count + unpaired.count)
        for device in devices {
            let live = Hub.shared.live(device.core)
            let status = HostStatus(live, device: device)
            let showOnline = status.online || (status.stale && live.quietReconnect)
            let connecting = !showOnline && status.connecting && status.problem == nil
            let dotState: HostDotState = showOnline ? .online : connecting ? .connecting : .offline
            let onAccount = accountHosts.first { $0.key == device.core }
            let label = onAccount.map(\.name).flatMap { $0.isEmpty ? nil : $0 } ?? device.displayName
            let working = showOnline ? hostActivityCounts(live.view).working : 0
            entries.append(
                HostPillEntry(
                    core: device.core, label: label, dotState: dotState, workingCount: working,
                    device: device, order: entries.count))
        }
        for host in unpaired {
            let isJoining: Bool =
                if case .joining = HostJoins.shared.states[host.key] { true } else { false }
            entries.append(
                HostPillEntry(
                    core: host.key, label: host.name, dotState: isJoining ? .connecting : .offline,
                    workingCount: 0, device: nil, order: entries.count))
        }
        return entries.sorted { ($0.dotState.rawValue, $0.order) < ($1.dotState.rawValue, $1.order) }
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

private enum HostDotState: Int {
    case online = 0
    case connecting = 1
    case offline = 2
}

private struct HostPillEntry: Identifiable {
    let core: String
    let label: String
    let dotState: HostDotState
    let workingCount: Int
    let device: PairedDevice?
    let order: Int

    var id: String { core }
}

private struct HostPill: View {
    @Environment(\.palette) private var palette
    let label: String
    let dotState: HostDotState
    let workingCount: Int
    let selected: Bool
    let onSelect: () -> Void
    let onManage: () -> Void
    @State private var held = false

    var body: some View {
        Button {
            if held {
                held = false
            } else {
                Haptics.select()
                onSelect()
            }
        } label: {
            HStack(spacing: 6) {
                Circle().fill(dotColor).frame(width: 7, height: 7)
                Text(label)
                    .font(Theme.ui(13, .medium))
                    .foregroundStyle(selected ? palette.ink : palette.secondary)
                    .lineLimit(1)
                    .frame(maxWidth: 140)
                if workingCount > 0 {
                    Text("\(workingCount)")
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

    private var dotColor: Color {
        switch dotState {
        case .online: palette.live
        case .connecting: palette.warn
        case .offline: palette.danger
        }
    }
}
