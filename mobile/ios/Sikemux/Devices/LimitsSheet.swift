import SwiftUI

/// Clean bare gauge icon button beside the Home avatar. Neutral when calm, tinted amber/coral when tight.
struct LimitsHeaderButton: View {
    @Environment(\.palette) private var palette
    let coreFilter: String?
    let action: () -> Void
    private let store = LimitsStore.shared

    var body: some View {
        MinuteClock { now in
            let signal = store.signalAt(now: now, coreFilter: coreFilter)
            let tightest = store.tightestActivePercent(now: now, coreFilter: coreFilter)
            let tint: Color =
                switch signal {
                case .danger: palette.danger
                case .warn: palette.warn
                case .calm: palette.tertiary
                }
            let label: String =
                if let tightest, signal != .calm {
                    String(localized: "Usage limits, \(Int(tightest.rounded())) percent used")
                } else {
                    String(localized: "Usage limits")
                }

            Button {
                Haptics.select()
                action()
            } label: {
                IconView(icon: Icons.gauge, size: 18)
                    .foregroundStyle(tint)
                    .frame(width: 44, height: 44)
                    .contentShape(Circle())
            }
            .buttonStyle(PressFade())
            .accessibilityLabel(label)
        }
    }
}

/// Compact Mac tab-rail-footer half-sheet: 44pt rows expanding in place into the full account card.
struct LimitsSheet: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    let devices: [PairedDevice]
    let initialCoreFilter: String?
    let onClose: () -> Void

    private let store = LimitsStore.shared
    private let hub = Hub.shared
    @State private var hostFilter: String?
    @State private var expandedAccountId: String?
    @State private var armedResetKey: String?
    @State private var initialized = false

    private var effectiveFilter: String? {
        devices.count > 1 ? hostFilter : devices.first?.core
    }

    private var hasOnlineTarget: Bool {
        devices.contains { device in
            (effectiveFilter == nil || device.core == effectiveFilter) && hub.live(device.core).isOpen
        }
    }

    var body: some View {
        MinuteClock { now in
            let groups = LimitsFormat.group(byHost: store.byHost, devices: devices, hostFilter: effectiveFilter)
            let entries = LimitsFormat.flatten(groups)
            let windowsById = Dictionary(
                uniqueKeysWithValues: entries.map { ($0.id, LimitsFormat.orderedWindows($0.item.account, now: now)) }
            )
            let railById = windowsById.mapValues { LimitsFormat.railWindows(from: $0) }
            let twoRulers = railById.values.contains { $0.count > 1 }
            let resetsLeft = LimitsFormat.totalResetsLeft(entries)
            let subtitle = subtitleText(now: now)

            VStack(spacing: 0) {
                compactHeader(subtitle: subtitle, resetsLeft: resetsLeft)
                if devices.count > 1 {
                    hostFilterBar
                }
                SheetScrollBody {
                    VStack(spacing: 0) {
                        if let problem = store.problem, !problem.isEmpty {
                            Text(problem)
                                .font(Theme.ui(13))
                                .foregroundStyle(palette.danger)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(.bottom, 8)
                        }

                        if entries.isEmpty {
                            emptyState
                        } else {
                            VStack(spacing: 2) {
                                ForEach(entries) { entry in
                                    let isExpanded = expandedAccountId == entry.id
                                    let windows = windowsById[entry.id] ?? []
                                    let railWindows = railById[entry.id] ?? []
                                    if isExpanded {
                                        expandedAccountCard(
                                            entry: entry,
                                            windows: windows,
                                            now: now
                                        )
                                        .transition(still ? .identity : .opacity)
                                    } else {
                                        compactRow(
                                            entry: entry,
                                            railWindows: railWindows,
                                            twoRulers: twoRulers
                                        )
                                        .transition(still ? .identity : .opacity)
                                    }
                                }
                            }
                        }
                    }
                    .padding(.bottom, 16)
                }
            }
        }
        .onAppear {
            if !initialized {
                hostFilter = devices.count > 1 ? initialCoreFilter : devices.first?.core
                initialized = true
            }
            store.clearFeedback()
            Task { await store.refreshIfDue() }
        }
    }

    private func toggleExpand(_ id: String) {
        Haptics.select()
        armedResetKey = nil
        let next = expandedAccountId == id ? nil : id
        if still {
            expandedAccountId = next
        } else {
            withAnimation(.spring(response: 0.26, dampingFraction: 0.92)) {
                expandedAccountId = next
            }
        }
    }

    private func compactHeader(subtitle: String, resetsLeft: Int) -> some View {
        HStack(spacing: 8) {
            Text("LIMITS")
                .font(Theme.ui(10.5, .semibold))
                .tracking(0.85)
                .foregroundStyle(palette.inkDim)
                .lineLimit(1)

            Hairline(color: palette.border)

            if resetsLeft > 0 {
                let shape = RoundedRectangle(cornerRadius: 5, style: .continuous)
                Text(resetsLeft == 1 ? "1 reset" : "\(resetsLeft) resets")
                    .font(Theme.ui(11, .medium))
                    .monospacedDigit()
                    .foregroundStyle(palette.secondary)
                    .lineLimit(1)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
            }

            Text(subtitle)
                .font(Theme.ui(11.5))
                .foregroundStyle(palette.tertiary)
                .lineLimit(1)

            Button {
                Haptics.select()
                armedResetKey = nil
                let target = effectiveFilter
                Task { await store.refreshNow(coreFilter: target) }
            } label: {
                RefreshSpinIcon(spinning: store.refreshing && !still)
                    .foregroundStyle(store.refreshing ? palette.secondary : palette.tertiary)
                    .frame(width: 34, height: 34)
                    .contentShape(Circle())
            }
            .buttonStyle(PressFade())
            .disabled(!hasOnlineTarget || store.refreshing)
            .opacity(hasOnlineTarget ? 1 : 0.45)
            .accessibilityLabel("Refresh usage limits")
        }
        .padding(.bottom, 8)
    }

    private var hostFilterBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                filterChip(label: "All", selected: hostFilter == nil, dot: nil) {
                    Haptics.select()
                    expandedAccountId = nil
                    armedResetKey = nil
                    hostFilter = nil
                }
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
                    filterChip(label: device.displayName, selected: hostFilter == device.core, dot: dot) {
                        Haptics.select()
                        expandedAccountId = nil
                        armedResetKey = nil
                        hostFilter = device.core
                    }
                }
            }
            .padding(.bottom, 8)
        }
    }

    private func filterChip(
        label: String, selected: Bool, dot: Color?, action: @escaping () -> Void
    ) -> some View {
        let shape = RoundedRectangle(cornerRadius: Radius.control, style: .continuous)
        return Button(action: action) {
            HStack(spacing: 6) {
                if let dot {
                    Dot(color: dot, size: 6)
                }
                Text(label)
                    .font(Theme.ui(12.5, selected ? .semibold : .medium))
                    .foregroundStyle(selected ? palette.ink : palette.secondary)
                    .lineLimit(1)
            }
            .padding(.horizontal, 10)
            .frame(minHeight: 30)
            .background(shape.fill(selected ? palette.active : palette.raised))
            .overlay(shape.strokeBorder(selected ? palette.borderSelected : palette.border, lineWidth: 1))
        }
        .buttonStyle(PressFade())
        .accessibilityAddTraits(selected ? [.isSelected] : [])
    }

    private func compactRow(
        entry: CompactLimitEntry,
        railWindows: [LimitWindowDisplay],
        twoRulers: Bool
    ) -> some View {
        let account = entry.item.account
        let displayName = LimitsFormat.safeAccountName(
            account.label,
            provider: entry.provider,
            index: entry.indexInProvider,
            total: entry.totalInProvider
        )
        let primary = railWindows.first
        let secondary = railWindows.count > 1 ? railWindows[1] : nil
        let figuresWidth: CGFloat = twoRulers ? 68 : 36

        return Button {
            toggleExpand(entry.id)
        } label: {
            HStack(spacing: 10) {
                AccountFace(
                    seed: LimitsFormat.marbleSeed(account),
                    place: entry.indexInProvider,
                    provider: entry.provider,
                    ringColor: palette.overlay
                )

                VStack(alignment: .leading, spacing: 0) {
                    Text(displayName)
                        .font(Theme.ui(13.5, .medium))
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)
                    if account.next == true {
                        Text("Next")
                            .font(Theme.ui(10.5, .semibold))
                            .foregroundStyle(palette.accent)
                            .lineLimit(1)
                    }
                }
                .frame(width: 96, alignment: .leading)

                compactRulersSlot(
                    signedIn: account.signedIn,
                    primary: primary,
                    secondary: secondary
                )
                .frame(maxWidth: .infinity, alignment: .leading)

                compactFiguresSlot(
                    signedIn: account.signedIn,
                    primary: primary,
                    secondary: secondary,
                    width: figuresWidth
                )

                IconView(icon: Icons.chevron, size: 12)
                    .foregroundStyle(palette.inkFaint)
            }
            .padding(.horizontal, 8)
            .frame(height: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(CompactRowPressStyle(highlight: palette.active))
        .accessibilityLabel("Expand \(displayName) limits")
    }

    @ViewBuilder
    private func compactRulersSlot(
        signedIn: Bool,
        primary: LimitWindowDisplay?,
        secondary: LimitWindowDisplay?
    ) -> some View {
        if !signedIn {
            Text("Signed out")
                .font(Theme.ui(12))
                .foregroundStyle(palette.tertiary)
                .lineLimit(1)
        } else if let primary {
            VStack(spacing: 3) {
                LimitTickRuler(fraction: primary.fraction, signal: primary.signal, height: 8)
                if let secondary {
                    LimitTickRuler(fraction: secondary.fraction, signal: secondary.signal, height: 3)
                }
            }
        } else {
            LimitTickRuler(fraction: 0, signal: .calm, height: 8)
        }
    }

    @ViewBuilder
    private func compactFiguresSlot(
        signedIn: Bool,
        primary: LimitWindowDisplay?,
        secondary: LimitWindowDisplay?,
        width: CGFloat
    ) -> some View {
        if !signedIn {
            Color.clear.frame(width: width, height: 1)
        } else if let primary {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text("\(primary.roundedPercent)%")
                    .font(Theme.ui(12.5, .medium))
                    .monospacedDigit()
                    .foregroundStyle(railPercentColor(primary.signal, primary: true))
                    .lineLimit(1)
                if let secondary {
                    Text("\(secondary.roundedPercent)%")
                        .font(Theme.ui(11.5))
                        .monospacedDigit()
                        .foregroundStyle(railPercentColor(secondary.signal, primary: false))
                        .lineLimit(1)
                }
            }
            .frame(width: width, alignment: .trailing)
        } else {
            Text("–")
                .font(Theme.ui(12))
                .foregroundStyle(palette.tertiary)
                .frame(width: width, alignment: .trailing)
        }
    }

    private func railPercentColor(_ signal: LimitSignal, primary: Bool) -> Color {
        switch signal {
        case .danger: palette.danger
        case .warn: palette.warn
        case .calm: primary ? palette.ink : palette.tertiary
        }
    }

    private func expandedAccountCard(
        entry: CompactLimitEntry,
        windows: [LimitWindowDisplay],
        now: Date
    ) -> some View {
        let labelWidth: CGFloat = {
            let maxLen = windows.map(\.label.count).max() ?? 0
            if maxLen > 11 { return 116 }
            if maxLen > 6 { return 72 }
            return 52
        }()
        let reserveCountdown = windows.contains {
            $0.pastReset || !LimitsFormat.countdown(until: $0.resetsAt, now: now).isEmpty
        }

        return InsetCard {
            accountSection(
                item: entry.item,
                provider: entry.provider,
                index: entry.indexInProvider,
                total: entry.totalInProvider,
                windows: windows,
                labelWidth: labelWidth,
                reserveCountdown: reserveCountdown,
                now: now,
                onCollapse: { toggleExpand(entry.id) }
            )
        }
        .padding(.vertical, 4)
    }

    private func accountSection(
        item: HostAccountUsage,
        provider: String,
        index: Int,
        total: Int,
        windows: [LimitWindowDisplay],
        labelWidth: CGFloat,
        reserveCountdown: Bool,
        now: Date,
        onCollapse: @escaping () -> Void
    ) -> some View {
        let account = item.account
        let stale = LimitsFormat.isStale(account, now: now)
        let rawTier = account.usage?.tier?.isEmpty == false ? account.usage?.tier : nil
        let rawPlan = account.usage?.plan?.isEmpty == false ? account.usage?.plan : nil
        let tier = rawTier ?? rawPlan
        let displayName = LimitsFormat.safeAccountName(
            account.label,
            provider: provider,
            index: index,
            total: total
        )

        return VStack(alignment: .leading, spacing: 4) {
            accountHeader(
                seed: LimitsFormat.marbleSeed(account),
                place: index,
                provider: provider,
                displayName: displayName,
                tier: tier,
                isNext: account.next == true,
                onCollapse: onCollapse
            )
            .padding(.bottom, 4)

            if !account.signedIn {
                Text("Not signed in")
                    .font(Theme.ui(13))
                    .foregroundStyle(palette.tertiary)
            } else if !windows.isEmpty {
                VStack(spacing: 4) {
                    ForEach(windows) { window in
                        windowRow(
                            window: window,
                            labelWidth: labelWidth,
                            reserveCountdown: reserveCountdown,
                            stale: stale,
                            readAt: account.readAt,
                            now: now
                        )
                    }
                }
                if stale, let readAt = account.readAt {
                    Text("Last read \(Format.ago(Format.date(millis: readAt), now: now))")
                        .font(Theme.ui(11))
                        .foregroundStyle(palette.tertiary)
                        .padding(.top, 2)
                }
            } else if let reason = account.usage?.unavailableReason, !reason.isEmpty {
                Text(reason)
                    .font(Theme.ui(13))
                    .foregroundStyle(palette.tertiary)
            } else if let problem = account.problem, !problem.isEmpty {
                Text(problem)
                    .font(Theme.ui(13))
                    .foregroundStyle(palette.tertiary)
            } else {
                Text("No active usage windows")
                    .font(Theme.ui(13))
                    .foregroundStyle(palette.tertiary)
            }

            if let resets = account.usage?.resets, !resets.kinds.isEmpty {
                resetStrip(item: item, resets: resets)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func accountHeader(
        seed: String,
        place: Int,
        provider: String,
        displayName: String,
        tier: String?,
        isNext: Bool,
        onCollapse: @escaping () -> Void
    ) -> some View {
        Button(action: onCollapse) {
            HStack(spacing: 8) {
                AccountFace(
                    seed: seed,
                    place: place,
                    provider: provider,
                    ringColor: palette.raised
                )

                Text(displayName)
                    .font(Theme.ui(13.5, .semibold))
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)

                if isNext {
                    Text("Next")
                        .font(Theme.ui(10.5, .semibold))
                        .foregroundStyle(palette.accent)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(
                            RoundedRectangle(cornerRadius: 5, style: .continuous)
                                .fill(palette.accent.opacity(0.14))
                        )
                }
                if let tier {
                    tierBadge(tier)
                }
                IconView(icon: Icons.chevron, size: 12)
                    .foregroundStyle(palette.tertiary)
                    .rotationEffect(.degrees(90))
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
        .accessibilityLabel("Collapse \(displayName) limits")
    }

    private func tierBadge(_ text: String) -> some View {
        let shape = RoundedRectangle(cornerRadius: 5, style: .continuous)
        return Text(text)
            .font(Theme.ui(10.5, .medium))
            .foregroundStyle(palette.secondary)
            .lineLimit(1)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(shape.fill(palette.active))
            .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
    }

    private func windowRow(
        window: LimitWindowDisplay,
        labelWidth: CGFloat,
        reserveCountdown: Bool,
        stale: Bool,
        readAt: Int?,
        now: Date
    ) -> some View {
        let percentColor: Color =
            switch window.signal {
            case .danger: palette.danger
            case .warn: palette.warn
            case .calm: palette.ink
            }
        let countdown: String =
            if window.pastReset && stale, let readAt {
                Format.age(Format.date(millis: readAt), now: now)
            } else if window.pastReset {
                String(localized: "Reset")
            } else {
                LimitsFormat.countdown(until: window.resetsAt, now: now)
            }

        return HStack(spacing: 8) {
            Text(window.label)
                .font(Theme.ui(12, .medium))
                .foregroundStyle(palette.secondary)
                .lineLimit(1)
                .frame(width: labelWidth, alignment: .leading)

            LimitTickRuler(fraction: window.fraction, signal: window.signal)
                .frame(maxWidth: .infinity)

            Text("\(window.roundedPercent)%")
                .font(Theme.ui(12.5, .semibold))
                .monospacedDigit()
                .foregroundStyle(percentColor)
                .lineLimit(1)
                .frame(minWidth: 34, alignment: .trailing)

            if !countdown.isEmpty || reserveCountdown {
                Text(countdown)
                    .font(Theme.ui(11.5))
                    .monospacedDigit()
                    .foregroundStyle(palette.tertiary)
                    .lineLimit(1)
                    .frame(minWidth: 44, alignment: .trailing)
            }
        }
        .padding(.vertical, 2)
    }

    @ViewBuilder
    private func resetStrip(item: HostAccountUsage, resets: Resets) -> some View {
        let visibleKinds = resets.kinds.filter { $0.left > 0 }
        if !visibleKinds.isEmpty {
            InsetDivider(inset: 0)
                .padding(.vertical, 6)

            ForEach(Array(visibleKinds.enumerated()), id: \.offset) { _, kind in
                let key = LimitsStore.resetKey(core: item.core, launcher: item.account.launcher, kindId: kind.id)
                let isBusy = store.resettingKey == key
                let isArmed = armedResetKey == key
                let isUsable = item.canReset && kind.usable != false
                let useBy = kind.useBy.map(LimitsFormat.useByText(millis:)) ?? ""
                let detail = useBy.isEmpty ? "\(kind.label) ×\(kind.left)" : "\(kind.label) ×\(kind.left) · \(useBy)"

                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 8) {
                        Text(detail)
                            .font(Theme.ui(12, .medium))
                            .foregroundStyle(palette.secondary)
                            .lineLimit(1)
                            .frame(maxWidth: .infinity, alignment: .leading)

                        if isBusy {
                            ProgressView()
                                .tint(palette.secondary)
                                .scaleEffect(0.8)
                                .frame(width: 24, height: 24)
                        } else if isArmed {
                            Chip(title: "Cancel") {
                                armedResetKey = nil
                            }
                            Chip(title: "Reset", primary: true) {
                                Haptics.success()
                                armedResetKey = nil
                                Task {
                                    await store.useReset(
                                        core: item.core,
                                        launcher: item.account.launcher,
                                        kindId: kind.id
                                    )
                                }
                            }
                        } else if isUsable {
                            Chip(title: "Use") {
                                armedResetKey = key
                            }
                        }
                    }

                    if let feedback = store.feedback, feedback.key == key {
                        Text(feedback.message)
                            .font(Theme.ui(11.5, .medium))
                            .foregroundStyle(feedback.isError ? palette.danger : palette.live)
                    }
                }
            }
        }
    }

    private var emptyState: some View {
        InsetCard {
            VStack(spacing: 8) {
                if store.refreshing {
                    ProgressView()
                        .tint(palette.secondary)
                        .padding(.bottom, 2)
                    Text("Reading usage limits…")
                        .font(Theme.ui(14, .medium))
                        .foregroundStyle(palette.secondary)
                } else {
                    IconView(icon: Icons.gauge, size: 22)
                        .foregroundStyle(palette.tertiary)
                        .frame(width: 32, height: 32)
                    Text(hasOnlineTarget ? "No usage limits yet" : "Host offline")
                        .font(Theme.ui(15, .semibold))
                        .foregroundStyle(palette.ink)
                    Text(
                        hasOnlineTarget
                            ? "Sign in to Claude, Codex, or Antigravity on your Mac to track quotas here."
                            : "Connect a host to view live usage limits."
                    )
                    .font(Theme.ui(13))
                    .foregroundStyle(palette.tertiary)
                    .multilineTextAlignment(.center)
                    if hasOnlineTarget {
                        Chip(title: "Refresh") {
                            let target = effectiveFilter
                            Task { await store.refreshNow(coreFilter: target) }
                        }
                        .padding(.top, 4)
                    }
                }
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 24)
            .frame(maxWidth: .infinity)
        }
    }

    private func subtitleText(now: Date) -> String {
        if store.refreshing { return String(localized: "Refreshing…") }
        if let readAt = store.latestReadAt(coreFilter: effectiveFilter) {
            let age = Format.age(readAt, now: now)
            return age == "now"
                ? String(localized: "Updated just now")
                : String(localized: "Updated \(age) ago")
        }
        return hasOnlineTarget ? String(localized: "Waiting for reading") : String(localized: "Host offline")
    }
}

private struct AccountFace: View {
    @Environment(\.palette) private var palette
    let seed: String
    let place: Int
    let provider: String
    let ringColor: Color
    var orbSize: CGFloat = 20

    var body: some View {
        ZStack(alignment: .bottomTrailing) {
            MarbleAvatar(seed: seed, place: place, size: orbSize)
                .frame(width: orbSize + 3, height: orbSize + 3, alignment: .topLeading)

            ZStack {
                Circle()
                    .fill(ringColor)
                    .frame(width: 14, height: 14)
                Circle()
                    .fill(palette.raised)
                    .overlay(Circle().fill(palette.active))
                    .frame(width: 11, height: 11)
                AgentMark(provider: provider, size: 8.5)
                    .foregroundStyle(palette.secondary)
            }
        }
        .frame(width: orbSize + 3, height: orbSize + 3)
    }
}

private struct CompactRowPressStyle: ButtonStyle {
    let highlight: Color

    func makeBody(configuration: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: Radius.control, style: .continuous)
        configuration.label
            .background(shape.fill(configuration.isPressed ? highlight : Color.clear))
            .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
    }
}

private struct LimitTickRuler: View {
    @Environment(\.palette) private var palette
    let fraction: Double
    let signal: LimitSignal
    var height: CGFloat = 14

    var body: some View {
        let litColor: Color =
            switch signal {
            case .danger: palette.danger
            case .warn: palette.warn
            case .calm: palette.ink.opacity(0.62)
            }
        let unlitColor = palette.ink.opacity(0.11)

        Canvas { context, size in
            let step: CGFloat = 4
            let strokeWidth: CGFloat = 1.5
            let count = max(1, Int((size.width - strokeWidth) / step) + 1)
            let clamped = min(1, max(0, fraction))
            let rawLit = Int((Double(count) * clamped).rounded())
            let litCount = clamped > 0.005 ? max(1, rawLit) : 0
            let topY = strokeWidth / 2
            let bottomY = size.height - strokeWidth / 2
            let style = StrokeStyle(lineWidth: strokeWidth, lineCap: .round)

            var litPath = Path()
            var unlitPath = Path()
            for index in 0..<count {
                let x = strokeWidth / 2 + CGFloat(index) * step
                if x > size.width { break }
                if index < litCount {
                    litPath.move(to: CGPoint(x: x, y: topY))
                    litPath.addLine(to: CGPoint(x: x, y: bottomY))
                } else {
                    unlitPath.move(to: CGPoint(x: x, y: topY))
                    unlitPath.addLine(to: CGPoint(x: x, y: bottomY))
                }
            }
            context.stroke(unlitPath, with: .color(unlitColor), style: style)
            context.stroke(litPath, with: .color(litColor), style: style)
        }
        .frame(height: height)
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
                    withAnimation(.linear(duration: 0.9).repeatForever(autoreverses: false)) {
                        angle = 360
                    }
                } else {
                    withAnimation(.easeOut(duration: 0.15)) {
                        angle = 0
                    }
                }
            }
    }
}
