import SwiftUI

/// Clean bare gauge icon button beside the Home avatar. Neutral when calm, tinted amber/coral when tight.
struct LimitsHeaderButton: View {
    @Environment(\.palette) private var palette
    let coreFilter: String?
    let action: () -> Void
    private let store = LimitsStore.shared

    var body: some View {
        MinuteClock { now in
            let tightest = LimitsFormat.tightest(store.accounts(coreFilter: coreFilter), now: now)
            let signal = LimitsFormat.signal(for: tightest ?? 0)
            let label: String =
                if let tightest, signal != .calm {
                    String(localized: "Plan limits, \(Int(tightest.rounded())) percent used")
                } else {
                    String(localized: "Plan limits")
                }

            Button {
                Haptics.select()
                action()
            } label: {
                IconView(icon: Icons.gauge, size: 18)
                    .foregroundStyle(signal == .calm ? palette.tertiary : palette.limit(signal))
                    .frame(width: 44, height: 44)
                    .contentShape(Circle())
            }
            .buttonStyle(PressFade())
            .accessibilityLabel(label)
        }
    }
}

/// The Mac's Plan limits popover as a sheet: every account's session and week, and one account's page beside it.
struct LimitsSheet: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    let devices: [PairedDevice]
    let initialCoreFilter: String?
    let onClose: () -> Void

    private let store = LimitsStore.shared
    private let hub = Hub.shared
    @State private var host: String?
    @State private var opened: String?
    @State private var showsRest = false

    init(devices: [PairedDevice], initialCoreFilter: String?, onClose: @escaping () -> Void) {
        self.devices = devices
        self.initialCoreFilter = initialCoreFilter
        self.onClose = onClose
        _host = State(initialValue: devices.count > 1 ? initialCoreFilter : devices.first?.core)
    }

    private var online: Bool {
        devices.contains { (host == nil || $0.core == host) && hub.live($0.core).isOpen }
    }

    var body: some View {
        MinuteClock { now in
            let accounts = store.accounts(coreFilter: host)
            Group {
                if let account = accounts.first(where: { $0.id == opened }) {
                    LimitsAccountPage(account: account, now: now, refresh: refreshButton) { open(nil) }
                        .transition(still ? .identity : .move(edge: .trailing).combined(with: .opacity))
                } else {
                    list(accounts, now: now)
                        .transition(still ? .identity : .move(edge: .leading).combined(with: .opacity))
                }
            }
        }
        .clipShape(Rectangle().inset(by: -60))
        .onAppear { Task { await store.refreshIfDue() } }
    }

    private func open(_ id: String?) {
        Haptics.select()
        withAnimation(still ? nil : .spring(response: 0.3, dampingFraction: 0.94)) { opened = id }
    }

    private func list(_ accounts: [LimitAccount], now: Date) -> some View {
        let shown = accounts.filter(\.hasLimits)
        let rest = accounts.filter { !$0.hasLimits }
        return VStack(spacing: 0) {
            HStack(spacing: 0) {
                Text("Plan limits")
                    .font(Theme.ui(16, .semibold))
                    .foregroundStyle(palette.ink)
                    .accessibilityAddTraits(.isHeader)
                Spacer(minLength: 8)
                if devices.count < 2, !shown.isEmpty { LimitColumnHeads() }
            }
            .frame(minHeight: 28)
            .padding(.bottom, 6)
            if devices.count > 1 {
                hosts
                if !shown.isEmpty {
                    LimitColumnHeads().frame(maxWidth: .infinity, alignment: .trailing).padding(.bottom, 2)
                }
            }
            SheetScrollBody {
                VStack(spacing: 0) {
                    if let problem = store.problem, !problem.isEmpty {
                        Text(problem)
                            .font(Theme.ui(13))
                            .foregroundStyle(palette.danger)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.vertical, 6)
                    }
                    if accounts.isEmpty { empty }
                    ForEach(shown) { account in
                        LimitRow(account: account, now: now) { open(account.id) }
                    }
                    if showsRest || shown.isEmpty {
                        ForEach(rest) { account in
                            LimitRow(account: account, now: now) { open(account.id) }
                        }
                    }
                }
                .padding(.bottom, 6)
            }
            Hairline(color: palette.border).padding(.horizontal, -16)
            HStack(spacing: 0) {
                if !rest.isEmpty, !shown.isEmpty { restButton(rest.count) }
                Spacer(minLength: 8)
                refreshButton
            }
            .frame(minHeight: 48)
        }
    }

    private func restButton(_ count: Int) -> some View {
        Button {
            Haptics.select()
            withAnimation(still ? nil : .easeOut(duration: 0.18)) { showsRest.toggle() }
        } label: {
            HStack(spacing: 6) {
                IconView(icon: Icons.chevron, size: 12)
                    .rotationEffect(.degrees(showsRest ? 90 : 0))
                Text(count == 1 ? "1 more account" : "\(count) more accounts")
                    .font(Theme.ui(13))
            }
            .foregroundStyle(palette.secondary)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
        .accessibilityValue(showsRest ? "Expanded" : "Collapsed")
    }

    private var refreshButton: LimitsRefreshButton {
        LimitsRefreshButton(refreshing: store.refreshing, disabled: !online) { [host] in
            Task { await store.refreshNow(coreFilter: host) }
        }
    }

    private var hosts: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                hostChip(String(localized: "All"), core: nil, dot: nil)
                ForEach(devices, id: \.core) { device in
                    let live = hub.live(device.core)
                    let dot: Color =
                        if live.isOpen {
                            palette.live
                        } else if case .connecting = live.status {
                            palette.warn
                        } else {
                            palette.tertiary
                        }
                    hostChip(device.displayName, core: device.core, dot: dot)
                }
            }
            .padding(.bottom, 10)
        }
    }

    private func hostChip(_ name: String, core: String?, dot: Color?) -> some View {
        let selected = host == core
        let shape = RoundedRectangle(cornerRadius: Radius.control, style: .continuous)
        return Button {
            Haptics.select()
            host = core
        } label: {
            HStack(spacing: 6) {
                if let dot { Dot(color: dot, size: 6) }
                Text(name)
                    .font(Theme.ui(13, .medium))
                    .foregroundStyle(selected ? palette.ink : palette.secondary)
                    .lineLimit(1)
            }
            .padding(.horizontal, 12)
            .frame(minHeight: 32)
            .background(shape.fill(selected ? palette.active : Color.clear))
            .overlay(shape.strokeBorder(selected ? palette.borderStrong : palette.border, lineWidth: 1))
        }
        .buttonStyle(PressFade())
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private var empty: some View {
        VStack(spacing: 8) {
            if store.refreshing {
                Working().padding(.bottom, 4)
                Text("Reading plan limits…")
                    .font(Theme.ui(14, .medium))
                    .foregroundStyle(palette.secondary)
            } else {
                IconView(icon: Icons.gauge, size: 22)
                    .foregroundStyle(palette.tertiary)
                    .frame(width: 32, height: 32)
                Text(online ? "No plan limits yet" : "Host offline")
                    .font(Theme.ui(15, .semibold))
                    .foregroundStyle(palette.ink)
                Text(
                    online
                        ? "Sign in to Claude, Codex, or Antigravity on your host to see its limits here."
                        : "Connect a host to see its plan limits."
                )
                .font(Theme.ui(13))
                .foregroundStyle(palette.tertiary)
                .multilineTextAlignment(.center)
            }
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 28)
        .frame(maxWidth: .infinity)
    }
}

/// How wide a limit's column is, in the list and over it.
private let limitColumn: CGFloat = 62

private struct LimitColumnHeads: View {
    var body: some View {
        HStack(spacing: 8) {
            LimitCaps("Session").frame(width: limitColumn, alignment: .trailing)
            LimitCaps("Week").frame(width: limitColumn, alignment: .trailing)
        }
        .accessibilityHidden(true)
    }
}

struct LimitCaps: View {
    @Environment(\.palette) private var palette
    let text: LocalizedStringKey

    init(_ text: LocalizedStringKey) { self.text = text }

    var body: some View {
        Text(text)
            .textCase(.uppercase)
            .font(Theme.ui(10.5, .semibold))
            .tracking(0.85)
            .foregroundStyle(palette.tertiary)
            .lineLimit(1)
    }
}

/// One account: its agent over the email it is signed in with, then its session and week.
private struct LimitRow: View {
    @Environment(\.palette) private var palette
    let account: LimitAccount
    let now: Date
    let open: () -> Void

    /// A plan with neither session nor week shows its first two limits in their places.
    private var standIn: LimitScope? {
        account.session == nil && account.week == nil ? account.scopes.first : nil
    }

    /// Whether a limit the columns leave out is nearly used up.
    private var tightElsewhere: Bool {
        account.scopes.contains { scope in
            scope != standIn
                && [scope.session, scope.week].compactMap { $0 }
                    .contains { LimitsFormat.signal(for: account.used($0, now: now)) == .danger }
        }
    }

    var body: some View {
        Button(action: open) {
            HStack(spacing: 12) {
                AgentMark(provider: account.provider, size: 20)
                    .overlay(alignment: .bottomTrailing) {
                        if account.startsHere, account.hasLimits {
                            Dot(color: palette.accent, size: 6)
                                .padding(1.5)
                                .background(Circle().fill(palette.overlay))
                                .offset(x: 3.5, y: 3.5)
                        }
                    }
                VStack(alignment: .leading, spacing: 2) {
                    Text(account.agent)
                        .font(Theme.ui(14.5, .medium))
                        .foregroundStyle(account.usage.signedIn ? palette.ink : palette.secondary)
                    if let signIn = account.signIn {
                        SignInText(signIn: signIn).font(Theme.ui(12)).foregroundStyle(palette.secondary)
                    }
                    if let standIn {
                        Text(standIn.name).font(Theme.ui(11.5)).foregroundStyle(palette.tertiary)
                    }
                }
                .lineLimit(1)
                Spacer(minLength: 0)
                if account.hasLimits {
                    HStack(spacing: 8) {
                        LimitCell(account: account, window: standIn?.session ?? account.session, now: now)
                        LimitCell(account: account, window: standIn?.week ?? account.week, now: now)
                            .overlay(alignment: .topLeading) {
                                if tightElsewhere { Dot(color: palette.danger, size: 5).offset(x: 6, y: 6.5) }
                            }
                    }
                } else {
                    Text(account.usage.signedIn ? account.nothing : String(localized: "Signed out"))
                        .font(Theme.ui(12.5, account.isInactive ? .medium : .regular))
                        .foregroundStyle(account.isInactive ? palette.warn : palette.tertiary)
                        .lineLimit(1)
                }
            }
            .padding(.vertical, 8)
            .frame(minHeight: 54)
            .contentShape(Rectangle())
        }
        .buttonStyle(LimitRowPress())
        .accessibilityElement(children: .combine)
        .accessibilityLabel(spoken)
        .accessibilityAddTraits(.isButton)
    }

    private var spoken: String {
        guard account.hasLimits else {
            return "\(account.spoken), \(account.usage.signedIn ? account.nothing : String(localized: "Signed out"))"
        }
        var said = [account.spoken]
        if let session = standIn?.session ?? account.session {
            said.append(String(localized: "session \(Int(account.used(session, now: now).rounded())) percent used"))
        }
        if let week = standIn?.week ?? account.week {
            said.append(String(localized: "week \(Int(account.used(week, now: now).rounded())) percent used"))
        }
        if account.startsHere { said.append(String(localized: "new chats start here")) }
        return said.joined(separator: ", ")
    }
}

/// One limit in its column: how much of it is used, over how long until it refills.
private struct LimitCell: View {
    @Environment(\.palette) private var palette
    let account: LimitAccount
    let window: UsageWindow?
    let now: Date

    var body: some View {
        VStack(alignment: .trailing, spacing: 2) {
            switch window.map({ account.reading($0, now: now) }) {
            case .used(let used, let refills):
                LimitPercent(used: used)
                Text(refills.map { LimitsFormat.refillsIn($0, now: now) } ?? " ")
                    .font(Theme.ui(11.5))
                    .foregroundStyle(palette.tertiary)
            case .refilling:
                LimitPercent(used: 0)
                Working().scaleEffect(0.75, anchor: .trailing)
            case .old(let age):
                Text("–").font(Theme.ui(14.5)).foregroundStyle(palette.tertiary)
                Text(age).font(Theme.ui(11.5)).foregroundStyle(palette.tertiary)
            case nil:
                Text("–").font(Theme.ui(14.5)).foregroundStyle(palette.inkFaint)
                Text(" ").font(Theme.ui(11.5))
            }
        }
        .monospacedDigit()
        .lineLimit(1)
        .frame(width: limitColumn, alignment: .trailing)
    }
}

struct LimitPercent: View {
    @Environment(\.palette) private var palette
    let used: Double

    var body: some View {
        Text("\(Int(used.rounded()))%")
            .font(Theme.ui(14.5, .semibold))
            .foregroundStyle(palette.limit(LimitsFormat.signal(for: used)))
    }
}

/// Who an account is signed in as. A long address loses its domain's end, never the letters that tell it apart.
struct SignInText: View {
    let signIn: SignIn

    var body: some View {
        Text(signIn.spoken).lineLimit(1).truncationMode(.tail)
    }
}

struct LimitsRefreshButton: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    let refreshing: Bool
    let disabled: Bool
    let action: () -> Void

    var body: some View {
        Button {
            Haptics.select()
            action()
        } label: {
            RefreshSpinIcon(spinning: refreshing && !still)
                .foregroundStyle(refreshing ? palette.secondary : palette.tertiary)
                .frame(width: 44, height: 44, alignment: .trailing)
                .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
        .disabled(disabled || refreshing)
        .opacity(disabled ? 0.45 : 1)
        .accessibilityLabel("Refresh plan limits")
    }
}

private struct LimitRowPress: ButtonStyle {
    @Environment(\.palette) private var palette

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(
                RoundedRectangle(cornerRadius: Radius.control, style: .continuous)
                    .fill(configuration.isPressed ? palette.active : Color.clear)
                    .padding(.horizontal, -8)
            )
            .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
    }
}

private struct RefreshSpinIcon: View {
    let spinning: Bool
    @State private var angle: Double = 0

    var body: some View {
        IconView(icon: Icons.refresh, size: 16)
            .rotationEffect(.degrees(angle))
            .onChange(of: spinning, initial: true) { _, now in
                if now {
                    angle = 0
                    withAnimation(.linear(duration: 0.9).repeatForever(autoreverses: false)) { angle = 360 }
                } else {
                    withAnimation(.easeOut(duration: 0.15)) { angle = 0 }
                }
            }
    }
}

extension Palette {
    /// The ink of a percent used: quiet until a limit runs low.
    func limit(_ signal: LimitSignal) -> Color {
        switch signal {
        case .calm: ink
        case .warn: warn
        case .danger: danger
        }
    }
}
