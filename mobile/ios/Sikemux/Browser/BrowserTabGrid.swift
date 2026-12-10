import SwiftUI

/// An agent's open host tabs as cards, two to a row, each with the last frame streamed from it.
struct BrowserTabGrid: View {
    @Environment(\.palette) private var palette
    let core: String
    let tabs: [BrowserTabSummary]
    let shownId: String?
    let canClose: Bool
    let onPick: (String) -> Void
    let onClose: (String) -> Void
    let onNew: () -> Void
    let onDone: () -> Void

    private let columns = [GridItem(.flexible(), spacing: 12), GridItem(.flexible(), spacing: 12)]

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text(tabs.count == 1 ? "1 tab" : "\(tabs.count) tabs")
                    .font(Theme.ui(15, .semibold))
                    .foregroundStyle(palette.ink)
                Spacer()
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 12)
            ScrollView {
                LazyVGrid(columns: columns, spacing: 12) {
                    ForEach(tabs, id: \.id) { tab in
                        card(tab)
                    }
                }
                .padding(.horizontal, 14)
                .padding(.bottom, 14)
            }
            dock
        }
        .background(palette.ground.ignoresSafeArea())
    }

    private func card(_ tab: BrowserTabSummary) -> some View {
        let shown = tab.id == shownId
        let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
        return VStack(spacing: 0) {
            HStack(spacing: 6) {
                favicon(tab, size: 14)
                Text(tab.shownTitle)
                    .font(Theme.ui(12, .medium))
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                Spacer(minLength: 0)
                if canClose {
                    Button {
                        Haptics.tap()
                        onClose(tab.id)
                    } label: {
                        IconView(icon: Icons.close, size: 11)
                            .foregroundStyle(palette.tertiary)
                            .frame(width: 24, height: 24)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(PressFade())
                    .accessibilityLabel("Close tab")
                }
            }
            .padding(.leading, 10)
            .padding(.trailing, 4)
            .frame(height: 34)
            preview(tab)
                .frame(height: 176)
                .frame(maxWidth: .infinity)
                .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                .padding(.horizontal, 6)
                .padding(.bottom, 6)
        }
        .background(shape.fill(palette.raised))
        .overlay(shape.strokeBorder(shown ? palette.accent : palette.border, lineWidth: shown ? 2 : 1))
        .contentShape(shape)
        .onTapGesture {
            Haptics.select()
            onPick(tab.id)
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(shown ? [.isButton, .isSelected] : .isButton)
    }

    @ViewBuilder
    private func preview(_ tab: BrowserTabSummary) -> some View {
        if let frame = BrowserThumbs.shared.frame(core: core, tabId: tab.id) {
            GeometryReader { geo in
                Image(uiImage: frame)
                    .resizable()
                    .scaledToFill()
                    .frame(width: geo.size.width, height: geo.size.height, alignment: .topLeading)
                    .clipped()
            }
        } else {
            ZStack {
                palette.sunken
                VStack(spacing: 10) {
                    favicon(tab, size: 30)
                    Text(tab.domain)
                        .font(Theme.mono(10.5))
                        .foregroundStyle(palette.tertiary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .padding(.horizontal, 8)
                }
            }
        }
    }

    @ViewBuilder
    private func favicon(_ tab: BrowserTabSummary, size: CGFloat) -> some View {
        if let icon = BrowserThumbs.shared.icon(tab.favicon) {
            Image(uiImage: icon)
                .resizable()
                .scaledToFit()
                .frame(width: size, height: size)
                .clipShape(RoundedRectangle(cornerRadius: size / 4, style: .continuous))
        } else {
            IconView(icon: Icons.globe, size: size * 0.86)
                .foregroundStyle(palette.tertiary)
                .frame(width: size, height: size)
        }
    }

    private var dock: some View {
        HStack(spacing: 10) {
            Button {
                Haptics.tap()
                onNew()
            } label: {
                HStack(spacing: 6) {
                    IconView(icon: Icons.plus, size: 13)
                    Text("New tab").font(Theme.ui(14, .semibold))
                }
                .foregroundStyle(palette.ink)
                .padding(.horizontal, 16)
                .padding(.vertical, 11)
                .background(Capsule().fill(palette.raised))
                .overlay(Capsule().strokeBorder(palette.border, lineWidth: 1))
            }
            .buttonStyle(PressFade())
            Spacer()
            Button {
                Haptics.tap()
                onDone()
            } label: {
                Text("Done")
                    .font(Theme.ui(14, .semibold))
                    .foregroundStyle(palette.ground)
                    .padding(.horizontal, 22)
                    .padding(.vertical, 11)
                    .background(Capsule().fill(palette.accent))
            }
            .buttonStyle(PressFade())
        }
        .padding(.horizontal, 16)
        .padding(.top, 10)
        .padding(.bottom, 8)
        .background(palette.ground)
        .overlay(alignment: .top) { Hairline(color: palette.border) }
    }
}
