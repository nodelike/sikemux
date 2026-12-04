import SwiftUI

/// One host: its agents, calls and artifacts, scoped to a project, with New chat for a phone with full access.
struct DeviceScreen: View {
    let core: String
    var linkedTab: Route.DeviceTab?

    var body: some View {
        DeviceStandalone(core: core, linkedTab: linkedTab).watching(core)
    }
}

private struct DeviceStandalone: View {
    @Environment(\.palette) private var palette
    let core: String
    let linkedTab: Route.DeviceTab?
    private let hub = Hub.shared
    @State private var searching = false
    @State private var picking = false
    @State private var options = false
    @State private var section: HomeSection = .agents
    @State private var followedLink = false

    var body: some View {
        let live = hub.live(core)
        let device = hub.device(core)
        let status = HostStatus(live, device: device)
        let showOnline = status.online || (status.stale && live.quietReconnect)
        let connecting = !showOnline && status.connecting && status.problem == nil
        let view = live.view
        let hostName = device?.displayName ?? String(localized: "Host")
        let scope = view?.project(id: device?.project)
        let pendingAsks = scope.map { $0.calls ?? 0 } ?? HostCalls.of(core).open(in: nil).count
        let onNewChat: (() -> Void)? =
            device?.access == .full && !status.unpaired && view != nil
            ? { Router.shared.push(.newChat(core: core, project: scope?.id)) }
            : nil

        Screen {
            if section != .asks || searching {
                Nav(
                    title: {
                        HostTitle(
                            name: hostName, online: showOnline, connecting: connecting,
                            project: view.map { DeviceBody.projectLabel($0, device: device) },
                            onPick: view.flatMap { !$0.workspace.projects.isEmpty ? { picking = true } : nil })
                    },
                    end: {
                        if view != nil, !status.unpaired {
                            if status.online && !searching && section != .artifacts {
                                IconButton(icon: Icons.search, label: "Search chats") {
                                    Haptics.tap()
                                    searching = true
                                }
                            }
                        }
                        if device != nil { IconButton(icon: Icons.more, label: "Options") { options = true } }
                    })
            }

            ZStack {
                DeviceBody(core: core, searching: $searching, section: section, onExitAsks: { section = .agents })
                if !searching && !status.unpaired && section != .asks && (pendingAsks > 0 || onNewChat != nil) {
                    HomeCornerOverlay(
                        pendingAsks: pendingAsks,
                        onAsksTab: section == .asks,
                        onToggleAsks: { section = section == .asks ? .agents : .asks },
                        onNewChat: onNewChat
                    )
                }
            }
        }
        .onAppear {
            guard !followedLink else { return }
            followedLink = true
            if let linkedTab { section = HomeSection(route: linkedTab) }
        }
        .onChange(of: linkedTab) { _, next in
            if let next { section = HomeSection(route: next) }
        }
        .sheet(shown: $options) {
            if let device { ForgetSheet(device: device) { options = false } }
        }
        .sheet(shown: $picking, tall: (view?.workspace.projects.count ?? 0) > 6, scrolls: false) {
            if let view {
                ProjectSheet(
                    device: device?.displayName, projects: view.workspace.projects, chosen: scope?.id,
                    all: HostStatus.summary(view),
                    tail: { ProjectTail(view: view, project: $0) },
                    onChoose: { nextProject in
                        picking = false
                        if let nextProject { ShareExtension.noteOpenProject(core: core, project: nextProject) }
                        hub.updateOptimistic(core) { $0.project = nextProject }
                    })
            }
        }
    }
}

/// Shared single-host content used both inside HomeScreen (for 1 paired host or a selected host pill) and DeviceScreen.
struct DeviceBody: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    let core: String
    @Binding var searching: Bool
    let section: HomeSection
    var onExitAsks: (() -> Void)? = nil
    private let hub = Hub.shared

    @State private var held: String?
    @State private var revealedCloseKey: String?
    @State private var closingTarget: CloseAgentTarget?

    var body: some View {
        let live = hub.live(core)
        let device = hub.device(core)
        let status = HostStatus(live, device: device)
        let view = live.view
        let hostName = device?.displayName ?? String(localized: "Host")
        let away: Bool = {
            if case .closed = live.status { return true }
            return status.problem != nil
        }()

        Group {
            if view == nil || status.unpaired {
                HostHead(
                    name: hostName, line: status.line, online: status.online,
                    connecting: !status.online && status.connecting && status.problem == nil)
            }
            if let view, searching, !status.unpaired {
                ChatSearch(
                    core: core, view: view, scope: view.project(id: device?.project), full: device?.access == .full,
                    hostName: hostName, onClose: { searching = false })
            } else if status.unpaired {
                Unpaired(device: device)
            } else if away && view == nil {
                unreachable(status, device)
            } else if let view {
                content(view, live: live, device: device, status: status, hostName: hostName)
            } else {
                Working().frame(maxWidth: .infinity, maxHeight: .infinity).padding(.bottom, 120)
            }
        }
    }

    @ViewBuilder
    private func unreachable(_ status: HostStatus, _ device: PairedDevice?) -> some View {
        let hostName = device?.displayName ?? String(localized: "this host")
        let words: (String, String?) =
            switch status.outdated {
            case .host: ("This host needs a newer Sikemux", nil)
            case .phone: ("Update this app", "This host runs a newer Sikemux.")
            case nil: ("Can't reach \(hostName)", "It may be asleep, offline, or have remote access turned off.")
            }
        Prompt(
            icon: status.outdated != nil ? Icons.download : (device?.kind ?? .laptop).icon, title: words.0,
            detail: words.1, fill: true
        ) {
            if status.outdated == nil {
                ActionButton("Try again") {
                    Haptics.tap()
                    hub.retry(core)
                }
                .padding(.top, 24)
            }
        }
    }

    @ViewBuilder
    private func content(
        _ view: DeviceView, live: HostLive, device: PairedDevice?, status: HostStatus, hostName: String
    ) -> some View {
        let scope = view.project(id: device?.project)
        let showOnline = status.online || (status.stale && live.quietReconnect)

        ZStack {
            switch section {
            case .agents:
                ScrollView(showsIndicators: false) {
                    DeviceAgents(
                        core: core, view: view, scope: scope, provider: nil,
                        full: device?.access == .full,
                        stale: !showOnline,
                        hostName: hostName,
                        onHold: device?.access == .full ? { held = $0 } : nil,
                        revealedCloseKey: revealedCloseKey,
                        onRevealCloseChange: { key, isRevealed in
                            if isRevealed {
                                revealedCloseKey = key
                            } else if revealedCloseKey == key {
                                revealedCloseKey = nil
                            }
                        },
                        onRequestClose: { target in
                            revealedCloseKey = target.rowKey
                            closingTarget = target
                        }
                    )
                    .padding(.horizontal, 16)
                    .padding(.bottom, homeCornerClearance)
                }
                .scrollDismissesKeyboard(.interactively)
                .refreshable {
                    hub.retry(core)
                    await hub.reloadDevices()
                }
                .pausesBackdrop()
                .opacity(showOnline ? 1 : 0.5)
                .accessibilityHint(showOnline ? "" : "Out of date until the host answers again")
            case .asks:
                CallsTab(core: core, view: view, scope: scope, onBack: onExitAsks)
                    .pausesBackdrop()
                    .opacity(showOnline ? 1 : 0.5)
                    .accessibilityHint(showOnline ? "" : "Out of date until the host answers again")
            case .artifacts:
                deviceTabScroll(showOnline: showOnline, isArtifacts: true) {
                    ArtifactsTab(core: core, view: view, scope: scope, active: true)
                }
            }
        }
        .animation(still ? nil : .easeOut(duration: 0.09), value: section)
        .frame(maxHeight: .infinity)
        .sheet(shown: Binding(get: { held != nil }, set: { if !$0 { held = nil } })) {
            if let shown = view.inbox.agents.first(where: { $0.agentId == held }) {
                AwaySheet(core: core, shown: shown) { held = nil }
            }
        }
        .sheet(
            shown: Binding(
                get: { closingTarget != nil },
                set: {
                    if !$0 {
                        closingTarget = nil
                        revealedCloseKey = nil
                    }
                })
        ) {
            if let target = closingTarget {
                CloseAgentConfirmSheet(
                    target: target,
                    onCancel: {
                        closingTarget = nil
                        revealedCloseKey = nil
                    },
                    onConfirm: {
                        Haptics.tap()
                        closingTarget = nil
                        revealedCloseKey = nil
                        CloseAgentAction.perform(target)
                    })
            }
        }
    }

    @ViewBuilder
    private func deviceTabScroll<Content: View>(
        showOnline: Bool, isArtifacts: Bool, @ViewBuilder body: () -> Content
    ) -> some View {
        ScrollView(showsIndicators: false) {
            body()
                .padding(.horizontal, 16)
                .padding(.bottom, homeCornerClearance)
        }
        .scrollDismissesKeyboard(.interactively)
        .refreshable {
            if isArtifacts {
                await HostArtifacts.of(core).refresh()
            } else {
                hub.retry(core)
                await hub.reloadDevices()
            }
        }
        .pausesBackdrop()
        .opacity(showOnline ? 1 : 0.5)
        .accessibilityHint(showOnline ? "" : "Out of date until the host answers again")
    }

    static func projectLabel(_ view: DeviceView, device: PairedDevice?) -> String {
        view.project(id: device?.project)?.name ?? String(localized: "All projects")
    }
}

private struct HostTitle: View {
    @Environment(\.palette) private var palette
    let name: String
    let online: Bool
    var connecting: Bool = false
    let project: String?
    let onPick: (() -> Void)?

    var body: some View {
        HStack(spacing: 6) {
            Text(name)
                .font(Theme.ui(17, .semibold))
                .tracking(-0.3)
                .foregroundStyle(palette.ink)
                .lineLimit(1)
                .layoutPriority(1)
            OnlineDot(online: online, connecting: connecting)
            if let project {
                Button {
                    onPick?()
                } label: {
                    HStack(spacing: 5) {
                        Text("/").font(Theme.ui(17)).foregroundStyle(palette.tertiary)
                        Text(project).font(Theme.ui(17, .semibold)).tracking(-0.3).foregroundStyle(palette.ink)
                            .lineLimit(1)
                        if onPick != nil { Chevron(size: 12) }
                    }
                    .frame(minHeight: 44)
                    .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
                .disabled(onPick == nil)
                .accessibilityLabel("Project, \(project)")
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .contain)
    }
}

struct OnlineDot: View {
    @Environment(\.palette) private var palette
    let online: Bool
    var connecting: Bool = false

    var body: some View {
        Group {
            if online {
                Circle().fill(palette.live).frame(width: 7, height: 7).shadow(color: palette.live, radius: 2.5)
            } else if connecting {
                Circle().fill(palette.warn).frame(width: 7, height: 7)
            } else {
                Circle().fill(palette.danger).frame(width: 7, height: 7)
            }
        }
        .accessibilityLabel(online ? "Online" : connecting ? "Connecting" : "Offline")
    }
}

private struct Chevron: View {
    @Environment(\.palette) private var palette
    let size: CGFloat

    var body: some View {
        IconView(icon: Icons.chevron, size: size).foregroundStyle(palette.tertiary).rotationEffect(.degrees(90))
    }
}

private struct HostHead: View {
    @Environment(\.palette) private var palette
    let name: String
    let line: String
    let online: Bool
    var connecting: Bool = false

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                if online {
                    Circle().fill(palette.live).frame(width: 7, height: 7).shadow(color: palette.live, radius: 2.5)
                } else if connecting {
                    Circle().fill(palette.warn).frame(width: 7, height: 7)
                } else {
                    Circle().fill(palette.danger).frame(width: 7, height: 7)
                }
                Text(line).font(Theme.ui(13)).foregroundStyle(palette.ink.opacity(0.72)).lineLimit(1)
            }
            Text(name)
                .font(Theme.ui(32, .semibold))
                .tracking(-1.12)
                .foregroundStyle(palette.ink)
                .lineLimit(1)
                .shadow(color: palette.isLight ? .clear : .black.opacity(0.65), radius: 9, y: 2)
                .accessibilityAddTraits(.isHeader)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 18)
        .padding(.top, 10)
        .padding(.bottom, 16)
    }
}

struct ProjectTail: View {
    @Environment(\.palette) private var palette
    let view: DeviceView
    let project: ProjectInfo

    var body: some View {
        let chats = view.chats.filter { view.projectOf(agent: $0.agentId) == project.id }
        let terminals = view.sessions.filter { $0.project == project.id && $0.running }.count
        if !chats.isEmpty || terminals > 0 {
            HStack(spacing: 8) {
                if project.standing == .needsYou { Dot(color: palette.warn, size: 7).frame(width: 16, height: 16) }
                if !chats.isEmpty {
                    HStack(spacing: -4) {
                        ForEach(chats.prefix(3), id: \.agentId) { chat in
                            AgentFaceView(
                                agentId: chat.agentId, provider: chat.provider, turn: turn(chat.agentId),
                                size: 16
                            )
                            .frame(width: 16, height: 16)
                        }
                    }
                } else {
                    HStack(spacing: 4) {
                        IconView(icon: Icons.command, size: 13).foregroundStyle(palette.tertiary)
                        Text("\(terminals)").metaStyle(palette)
                    }
                }
            }
        }
    }

    private func turn(_ agentId: String) -> TurnState? {
        view.inbox.agents.first { $0.agentId == agentId }?.turn
    }
}

private struct Unpaired: View {
    @Environment(\.palette) private var palette
    let device: PairedDevice?
    @State private var forget = Forgetting()

    var body: some View {
        Prompt(icon: Icons.unlink, title: "This host no longer knows this phone", fill: true) {
            ActionButton(forget.busy ? "Forgetting…" : "Forget this host", kind: .danger, icon: Icons.trash) {
                if let device { Task { await forget.leave(device) } }
            }
            .disabled(forget.busy || device == nil)
            .padding(.top, 24)
        }
    }
}
