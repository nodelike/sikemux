import SwiftUI

struct StoryDeckHero: View {
    @Environment(\.palette) private var palette
    @Environment(\.openURL) private var openURL
    let core: String
    let call: PersonCall
    let explicitChoice: [String]
    let canAnswer: Bool
    let onTakeOverTab: () -> Void
    let onSelectOption: (String) -> Void

    @State private var activeOptionIndex = 0

    private var picturedOptions: [CallOption] {
        call.options.filter { $0.picture != nil }
    }

    private var pages: [PageRef] { CallWords.pages(call) }

    var body: some View {
        if let tab = call.tab {
            BrowserPreviewCard(core: core, tab: tab, canInteract: canAnswer, onTakeOver: onTakeOverTab)
        } else if !picturedOptions.isEmpty {
            visualOptionsHero
        } else if !pages.isEmpty {
            PageCard(core: core, pages: pages, subtitle: CallWords.artifactSubtitle(call))
        } else if let firstEvidence = (call.evidence ?? []).first(where: { $0.picture != nil }) {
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
