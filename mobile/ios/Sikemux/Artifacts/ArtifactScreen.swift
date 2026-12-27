import SwiftUI

struct ArtifactScreen: View {
    let core: String
    let id: String
    var initialTitle: String?

    var body: some View {
        ArtifactViewer(core: core, id: id, initialTitle: initialTitle)
            .id(id)
            .watching(core)
    }
}

/// What asking the host about an artifact on screen came back with.
private enum ArtifactReading: Sendable {
    case current(ArtifactItem)
    case changed(ArtifactDocument)
}

private struct ArtifactViewer: View {
    @Environment(\.palette) private var palette
    let core: String
    let id: String
    let initialTitle: String?

    @State private var activeId: String
    @State private var html: String?
    @State private var lazyAssets = false
    @State private var shownAt = 0
    @State private var item: ArtifactItem?
    @State private var desk: String?
    @State private var fetching = false
    @State private var webFinished = false
    @State private var loadProblem: String?
    @State private var sharing = false
    @State private var pickingVersions = false
    @State private var versionHistory: PageVersions?
    @State private var loadingVersions = false
    @State private var versionsProblem: String?
    @State private var toast = Offer<String>()
    @State private var failure: Failure?

    init(core: String, id: String, initialTitle: String?) {
        self.core = core
        self.id = id
        self.initialTitle = initialTitle
        _activeId = State(initialValue: id)
    }

    private var store: HostArtifacts { HostArtifacts.of(core) }
    private var live: HostLive { Hub.shared.live(core) }
    private var canAct: Bool { Hub.shared.device(core)?.access != .watch && live.isOpen }
    private var currentItem: ArtifactItem? { item ?? store.item(activeId) }
    private var title: String { currentItem?.title ?? initialTitle ?? String(localized: "Artifact") }
    private var pinned: Bool { currentItem?.pinned == true }
    private var isShared: Bool { currentItem?.shared != nil }
    private var isLoading: Bool { fetching || (html != nil && !webFinished) }
    private var standing: ArtifactVersionStanding {
        ArtifactVersionStanding.resolve(activeId: activeId, item: currentItem, history: versionHistory)
    }

    var body: some View {
        Screen {
            Nav(
                title: {
                    HStack(spacing: 6) {
                        NavTitle(text: title)
                        if standing.showChip {
                            ArtifactVersionChip(standing: standing, onTap: openVersionPicker)
                        }
                    }
                },
                end: { headerActions }
            )
            Hairline(color: palette.border)
            if standing.older {
                ArtifactOlderVersionBar(standing: standing) {
                    switchVersion(standing.latestId)
                }
            }

            ZStack {
                palette.ground

                if let html {
                    ArtifactWebView(
                        core: core,
                        pageId: activeId,
                        html: html,
                        shownAt: shownAt,
                        lazyAssets: lazyAssets,
                        onFinish: { webFinished = true },
                        onFail: { message in
                            webFinished = true
                            loadProblem = message
                        }
                    )
                }

                if let loadProblem, html == nil {
                    Prompt(icon: Icons.warning, title: "Couldn't load artifact", detail: loadProblem, fill: true) {
                        ActionButton("Try again", kind: .primary) {
                            Haptics.tap()
                            Task { await fetch() }
                        }
                        .padding(.top, 20)
                    }
                } else if isLoading {
                    loadingOverlay
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .safeAreaInset(edge: .bottom, spacing: 0) {
                ArtifactComposerBar(
                    core: core, id: activeId, title: title, item: currentItem, desk: desk,
                    olderVersion: standing.older ? standing.version : nil)
            }
            .overlay(alignment: .top) {
                if let note = toast.current {
                    Text(note)
                        .font(Theme.ui(13, .medium))
                        .foregroundStyle(palette.ink)
                        .padding(.horizontal, 14)
                        .frame(height: 34)
                        .background(Capsule().fill(palette.raised))
                        .overlay(Capsule().strokeBorder(palette.borderStrong, lineWidth: 1))
                        .padding(.top, 12)
                        .transition(.opacity.combined(with: .move(edge: .top)))
                }
            }
            .animation(.easeOut(duration: 0.16), value: toast.current)
        }
        .sheet(shown: $sharing) {
            ArtifactShareSheet(
                core: core, id: activeId, title: title, canAct: canAct, share: currentItem?.shared,
                onShared: { updated in
                    if var meta = currentItem {
                        meta.shared = updated
                        item = meta
                        store.record(meta)
                    } else {
                        Task { await store.refresh() }
                    }
                },
                onClose: { sharing = false })
        }
        .sheet(shown: $pickingVersions) {
            ArtifactVersionsSheet(
                title: title,
                activeId: activeId,
                history: versionHistory,
                loading: loadingVersions,
                problem: versionsProblem,
                onRetry: { Task { await fetchVersions(force: true) } },
                onPick: { picked in
                    pickingVersions = false
                    switchVersion(picked.id)
                }
            )
        }
        .failureAlert($failure)
        .task(id: html != nil && !webFinished) {
            guard html != nil, !webFinished else { return }
            try? await Task.sleep(for: .milliseconds(2500))
            if !Task.isCancelled { webFinished = true }
        }
        .task(id: "\(activeId)|\(live.isOpen)") {
            let targetId = activeId
            if item?.id != targetId { item = store.item(targetId) }
            if html == nil {
                let cached: CachedArtifactHtml?
                if let memory = store.cachedHtml(targetId) {
                    cached = memory
                } else {
                    cached = await store.hydrateHtml(targetId)
                }
                guard !Task.isCancelled, activeId == targetId else { return }
                if let cached {
                    html = cached.html
                    lazyAssets = cached.lazyAssets == true
                    shownAt = cached.page?.shownAt ?? 0
                    if item == nil, let page = cached.page { item = page }
                    if desk == nil, let cachedDesk = cached.desk { desk = cachedDesk }
                }
            }
            await fetch(silent: html != nil)
        }
    }

    @ViewBuilder
    private var headerActions: some View {
        Button(action: togglePin) {
            IconView(icon: pinned ? ArtifactIcons.pinFilled : ArtifactIcons.pin, size: 17)
                .foregroundStyle(pinned ? palette.accent : palette.tertiary)
                .frame(width: 40, height: 44)
                .contentShape(Circle())
        }
        .buttonStyle(PressFade())
        .disabled(!canAct)
        .opacity(canAct ? 1 : 0.4)
        .accessibilityLabel(ArtifactWords.pinAccessibility(currentItem))

        Button {
            Haptics.tap()
            sharing = true
        } label: {
            IconView(icon: Icons.share, size: 17)
                .foregroundStyle(isShared ? palette.accent : palette.tertiary)
                .frame(width: 40, height: 44)
                .contentShape(Circle())
        }
        .buttonStyle(PressFade())
        .disabled(!live.isOpen && !isShared)
        .opacity((live.isOpen || isShared) ? 1 : 0.4)
        .accessibilityLabel(isShared ? "Shared" : "Share")
    }

    private var loadingOverlay: some View {
        VStack(spacing: 12) {
            Working()
            Text(ArtifactWords.loadingArtifact)
                .font(Theme.ui(13.5))
                .foregroundStyle(palette.tertiary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(palette.ground)
    }

    private func fetch(silent: Bool = false) async {
        let targetId = activeId
        guard let connection = live.connection else {
            if case .closed(let reason, _) = live.status {
                fetching = false
                if html == nil { loadProblem = reason }
            } else if !silent {
                fetching = true
            }
            return
        }
        if !silent { fetching = true }
        loadProblem = nil
        do {
            let kept = html == nil ? nil : store.cachedHtml(targetId)
            let outcome: Result<ArtifactReading, Error>? = await raceTimeout(for: .seconds(25)) {
                do {
                    if let kept, let latest = try await ArtifactAPI.latest(connection, id: targetId),
                        kept.isCurrent(latest)
                    {
                        return .success(.current(latest))
                    }
                    return .success(.changed(try await ArtifactAPI.read(connection, id: targetId)))
                } catch {
                    return .failure(error)
                }
            }
            guard !Task.isCancelled, activeId == targetId else { return }
            guard let outcome else {
                fetching = false
                if html == nil { loadProblem = String(localized: "Timed out loading artifact.") }
                return
            }
            let document: ArtifactDocument
            switch try outcome.get() {
            case .current(let latest):
                item = latest
                store.record(latest)
                fetching = false
                return
            case .changed(let read):
                document = read
            }
            desk = document.desk?.isEmpty == false ? document.desk : nil
            if let page = document.page {
                item = page
                store.record(page)
            }
            let isLazy = document.lazyAssets == true
            store.storeHtml(
                id: targetId,
                doc: CachedArtifactHtml(
                    html: document.html,
                    page: document.page,
                    lazyAssets: isLazy,
                    desk: desk
                ))
            let readAt = document.page?.shownAt ?? 0
            if html != document.html || lazyAssets != isLazy || shownAt != readAt {
                lazyAssets = isLazy
                shownAt = readAt
                html = document.html
            } else {
                webFinished = true
            }
            fetching = false
        } catch {
            guard !Task.isCancelled, activeId == targetId else { return }
            fetching = false
            if html == nil { loadProblem = problem(error) }
        }
    }

    private func openVersionPicker() {
        pickingVersions = true
        Task { await fetchVersions(force: true) }
    }

    private func fetchVersions(force: Bool) async {
        if !force, versionHistory != nil { return }
        let targetId = activeId
        loadingVersions = true
        versionsProblem = nil
        do {
            let fetched = try await store.versions(targetId)
            guard !Task.isCancelled else { return }
            versionHistory = fetched
            loadingVersions = false
        } catch {
            guard !Task.isCancelled else { return }
            loadingVersions = false
            versionsProblem = problem(error)
        }
    }

    private func switchVersion(_ targetId: String) {
        guard !targetId.isEmpty, targetId != activeId else { return }
        html = nil
        lazyAssets = false
        shownAt = 0
        webFinished = false
        loadProblem = nil
        desk = nil
        item = store.item(targetId)
        activeId = targetId
    }

    private func togglePin() {
        guard canAct else { return }
        let targetId = activeId
        let targetPin = !pinned
        let previous = currentItem
        Haptics.select()
        if var optimistic = previous {
            optimistic.pinned = targetPin
            item = optimistic
        }
        toast.offer(targetPin ? String(localized: "Pinned to top") : String(localized: "Unpinned"))
        Task {
            do {
                try await store.pin(targetId, pinned: targetPin)
                if activeId == targetId, let refreshed = store.item(targetId) { item = refreshed }
            } catch {
                if activeId == targetId { item = previous }
                Haptics.failure()
                failure = Failure(
                    targetPin ? String(localized: "Could not pin artifact") : String(localized: "Could not unpin"),
                    error)
            }
        }
    }
}
