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
        let shared = items.filter { $0.shared != nil }
        let expiring = items.filter { $0.shared == nil && !$0.life.isKept }
        let kept = items.filter { $0.shared == nil && $0.life.isKept }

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
                    if !shared.isEmpty {
                        SectionLabel("Shared", count: shared.count)
                        Rows {
                            ForEach(shared) { item in
                                ArtifactRow(core: core, view: view, scope: scope, item: item, now: now)
                            }
                        }
                    }
                    if !expiring.isEmpty {
                        SectionLabel("Expiring", count: expiring.count)
                        Rows {
                            ForEach(expiring) { item in
                                ArtifactRow(core: core, view: view, scope: scope, item: item, now: now)
                            }
                        }
                    }
                    if !kept.isEmpty {
                        SectionLabel("Kept", count: kept.count)
                        Rows {
                            ForEach(kept) { item in
                                ArtifactRow(core: core, view: view, scope: scope, item: item, now: now)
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
            let haystack = "\(item.title) \(item.agent ?? "")".lowercased()
            return terms.allSatisfy { haystack.contains($0) }
        }
    }

    private func emptyText(words: String) -> String {
        if !words.isEmpty { return String(localized: "No artifacts match.") }
        if let scope { return String(localized: "No artifacts in \(scope.name).") }
        return String(localized: "No artifacts yet.")
    }
}

private struct ArtifactRow: View {
    @Environment(\.palette) private var palette
    let core: String
    let view: DeviceView
    let scope: ProjectInfo?
    let item: ArtifactItem
    let now: Date

    var body: some View {
        let project = scope == nil ? item.project.map { view.projectName($0) } : nil
        let detail = metaParts.joined(separator: " · ")

        Row(
            title: item.title,
            detail: detail.isEmpty ? nil : detail,
            place: project,
            onPress: {
                Haptics.tap()
                Router.shared.push(.artifact(core: core, id: item.id, title: item.title))
            },
            mark: {
                IconView(icon: Icons.presentation, size: 15)
                    .foregroundStyle(item.shared != nil ? palette.accent : palette.secondary)
            },
            end: {
                HStack(spacing: 6) {
                    if item.shared != nil {
                        SharedBadge()
                    }
                    keepIndicator
                }
                .fixedSize()
            })
    }

    private var metaParts: [String] {
        var parts: [String] = []
        if let handle = ArtifactWords.handle(item.agent) {
            parts.append(handle)
        }
        parts.append(Format.age(Format.date(millis: item.shownAt), now: now))
        return parts
    }

    @ViewBuilder
    private var keepIndicator: some View {
        switch item.life {
        case .kept:
            IconView(icon: ArtifactIcons.pinFilled, size: 13)
                .foregroundStyle(palette.accent)
                .accessibilityLabel("Kept")
        case .goes(let at):
            let left = ArtifactWords.shortLeft(until: at, now: now)
            HStack(spacing: 3) {
                IconView(icon: Icons.timer, size: 12)
                Text(left).font(Theme.ui(12)).monospacedDigit()
            }
            .foregroundStyle(palette.tertiary)
            .accessibilityLabel("Expires in \(left)")
        case .withCall:
            HStack(spacing: 3) {
                IconView(icon: Icons.timer, size: 12)
                Text(ArtifactWords.withAsk).font(Theme.ui(12))
            }
            .foregroundStyle(palette.tertiary)
            .accessibilityLabel("Expires with its ask")
        }
    }
}

private struct SharedBadge: View {
    @Environment(\.palette) private var palette

    var body: some View {
        HStack(spacing: 3) {
            IconView(icon: Icons.share, size: 10)
            Text("Shared").font(Theme.ui(11, .medium))
        }
        .foregroundStyle(palette.accent)
        .padding(.horizontal, 6)
        .frame(height: 20)
        .background(RoundedRectangle(cornerRadius: 5, style: .continuous).fill(palette.accentSoft))
        .overlay(
            RoundedRectangle(cornerRadius: 5, style: .continuous)
                .strokeBorder(palette.borderSelected, lineWidth: 1)
        )
        .accessibilityLabel("Shared")
    }
}
