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

/// Option A Usage & Limits sheet: host filter pills, real brand icons, multi-account cards, tick rulers, and resets.
struct LimitsSheet: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    let devices: [PairedDevice]
    let initialCoreFilter: String?
    let onClose: () -> Void

    private let store = LimitsStore.shared
    private let hub = Hub.shared
    @State private var hostFilter: String?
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
            let subtitle = subtitleText(now: now)

            VStack(spacing: 0) {
                header(subtitle: subtitle)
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
                                .padding(.bottom, 12)
                        }

                        if groups.isEmpty {
                            emptyState
                        } else {
                            ForEach(Array(groups.enumerated()), id: \.element.id) { index, group in
                                harnessBlock(group, first: index == 0, now: now)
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

    private func header(subtitle: String) -> some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text("Usage & Limits")
                    .font(Theme.ui(20, .semibold))
                    .tracking(-0.4)
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                Text(subtitle)
                    .font(Theme.ui(13))
                    .foregroundStyle(palette.tertiary)
                    .lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            Button {
                Haptics.select()
                armedResetKey = nil
                let target = effectiveFilter
                Task { await store.refreshNow(coreFilter: target) }
            } label: {
                RefreshSpinIcon(spinning: store.refreshing && !still)
                    .foregroundStyle(store.refreshing ? palette.secondary : palette.tertiary)
                    .frame(width: 44, height: 44)
                    .contentShape(Circle())
            }
            .buttonStyle(PressFade())
            .disabled(!hasOnlineTarget || store.refreshing)
            .opacity(hasOnlineTarget ? 1 : 0.45)
            .accessibilityLabel("Refresh usage limits")
        }
        .padding(.bottom, 12)
    }

    private var hostFilterBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                filterChip(label: "All", selected: hostFilter == nil, dot: nil) {
                    Haptics.select()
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
                        armedResetKey = nil
                        hostFilter = device.core
                    }
                }
            }
            .padding(.bottom, 12)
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

    @ViewBuilder
    private func harnessBlock(_ group: HarnessUsageGroup, first: Bool, now: Date) -> some View {
        let single = group.accounts.count == 1
        let only = group.accounts.first
        let foldedLabel: String? = {
            guard single, let only else { return nil }
            let safe = LimitsFormat.safeAccountName(only.account.label, provider: group.provider, index: 0, total: 1)
            return safe.caseInsensitiveCompare(group.displayName) == .orderedSame ? nil : safe
        }()
        let foldedTier: String? = {
            guard single, let only else { return nil }
            if let tier = only.account.usage?.tier, !tier.isEmpty { return tier }
            if let plan = only.account.usage?.plan, !plan.isEmpty { return plan }
            return nil
        }()

        let windowsByAccount = group.accounts.map { LimitsFormat.orderedWindows($0.account, now: now) }
        let labelWidth: CGFloat = {
            let maxLen = windowsByAccount.lazy.flatMap { $0 }.map(\.label.count).max() ?? 0
            if maxLen > 11 { return 116 }
            if maxLen > 6 { return 72 }
            return 52
        }()
        let reserveCountdown = windowsByAccount.contains { windows in
            windows.contains { $0.pastReset || !LimitsFormat.countdown(until: $0.resetsAt, now: now).isEmpty }
        }

        HStack(spacing: 8) {
            AgentMark(provider: group.provider, size: 15)
                .foregroundStyle(palette.secondary)
            Text(group.displayName.uppercased())
                .font(Theme.ui(10.5, .semibold))
                .tracking(0.85)
                .foregroundStyle(palette.inkDim)
                .lineLimit(1)
            if let foldedLabel {
                Text(foldedLabel)
                    .font(Theme.ui(11.5, .medium))
                    .foregroundStyle(palette.tertiary)
                    .lineLimit(1)
            }
            Hairline(color: palette.border)
            if let foldedTier {
                tierBadge(foldedTier)
            }
        }
        .padding(.horizontal, 2)
        .padding(.top, first ? 2 : 16)
        .padding(.bottom, 8)

        InsetCard {
            ForEach(Array(group.accounts.enumerated()), id: \.element.id) { index, item in
                if index > 0 {
                    InsetDivider(inset: 14)
                }
                accountSection(
                    item: item,
                    provider: group.provider,
                    index: index,
                    total: group.accounts.count,
                    showHeader: !single,
                    windows: windowsByAccount[index],
                    labelWidth: labelWidth,
                    reserveCountdown: reserveCountdown,
                    now: now
                )
            }
        }
    }

    private func accountSection(
        item: HostAccountUsage,
        provider: String,
        index: Int,
        total: Int,
        showHeader: Bool,
        windows: [LimitWindowDisplay],
        labelWidth: CGFloat,
        reserveCountdown: Bool,
        now: Date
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
            if showHeader {
                accountHeader(
                    seed: LimitsFormat.marbleSeed(account),
                    place: index,
                    displayName: displayName,
                    tier: tier,
                    isNext: account.next == true
                )
                .padding(.bottom, 4)
            }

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
        displayName: String,
        tier: String?,
        isNext: Bool
    ) -> some View {
        HStack(spacing: 8) {
            MarbleAvatar(seed: seed, place: place, size: 20)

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
        }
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

private struct LimitTickRuler: View {
    @Environment(\.palette) private var palette
    let fraction: Double
    let signal: LimitSignal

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
        .frame(height: 14)
    }
}

private struct RefreshSpinIcon: View {
    let spinning: Bool
    @State private var angle: Double = 0

    var body: some View {
        IconView(icon: Icons.refresh, size: 18)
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
