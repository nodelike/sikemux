import SwiftUI
import UIKit

let homeDockClearance: CGFloat = bottomGap + 96

enum HomeDockTab: Int, CaseIterable, Hashable, Identifiable {
    case agents
    case calls
    case artifacts

    var id: Int { rawValue }

    init(route: Route.DeviceTab) {
        switch route {
        case .agents, .recent: self = .agents
        case .calls: self = .calls
        case .artifacts: self = .artifacts
        }
    }

    var routeTab: Route.DeviceTab {
        switch self {
        case .agents: .agents
        case .calls: .calls
        case .artifacts: .artifacts
        }
    }

    var title: String {
        switch self {
        case .agents: String(localized: "Agents")
        case .calls: CallWords.calls
        case .artifacts: ArtifactWords.artifacts
        }
    }

    var icon: IconDef {
        switch self {
        case .agents: Icons.agents
        case .calls: Icons.bell
        case .artifacts: Icons.presentation
        }
    }
}

struct HomeTabDeck<Agents: View, Calls: View, Artifacts: View>: View {
    @Environment(\.accessibilityReduceMotion) private var still
    @Binding var tab: Route.DeviceTab
    let openAsksCount: Int
    var onNewChat: (() -> Void)? = nil
    @ViewBuilder let agents: (_ active: Bool) -> Agents
    @ViewBuilder let calls: (_ active: Bool) -> Calls
    @ViewBuilder let artifacts: (_ active: Bool) -> Artifacts

    @State private var scrollTab: HomeDockTab?
    @State private var progress: CGFloat = 0
    @State private var keyboardVisible = false
    @State private var programmaticTarget: HomeDockTab?

    var body: some View {
        let activeDockTab = HomeDockTab(route: tab)

        ZStack(alignment: .bottom) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 0) {
                    agents(activeDockTab == .agents)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                        .containerRelativeFrame(.horizontal)
                        .onGeometryChange(for: CGFloat.self) { proxy in
                            let width = proxy.size.width
                            guard width > 0 else { return 0 }
                            return -proxy.frame(in: .named("home-dock-pager")).minX / width
                        } action: { next in
                            progress = min(max(next, 0), CGFloat(HomeDockTab.allCases.count - 1))
                        }
                        .id(HomeDockTab.agents)

                    calls(activeDockTab == .calls)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                        .containerRelativeFrame(.horizontal)
                        .id(HomeDockTab.calls)

                    artifacts(activeDockTab == .artifacts)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                        .containerRelativeFrame(.horizontal)
                        .id(HomeDockTab.artifacts)
                }
                .scrollTargetLayout()
            }
            .coordinateSpace(.named("home-dock-pager"))
            .scrollTargetBehavior(.paging)
            .scrollPosition(id: $scrollTab)
            .scrollDismissesKeyboard(.interactively)

            HomeFloatingDock(
                progress: progress,
                openAsksCount: openAsksCount,
                onSelect: selectDockTab,
                onNewChat: onNewChat
            )
            .opacity(keyboardVisible ? 0 : 1)
            .offset(y: keyboardVisible && !still ? 24 : 0)
            .allowsHitTesting(!keyboardVisible)
            .accessibilityHidden(keyboardVisible)
            .ignoresSafeArea(.keyboard, edges: .bottom)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onAppear {
            let initial = HomeDockTab(route: tab)
            if scrollTab != initial {
                scrollTab = initial
                progress = CGFloat(initial.rawValue)
            }
        }
        .onChange(of: tab) { _, next in
            let target = HomeDockTab(route: next)
            if scrollTab != target {
                programmaticTarget = target
                withAnimation(still ? nil : .snappy(duration: 0.28, extraBounce: 0)) {
                    scrollTab = target
                }
            }
        }
        .onChange(of: scrollTab) { _, next in
            guard let next else { return }
            if programmaticTarget == next {
                programmaticTarget = nil
            } else {
                programmaticTarget = nil
                if next.routeTab != tab { Haptics.select() }
            }
            if tab != next.routeTab { tab = next.routeTab }
            if keyboardVisible && next != .artifacts { Keyboard.dismiss() }
        }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillShowNotification)) { _ in
            withAnimation(still ? nil : .easeOut(duration: 0.2)) {
                keyboardVisible = true
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillHideNotification)) { _ in
            withAnimation(still ? nil : .easeOut(duration: 0.2)) {
                keyboardVisible = false
            }
        }
    }

    private func selectDockTab(_ next: HomeDockTab) {
        if next.routeTab != tab { Haptics.select() }
        if keyboardVisible { Keyboard.dismiss() }
        programmaticTarget = next
        tab = next.routeTab
        withAnimation(still ? nil : .snappy(duration: 0.28, extraBounce: 0)) {
            scrollTab = next
        }
    }
}

struct HomeFloatingDock: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    let progress: CGFloat
    let openAsksCount: Int
    let onSelect: (HomeDockTab) -> Void
    var onNewChat: (() -> Void)? = nil

    private var activeIndex: Int {
        min(max(Int(progress.rounded()), 0), HomeDockTab.allCases.count - 1)
    }

    var body: some View {
        ZStack(alignment: .bottom) {
            LinearGradient(
                stops: [
                    .init(color: palette.ground.opacity(0), location: 0),
                    .init(color: palette.ground.opacity(0.84), location: 0.48),
                    .init(color: palette.ground.opacity(0.96), location: 1),
                ],
                startPoint: .top,
                endPoint: .bottom
            )
            .frame(height: 98)
            .ignoresSafeArea(.container, edges: .bottom)
            .allowsHitTesting(false)

            HStack(spacing: 10) {
                pill
                if let onNewChat {
                    newChatOrb(action: onNewChat)
                }
            }
            .frame(maxWidth: 360)
            .padding(.horizontal, 16)
            .padding(.bottom, 6)
        }
    }

    private var pill: some View {
        let count = CGFloat(HomeDockTab.allCases.count)
        let border = palette.isLight ? palette.borderStrong : Color.white.opacity(0.11)
        let tint = palette.isLight ? palette.raised.opacity(0.72) : palette.ground.opacity(0.62)

        return ZStack {
            GeometryReader { geo in
                let segment = geo.size.width / count
                let clamped = min(max(progress, 0), count - 1)
                Capsule()
                    .fill(palette.active)
                    .frame(width: segment, height: geo.size.height)
                    .offset(x: clamped * segment)
            }

            HStack(spacing: 0) {
                ForEach(HomeDockTab.allCases) { item in
                    dockItem(item, selected: activeIndex == item.rawValue)
                }
            }
        }
        .padding(5)
        .frame(maxWidth: .infinity)
        .frame(height: 60)
        .background {
            ZStack {
                Capsule().fill(.ultraThinMaterial)
                Capsule().fill(tint)
            }
            .environment(\.colorScheme, palette.isLight ? .light : .dark)
        }
        .overlay(Capsule().strokeBorder(border, lineWidth: 1))
        .shadow(color: Color.black.opacity(palette.isLight ? 0.14 : 0.45), radius: 18, y: 8)
    }

    private func newChatOrb(action: @escaping () -> Void) -> some View {
        let border = palette.isLight ? palette.borderStrong : Color.white.opacity(0.16)
        let tint = palette.isLight ? palette.raised.opacity(0.82) : palette.active.opacity(0.84)
        let sheen = LinearGradient(
            colors: [
                Color.white.opacity(palette.isLight ? 0.35 : 0.09),
                Color.clear,
            ],
            startPoint: .top,
            endPoint: .bottom
        )

        return Button {
            Haptics.tap()
            action()
        } label: {
            IconView(icon: Icons.plus, size: 22)
                .foregroundStyle(palette.ink)
                .frame(width: 60, height: 60)
                .background {
                    ZStack {
                        Circle().fill(.ultraThinMaterial)
                        Circle().fill(tint)
                        Circle().fill(sheen)
                    }
                    .environment(\.colorScheme, palette.isLight ? .light : .dark)
                }
                .overlay(Circle().strokeBorder(border, lineWidth: 1))
                .shadow(color: Color.black.opacity(palette.isLight ? 0.14 : 0.48), radius: 18, y: 8)
                .contentShape(Circle())
        }
        .buttonStyle(OrbPressStyle(reducedMotion: still))
        .accessibilityLabel("New chat")
    }

    private func dockItem(_ item: HomeDockTab, selected: Bool) -> some View {
        Button {
            onSelect(item)
        } label: {
            VStack(spacing: 2.5) {
                ZStack(alignment: .topTrailing) {
                    IconView(icon: item.icon, size: 19)
                        .foregroundStyle(selected ? palette.accent : palette.tertiary)
                        .frame(width: 20, height: 20)
                    if item == .calls && openAsksCount > 0 {
                        asksBadge(openAsksCount)
                            .offset(x: 9, y: -5)
                    }
                }
                Text(item.title)
                    .font(Theme.ui(10, selected ? .semibold : .medium))
                    .tracking(0.05)
                    .foregroundStyle(selected ? palette.accent : palette.tertiary)
                    .lineLimit(1)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(item.title)
        .accessibilityValue(item == .calls && openAsksCount > 0 ? "\(openAsksCount) waiting" : "")
        .accessibilityAddTraits(selected ? [.isSelected, .isButton] : .isButton)
    }

    private func asksBadge(_ count: Int) -> some View {
        Text(count > 99 ? "99+" : "\(count)")
            .font(Theme.ui(9.5, .semibold))
            .monospacedDigit()
            .foregroundStyle(palette.ground)
            .padding(.horizontal, 4)
            .frame(minWidth: 16, minHeight: 15)
            .background(Capsule().fill(palette.warn))
            .overlay(Capsule().strokeBorder(palette.raised, lineWidth: 1.5))
    }
}

private struct OrbPressStyle: ButtonStyle {
    let reducedMotion: Bool

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed && !reducedMotion ? 0.92 : 1)
            .opacity(configuration.isPressed && reducedMotion ? 0.72 : 1)
            .animation(reducedMotion ? nil : .snappy(duration: 0.16, extraBounce: 0), value: configuration.isPressed)
    }
}
