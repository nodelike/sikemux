import SwiftUI

struct ArtifactsTab: View {
    @Environment(\.palette) private var palette
    let core: String
    let view: DeviceView
    let scope: ProjectInfo?
    var active: Bool = true

    @State private var query = ""
    @FocusState private var searching: Bool

    private static let typingRest: Duration = .milliseconds(180)

    var body: some View {
        let store = HostArtifacts.of(core)
        let live = Hub.shared.live(core)
        let words = query.trimmingCharacters(in: .whitespacesAndNewlines)
        let items = filtered(store.items, words: words)
        let pinned = items.filter { $0.pinned }
        let shared = items.filter { !$0.pinned && $0.shared != nil }
        let expiring = items.filter { !$0.pinned && $0.shared == nil }

        MinuteClock { now in
            VStack(alignment: .leading, spacing: 0) {
                searchBar
                    .padding(.top, 10)
                    .padding(.bottom, 8)

                if let problem = store.problem, !items.isEmpty {
                    ProblemLine(text: problem)
                        .padding(.horizontal, 4)
                        .padding(.bottom, 8)
                }

                if store.loading && !store.hasLoaded && items.isEmpty {
                    HStack(spacing: 10) {
                        Working()
                        Text(ArtifactWords.loadingArtifacts)
                            .font(Theme.ui(13.5))
                            .foregroundStyle(palette.tertiary)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.top, 56)
                } else if let problem = store.problem, items.isEmpty {
                    VStack(spacing: 12) {
                        ProblemLine(text: problem, centred: true)
                        Chip(title: "Try again") {
                            Task { await store.load(project: scope?.path, words: words) }
                        }
                    }
                    .padding(.top, 40)
                    .padding(.horizontal, 12)
                } else if items.isEmpty {
                    EmptyState(
                        icon: words.isEmpty ? Icons.presentation : Icons.search,
                        text: emptyText(words: words))
                } else {
                    if !pinned.isEmpty {
                        SectionLabel("Pinned", count: pinned.count)
                        Rows {
                            ForEach(pinned) { item in
                                ArtifactRow(core: core, item: item, now: now)
                            }
                        }
                    }
                    if !shared.isEmpty {
                        SectionLabel("Shared", count: shared.count)
                        Rows {
                            ForEach(shared) { item in
                                ArtifactRow(core: core, item: item, now: now)
                            }
                        }
                    }
                    if !expiring.isEmpty {
                        SectionLabel("Expiring", count: expiring.count)
                        Rows {
                            ForEach(expiring) { item in
                                ArtifactRow(core: core, item: item, now: now)
                            }
                        }
                    }
                }
            }
        }
        .task(id: "\(scope?.path ?? "")|\(live.isOpen)|\(active)") {
            guard active else { return }
            await store.load(project: scope?.path, words: words, silent: store.hasLoaded)
        }
        .task(id: words) {
            guard active, store.hasLoaded else { return }
            if !words.isEmpty { try? await Task.sleep(for: Self.typingRest) }
            guard !Task.isCancelled else { return }
            await store.load(project: scope?.path, words: words, silent: true)
        }
    }

    private var searchBar: some View {
        HStack(spacing: 8) {
            IconView(icon: Icons.search, size: 15).foregroundStyle(palette.tertiary)
            TextField(
                "", text: $query, prompt: Text("Search artifacts…").foregroundStyle(palette.tertiary)
            )
            .font(Theme.ui(15))
            .foregroundStyle(palette.ink)
            .tint(palette.accent)
            .autocorrectionDisabled()
            .textInputAutocapitalization(.never)
            .submitLabel(.search)
            .focused($searching)
            if !query.isEmpty {
                Button {
                    Haptics.tap()
                    query = ""
                } label: {
                    IconView(icon: Icons.close, size: 14)
                        .foregroundStyle(palette.tertiary)
                        .frame(width: 28, height: 28)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Clear search")
            }
        }
        .padding(.horizontal, 12)
        .frame(height: 40)
        .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(palette.sunken))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(
                searching ? palette.borderSelected : palette.border, lineWidth: 1))
    }

    private func filtered(_ items: [ArtifactItem], words: String) -> [ArtifactItem] {
        let terms = words.lowercased().split(whereSeparator: \.isWhitespace).map(String.init)
        guard !terms.isEmpty else { return items }
        return items.filter { item in
            let haystack = "\(item.title) \(item.agent ?? "") \(item.id)".lowercased()
            return terms.allSatisfy { haystack.contains($0) }
        }
    }

    private func emptyText(words: String) -> String {
        if !words.isEmpty { return String(localized: "No artifacts match.") }
        if let scope { return String(localized: "No artifacts in \(scope.name).") }
        return String(localized: "No artifacts yet.")
    }
}

struct ArtifactRow: View {
    @Environment(\.palette) private var palette
    let core: String
    let item: ArtifactItem
    let now: Date

    var body: some View {
        let shared = item.shared != nil
        Button {
            Haptics.tap()
            Router.shared.push(.artifact(core: core, id: item.id, title: item.title))
        } label: {
            HStack(spacing: 10) {
                IconView(icon: item.pinned ? ArtifactIcons.pinFilled : Icons.presentation, size: 15)
                    .foregroundStyle(item.pinned || shared ? palette.accent : palette.tertiary)
                    .frame(width: 20, height: 20)
                Text(item.title)
                    .font(Theme.ui(14.5, .medium))
                    .tracking(-0.15)
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .frame(maxWidth: .infinity, alignment: .leading)
                HStack(spacing: 6) {
                    Text(ArtifactWords.lifeCompact(item, now: now))
                        .font(Theme.mono(11.5))
                        .foregroundStyle(palette.tertiary)
                        .lineLimit(1)
                    if shared {
                        IconView(icon: Icons.link, size: 12)
                            .foregroundStyle(palette.accent)
                            .accessibilityLabel("Shared")
                    }
                }
                .fixedSize()
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 10)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(RowPressStyle())
        .contextMenu {
            Button {
                Haptics.select()
                let next = !item.pinned
                Task { try? await HostArtifacts.of(core).pin(item.id, pinned: next) }
            } label: {
                Text(item.pinned ? "Unpin" : "Pin to top")
            }
        }
    }
}
