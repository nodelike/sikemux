import SwiftUI

struct ArtifactScreen: View {
    let core: String
    let id: String
    var initialTitle: String?

    var body: some View {
        ArtifactViewer(core: core, id: id, initialTitle: initialTitle)
            .watching(core)
    }
}

private struct ArtifactViewer: View {
    @Environment(\.palette) private var palette
    let core: String
    let id: String
    let initialTitle: String?

    @State private var html: String?
    @State private var lazyAssets = false
    @State private var item: ArtifactItem?
    @State private var desk: String?
    @State private var fetching = false
    @State private var webFinished = false
    @State private var loadProblem: String?
    @State private var sharing = false
    @State private var toast = Offer<String>()
    @State private var failure: Failure?
    @State private var composerHeight: CGFloat = 0

    private var store: HostArtifacts { HostArtifacts.of(core) }
    private var live: HostLive { Hub.shared.live(core) }
    private var canAct: Bool { Hub.shared.device(core)?.access != .watch && live.isOpen }
    private var currentItem: ArtifactItem? { item ?? store.item(id) }
    private var title: String { currentItem?.title ?? initialTitle ?? String(localized: "Artifact") }
    private var kept: Bool { currentItem?.life.isKept == true }
    private var isShared: Bool { currentItem?.shared != nil }
    private var isLoading: Bool { fetching || (html != nil && !webFinished) }

    var body: some View {
        Screen {
            Nav(
                title: { NavTitle(text: title) },
                end: { headerActions }
            )
            Hairline(color: palette.border)

            ZStack(alignment: .bottom) {
                palette.ground.ignoresSafeArea(edges: .bottom)

                if let html {
                    ArtifactWebView(
                        core: core,
                        pageId: id,
                        html: html,
                        lazyAssets: lazyAssets,
                        bottomClearance: composerHeight > 0 ? composerHeight + 12 : 0,
                        onFinish: { webFinished = true },
                        onFail: { message in
                            webFinished = true
                            loadProblem = message
                        }
                    )
                    .ignoresSafeArea(.container, edges: .bottom)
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

                VStack(spacing: 0) {
                    ArtifactComposerBar(core: core, id: id, title: title, item: currentItem, desk: desk)
                }
                .onGeometryChange(for: CGFloat.self) {
                    $0.size.height
                } action: { height in
                    composerHeight = height
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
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
                core: core, id: id, title: title, canAct: canAct, share: currentItem?.shared,
                onShared: { updated in
                    if var meta = currentItem {
                        meta.shared = updated
                        if updated != nil { meta.life = .kept }
                        item = meta
                        store.record(meta)
                    } else {
                        Task { await store.refresh() }
                    }
                },
                onClose: { sharing = false })
        }
        .failureAlert($failure)
        .task(id: html != nil && !webFinished) {
            guard html != nil, !webFinished else { return }
            try? await Task.sleep(for: .milliseconds(2500))
            if !Task.isCancelled { webFinished = true }
        }
        .task(id: "\(id)|\(live.isOpen)") {
            if item == nil { item = store.item(id) }
            if html == nil {
                let cached: CachedArtifactHtml?
                if let memory = store.cachedHtml(id) {
                    cached = memory
                } else {
                    cached = await store.hydrateHtml(id)
                }
                if let cached {
                    html = cached.html
                    lazyAssets = cached.lazyAssets == true
                    if item == nil, let page = cached.page { item = page }
                    if desk == nil, let cachedDesk = cached.desk { desk = cachedDesk }
                    let expected = currentItem?.versions
                    if expected == nil || cached.versions == nil || cached.versions == expected {
                        fetching = false
                        return
                    }
                }
            }
            await fetch(silent: html != nil)
        }
    }

    @ViewBuilder
    private var headerActions: some View {
        Button(action: toggleKeep) {
            IconView(icon: kept ? ArtifactIcons.pinFilled : Icons.timer, size: 17)
                .foregroundStyle(kept ? palette.accent : palette.tertiary)
                .opacity(isShared ? 0.65 : 1)
                .frame(width: 40, height: 44)
                .contentShape(Circle())
        }
        .buttonStyle(PressFade())
        .disabled(!canAct)
        .opacity(canAct ? 1 : 0.4)
        .accessibilityLabel(ArtifactWords.keepAccessibility(currentItem))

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
            let outcome: Result<ArtifactDocument, Error>? = await raceTimeout(for: .seconds(25)) {
                do {
                    return .success(try await ArtifactAPI.read(connection, id: id))
                } catch {
                    return .failure(error)
                }
            }
            guard !Task.isCancelled else { return }
            guard let outcome else {
                fetching = false
                if html == nil { loadProblem = String(localized: "Timed out loading artifact.") }
                return
            }
            let document = try outcome.get()
            desk = document.desk?.isEmpty == false ? document.desk : nil
            if let page = document.page {
                item = page
                store.record(page)
            }
            let isLazy = document.lazyAssets == true
            store.storeHtml(
                id: id,
                doc: CachedArtifactHtml(
                    html: document.html,
                    versions: document.page?.versions ?? currentItem?.versions,
                    page: document.page,
                    lazyAssets: isLazy,
                    desk: desk
                ))
            if html != document.html || lazyAssets != isLazy {
                if !webFinished { webFinished = false }
                lazyAssets = isLazy
                html = document.html
            } else {
                webFinished = true
            }
            fetching = false
        } catch {
            guard !Task.isCancelled else { return }
            fetching = false
            if html == nil { loadProblem = problem(error) }
        }
    }

    private func toggleKeep() {
        guard canAct else { return }
        if isShared {
            Haptics.warning()
            toast.offer(ArtifactWords.keptWhileShared)
            return
        }
        let targetKeep = !kept
        let previous = currentItem
        Haptics.select()
        if var optimistic = previous {
            optimistic.life = targetKeep ? .kept : .withCall
            item = optimistic
        }
        toast.offer(targetKeep ? String(localized: "Kept") : String(localized: "Will expire"))
        Task {
            do {
                try await store.keep(id, keep: targetKeep)
                if let refreshed = store.item(id) { item = refreshed }
            } catch {
                item = previous
                Haptics.failure()
                failure = Failure(
                    targetKeep ? String(localized: "Could not keep artifact") : String(localized: "Could not let go"),
                    error)
            }
        }
    }
}
