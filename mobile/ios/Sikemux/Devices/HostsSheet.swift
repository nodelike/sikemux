import SwiftUI

/// Bottom sheet for viewing all paired hosts (versions, connection state, activity), switching or managing/forgetting a
/// host, and pairing a new host.
struct HostsSheet: View {
    enum Mode: Equatable {
        case list
        case pair
        case manage(String)
    }

    @Environment(\.palette) private var palette
    let devices: [PairedDevice]
    let selectedCore: String?
    let initialHost: PairedDevice?
    let onSelect: (String?) -> Void
    let onClose: () -> Void
    @State private var mode: Mode = .list
    private let accountHosts = AccountHosts.shared

    var body: some View {
        let hosts = accountHosts.hosts
        let listed = accountHosts.loaded && accountHosts.problem == nil
        let unpaired = hosts.filter { host in !devices.contains { $0.core == host.key } }
        let managing: PairedDevice? = {
            if case .manage(let core) = mode { return devices.first { $0.core == core } }
            return nil
        }()

        Group {
            if let managing {
                let onAccount = hosts.first { $0.key == managing.core }
                HostManageBody(
                    device: managing,
                    accountName: onAccount?.name,
                    accountPlatform: onAccount?.platform,
                    onBack: { mode = .list },
                    onClose: onClose)
            } else if mode == .pair {
                pairBody
            } else {
                listBody(hosts: hosts, unpaired: unpaired, listed: listed)
            }
        }
        .onAppear {
            mode = initialHost.map { .manage($0.core) } ?? .list
        }
    }

    private func listBody(hosts: [WireDevice], unpaired: [WireDevice], listed: Bool) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .firstTextBaseline) {
                Text("Hosts")
                    .font(Theme.ui(17, .semibold))
                    .tracking(-0.35)
                    .foregroundStyle(palette.ink)
                Spacer()
                Text("\(devices.count)").metaStyle(palette).monospacedDigit()
            }
            .padding(.horizontal, 4)

            if !devices.isEmpty {
                VStack(spacing: 0) {
                    ForEach(Array(devices.enumerated()), id: \.element.core) { index, device in
                        let onAccount = hosts.first { $0.key == device.core }
                        let selected = devices.count + unpaired.count > 1 && selectedCore == device.core
                        HostSheetRow(
                            device: device,
                            accountName: onAccount?.name,
                            accountPlatform: onAccount?.platform,
                            offAccount: listed && onAccount == nil,
                            selected: selected,
                            divided: index > 0,
                            onSelect: {
                                Haptics.select()
                                if devices.count + unpaired.count > 1 {
                                    onSelect(device.core)
                                    onClose()
                                } else {
                                    mode = .manage(device.core)
                                }
                            },
                            onManage: {
                                Haptics.tap()
                                mode = .manage(device.core)
                            })
                    }
                }
                .background(RoundedRectangle(cornerRadius: Radius.card, style: .continuous).fill(palette.raised))
                .clipShape(RoundedRectangle(cornerRadius: Radius.card, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: Radius.card, style: .continuous).strokeBorder(
                        palette.border, lineWidth: 1))
            }

            ForEach(unpaired, id: \.key) { AccountHostCard(host: $0) }

            Button {
                Haptics.tap()
                mode = .pair
            } label: {
                HStack(spacing: 10) {
                    IconView(icon: Icons.plus, size: 17).foregroundStyle(palette.accent)
                    Text("Pair a host")
                        .font(Theme.ui(15, .semibold))
                        .foregroundStyle(palette.accent)
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 10)
                .frame(minHeight: 46)
                .contentShape(Rectangle())
            }
            .buttonStyle(PressFade())
        }
        .padding(.horizontal, 2)
    }

    private var pairBody: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Button {
                    mode = .list
                } label: {
                    IconView(icon: Icons.chevron, size: 18)
                        .rotationEffect(.degrees(180))
                        .foregroundStyle(palette.secondary)
                        .frame(width: 36, height: 36)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .padding(.leading, -8)
                .accessibilityLabel("Back")
                Spacer()
                Text("Pair a host").font(Theme.ui(16, .semibold)).foregroundStyle(palette.ink)
                Spacer()
                Color.clear.frame(width: 36, height: 36)
            }
            HostSlot()
            BringItIn(onCode: onClose)
        }
        .padding(.horizontal, 2)
    }
}

private func hostVersionLabel(_ device: PairedDevice) -> String? {
    let parts = [device.channelLabel, device.version.map { "v\($0)" }].compactMap { $0 }
    return parts.isEmpty ? nil : parts.joined(separator: " · ")
}

private struct HostSheetRow: View {
    @Environment(\.palette) private var palette
    let device: PairedDevice
    let accountName: String?
    let accountPlatform: Platform?
    let offAccount: Bool
    let selected: Bool
    let divided: Bool
    let onSelect: () -> Void
    let onManage: () -> Void

    var body: some View {
        let live = Hub.shared.live(device.core)
        let status = HostStatus(live, device: device)
        let showOnline = status.online || (status.stale && live.quietReconnect)
        let connecting = !showOnline && status.connecting && status.problem == nil
        let counts = hostActivityCounts(live.view)
        let version = hostVersionLabel(device)
        let state =
            offAccount
            ? String(localized: "Not on your account")
            : showOnline
                ? (live.view.map(HostStatus.summary) ?? String(localized: "Online"))
                : status.line
        let accessNote = device.access == .watch ? String(localized: "Watch only") : nil
        let meta = [version, accessNote, state].compactMap { $0 }.joined(separator: " · ")
        let name = accountName.flatMap { $0.isEmpty ? nil : $0 } ?? device.displayName
        let hostKind = resolveHostKind(
            viewKind: live.view?.hostKind, infoKind: live.host?.kind, savedKind: device.hostKind,
            platform: accountPlatform, model: device.model)

        HStack(spacing: 0) {
            Button(action: onSelect) {
                HStack(spacing: 12) {
                    IconView(icon: hostKind.icon, size: 22)
                        .foregroundStyle(
                            showOnline || connecting ? hostKind.tint(in: palette) : palette.tertiary
                        )
                        .frame(width: 28, height: 28)
                        .overlay(alignment: .bottomTrailing) {
                            Circle()
                                .fill(showOnline ? palette.live : connecting ? palette.warn : palette.danger)
                                .overlay(
                                    Circle().strokeBorder(palette.raised, lineWidth: 2)
                                )
                                .frame(width: 9, height: 9)
                                .offset(x: 2, y: 0)
                        }
                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 6) {
                            Text(name)
                                .font(Theme.ui(15, .semibold))
                                .tracking(-0.2)
                                .foregroundStyle(showOnline || connecting ? palette.ink : palette.tertiary)
                                .lineLimit(1)
                            if selected {
                                IconView(icon: Icons.check, size: 14).foregroundStyle(palette.accent)
                            }
                        }
                        metaLine(meta: meta, working: counts.working, asks: counts.asks)
                            .lineLimit(1)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(.vertical, 10)
                .contentShape(Rectangle())
            }
            .buttonStyle(PressFade())
            .accessibilityAddTraits(selected ? [.isSelected, .isButton] : .isButton)

            IconButton(icon: Icons.more, label: "Host options", action: onManage)
        }
        .padding(.leading, 12)
        .padding(.trailing, 4)
        .frame(minHeight: 58)
        .background(selected ? palette.active : .clear)
        .overlay(alignment: .top) { if divided { Rectangle().fill(palette.border).frame(height: 1) } }
    }

    private func metaLine(meta: String, working: Int, asks: Int) -> Text {
        var result = Text(meta).font(Theme.ui(12)).foregroundStyle(palette.tertiary)
        if working > 0 {
            result =
                result
                + Text(" · \(working) working").font(Theme.ui(12)).foregroundStyle(palette.live)
        }
        if asks > 0 {
            let word = asks == 1 ? String(localized: "ask") : String(localized: "asks")
            result =
                result
                + Text(" · \(asks) \(word)").font(Theme.ui(12)).foregroundStyle(palette.warn)
        }
        return result
    }
}

private struct HostManageBody: View {
    @Environment(\.palette) private var palette
    let device: PairedDevice
    let accountName: String?
    let accountPlatform: Platform?
    let onBack: () -> Void
    let onClose: () -> Void
    @State private var forget = Forgetting()

    var body: some View {
        let live = Hub.shared.live(device.core)
        let status = HostStatus(live, device: device)
        let name = accountName.flatMap { $0.isEmpty ? nil : $0 } ?? device.displayName
        let hostKind = resolveHostKind(
            viewKind: live.view?.hostKind, infoKind: live.host?.kind, savedKind: device.hostKind,
            platform: accountPlatform, model: device.model)
        let detail = [
            hostVersionLabel(device),
            device.access == .watch ? String(localized: "Watch only") : nil,
            status.line,
        ]
        .compactMap { $0 }.joined(separator: " · ")

        VStack(spacing: 12) {
            HStack {
                Button(action: onBack) {
                    IconView(icon: Icons.chevron, size: 18)
                        .rotationEffect(.degrees(180))
                        .foregroundStyle(palette.secondary)
                        .frame(width: 36, height: 36)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .padding(.leading, -8)
                .accessibilityLabel("Back")
                Spacer()
                Text(name).font(Theme.ui(16, .semibold)).foregroundStyle(palette.ink).lineLimit(1)
                Spacer()
                Color.clear.frame(width: 36, height: 36)
            }
            VStack(spacing: 10) {
                PromptGlyph(icon: hostKind.icon, small: true, tint: hostKind.tint(in: palette))
                Text(detail).metaStyle(palette).multilineTextAlignment(.center).lineLimit(2)
            }
            .padding(.vertical, 6)
            if device.access == .full {
                ActionButton("Paired devices") {
                    onClose()
                    Router.shared.push(.pairing(core: device.core))
                }
            }
            ActionButton(forget.busy ? "Forgetting…" : "Forget this host", kind: .danger, icon: Icons.trash) {
                Task { await forget.leave(device, done: onClose) }
            }
            .disabled(forget.busy)
            .padding(.top, 4)
        }
        .padding(.horizontal, 4)
    }
}

/// Compact host picker opened when starting a new chat from All-hosts mode with 2+ full-access hosts.
struct NewChatHostSheet: View {
    @Environment(\.palette) private var palette
    let devices: [PairedDevice]
    let accountHosts: [WireDevice]
    let onPick: (String) -> Void
    let onClose: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("New chat on")
                .font(Theme.ui(17, .semibold))
                .tracking(-0.35)
                .foregroundStyle(palette.ink)
                .padding(.horizontal, 4)
            VStack(spacing: 0) {
                ForEach(Array(devices.enumerated()), id: \.element.core) { index, device in
                    let onAccount = accountHosts.first { $0.key == device.core }
                    let label = onAccount.map(\.name).flatMap { $0.isEmpty ? nil : $0 } ?? device.displayName
                    NewChatHostRow(
                        device: device, label: label, divided: index > 0,
                        onPick: {
                            Haptics.tap()
                            onClose()
                            onPick(device.core)
                        })
                }
            }
            .background(RoundedRectangle(cornerRadius: Radius.card, style: .continuous).fill(palette.raised))
            .clipShape(RoundedRectangle(cornerRadius: Radius.card, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: Radius.card, style: .continuous).strokeBorder(
                    palette.border, lineWidth: 1))
        }
        .padding(.horizontal, 2)
    }
}

private struct NewChatHostRow: View {
    @Environment(\.palette) private var palette
    let device: PairedDevice
    let label: String
    let divided: Bool
    let onPick: () -> Void

    var body: some View {
        let live = Hub.shared.live(device.core)
        let status = HostStatus(live, device: device)
        let showOnline = status.online || (status.stale && live.quietReconnect)
        let sub = showOnline ? (status.facts.isEmpty ? String(localized: "Online") : status.facts) : status.line

        Button(action: onPick) {
            HStack(spacing: 12) {
                if showOnline {
                    Circle().fill(palette.live).frame(width: 8, height: 8)
                } else {
                    Circle().fill(palette.danger).frame(width: 8, height: 8)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text(label).font(Theme.ui(15, .semibold)).foregroundStyle(palette.ink).lineLimit(1)
                    Text(sub).font(Theme.ui(12)).foregroundStyle(palette.tertiary).lineLimit(1)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                IconView(icon: Icons.chevron, size: 14).foregroundStyle(palette.tertiary)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 12)
            .frame(minHeight: 54)
            .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
        .disabled(!showOnline)
        .opacity(showOnline ? 1 : 0.45)
        .overlay(alignment: .top) { if divided { Rectangle().fill(palette.border).frame(height: 1) } }
    }
}
