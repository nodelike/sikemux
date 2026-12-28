import SwiftUI

struct StoryDeckHero: View {
    @Environment(\.palette) private var palette
    @Environment(\.openURL) private var openURL
    let core: String
    let call: PersonCall
    let explicitChoice: [String]
    let canAnswer: Bool
    let onTakeOverTab: () -> Void
    let onOpenFrontTab: (CallFront.Tab) -> Void
    let onSelectOption: (String) -> Void

    @State private var activeOptionIndex = 0

    private var picturedOptions: [CallOption] {
        call.options.filter { $0.picture != nil }
    }

    private var pages: [PageRef] { CallWords.pages(call) }

    private var visibleFront: CallFront? { Self.visibleFront(call) }

    private static func visibleFront(_ call: PersonCall) -> CallFront? {
        guard let front = call.front else { return nil }
        if case .tab(let tab) = front, CallWords.isInternalPageUrl(tab.url) { return nil }
        return front
    }

    /// Whether `call` has anything to show between its question and its context.
    static func shows(_ call: PersonCall) -> Bool {
        call.tab != nil || visibleFront(call) != nil || call.link != nil || !CallWords.pages(call).isEmpty
            || call.options.contains { $0.picture != nil } || StoryDeckRules.leadEvidence(call) != nil
    }

    var body: some View {
        if let tab = call.tab {
            BrowserPreviewCard(core: core, tab: tab, canInteract: canAnswer, onTakeOver: onTakeOverTab)
        } else {
            VStack(alignment: .leading, spacing: 8) {
                if let front = visibleFront {
                    CallFrontCard(core: core, call: call, front: front, onOpenTab: onOpenFrontTab)
                }
                if !picturedOptions.isEmpty {
                    visualOptionsHero
                } else if !pages.isEmpty {
                    PageCard(core: core, pages: pages, subtitle: CallWords.artifactSubtitle(call))
                } else if let firstEvidence = StoryDeckRules.leadEvidence(call) {
                    VStack(alignment: .leading, spacing: 6) {
                        CallPicture(core: core, path: firstEvidence.picture, whole: true)
                            .frame(height: 164)
                        if !firstEvidence.what.isEmpty {
                            Text(firstEvidence.what)
                                .font(Theme.meta)
                                .foregroundStyle(palette.tertiary)
                                .lineLimit(2)
                        }
                    }
                } else if let link = call.link {
                    CallLinkTile(link: link) {}
                }
            }
        }
    }

    private var visualOptionsHero: some View {
        let clamped = min(max(0, activeOptionIndex), max(0, picturedOptions.count - 1))
        let current = picturedOptions[clamped]
        let shape = RoundedRectangle(cornerRadius: Radius.card, style: .continuous)
        return VStack(alignment: .leading, spacing: 8) {
            Button {
                if let page = pages.first {
                    Haptics.tap()
                    let title = page.title.isEmpty ? "Artifact" : page.title
                    Router.shared.push(.artifact(core: core, id: page.id, title: title))
                }
            } label: {
                CallPicture(core: core, path: current.picture, whole: true)
                    .frame(height: 172)
            }
            .buttonStyle(.plain)

            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
                    ForEach(Array(picturedOptions.enumerated()), id: \.element.id) { index, option in
                        let selected = index == clamped
                        let pillShape = RoundedRectangle(cornerRadius: 8, style: .continuous)
                        Button {
                            Haptics.select()
                            activeOptionIndex = index
                            onSelectOption(option.id)
                        } label: {
                            Text(StoryDeckRules.shortLabel(option))
                                .font(Theme.ui(12, selected ? .semibold : .medium))
                                .foregroundStyle(selected ? palette.accent : palette.secondary)
                                .padding(.horizontal, 10)
                                .padding(.vertical, 5)
                                .background(pillShape.fill(selected ? palette.accentSoft : palette.raised))
                                .overlay(
                                    pillShape.strokeBorder(selected ? palette.accent : palette.border, lineWidth: 1)
                                )
                        }
                        .buttonStyle(.plain)
                    }
                    if let page = pages.first {
                        Button("Inspect") {
                            Haptics.tap()
                            let title = page.title.isEmpty ? "Artifact" : page.title
                            Router.shared.push(.artifact(core: core, id: page.id, title: title))
                        }
                        .font(Theme.ui(12, .medium))
                        .foregroundStyle(palette.accent)
                        .padding(.horizontal, 8)
                        .buttonStyle(PressFade())
                    }
                }
            }
        }
        .padding(10)
        .background(shape.fill(palette.sunken))
        .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
        .onChange(of: call.id, initial: true) { _, _ in
            let target = explicitChoice.first ?? call.pick
            activeOptionIndex = picturedOptions.firstIndex { $0.id == target } ?? 0
        }
    }
}

/// The browser tab or simulator the ask's agent had in front on its desk.
struct CallFrontCard: View {
    @Environment(\.palette) private var palette
    @Environment(\.crew) private var crew
    let core: String
    let call: PersonCall
    let front: CallFront
    let onOpenTab: (CallFront.Tab) -> Void

    var body: some View {
        switch front {
        case .tab(let tab):
            tabRow(tab)
        case .simulator(let sim):
            simulatorRow(sim)
        case .unknown:
            EmptyView()
        }
    }

    private func tabRow(_ tab: CallFront.Tab) -> some View {
        let host = CallWords.tabHostLabel(tab.url)
        let trimmed = tab.title.trimmingCharacters(in: .whitespacesAndNewlines)
        let title = trimmed.isEmpty ? (host.isEmpty ? tab.url : host) : trimmed
        let owner = CallWords.frontOwnerName(call, agentId: tab.agentId, crew: crew)
        let meta =
            host.isEmpty
            ? String(localized: "@\(owner)'s browser tab")
            : String(localized: "@\(owner)'s browser tab · \(host)")
        let mark = URL(string: tab.url).flatMap(ServiceMark.of).flatMap { Icons.named($0) } ?? Icons.globe
        let shape = RoundedRectangle(cornerRadius: Radius.control, style: .continuous)
        return Button {
            Haptics.tap()
            onOpenTab(tab)
        } label: {
            HStack(spacing: 10) {
                thumb(icon: mark)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .font(Theme.ui(14, .medium))
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)
                        .truncationMode(.tail)
                    Text(meta)
                        .font(Theme.ui(12))
                        .foregroundStyle(palette.inkFaint)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                Spacer(minLength: 4)
                IconView(icon: Icons.chevron, size: 12).foregroundStyle(palette.rest)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(shape.fill(palette.raised))
            .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(ActiveFill(radius: Radius.control))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(title), \(meta)")
        .accessibilityAddTraits(.isButton)
    }

    private func simulatorRow(_ sim: CallFront.Simulator) -> some View {
        let owner = CallWords.frontOwnerName(call, agentId: sim.agentId, crew: crew)
        let meta = String(localized: "@\(owner)'s simulator")
        let live = Hub.shared.live(core)
        let device = Hub.shared.device(core)
        let hostName = device?.displayName ?? String(localized: "Host")
        let hostKind = resolveHostKind(
            viewKind: live.view?.hostKind, infoKind: live.host?.kind, savedKind: device?.hostKind)
        let shape = RoundedRectangle(cornerRadius: Radius.control, style: .continuous)
        return HStack(spacing: 10) {
            thumb(icon: Icons.phone)
            VStack(alignment: .leading, spacing: 2) {
                Text(sim.device)
                    .font(Theme.ui(14, .medium))
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Text(meta)
                    .font(Theme.ui(12))
                    .foregroundStyle(palette.inkFaint)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            Spacer(minLength: 6)
            HStack(spacing: 5) {
                if sim.named == true {
                    Circle().fill(palette.warn).frame(width: 6, height: 6)
                }
                IconView(icon: hostKind.icon, size: 11).foregroundStyle(palette.tertiary)
                Text(String(localized: "On \(hostName)"))
                    .font(Theme.ui(12))
                    .foregroundStyle(palette.tertiary)
                    .lineLimit(1)
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(shape.fill(palette.raised))
        .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(sim.device), \(meta), On \(hostName)")
    }

    private func thumb(icon: IconDef) -> some View {
        let shape = RoundedRectangle(cornerRadius: 7, style: .continuous)
        return ZStack {
            palette.sunken
            IconView(icon: icon, size: 17).foregroundStyle(palette.tertiary)
        }
        .frame(width: 40, height: 38)
        .clipShape(shape)
        .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
    }
}
