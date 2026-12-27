import Observation
import SwiftUI

/// Quick dictation, from the press that asks for it until its words are in a Chief's composer. `VoiceStore` listens;
/// this picks the project and carries the words there.
@MainActor
@Observable
final class QuickDictation {
    static let shared = QuickDictation()

    enum Stage: Equatable {
        case finding
        /// Nowhere to dictate to, and why.
        case nowhere(String)
        /// A composer's recording still waits for its host; starting now would lose it.
        case blocked
        case speaking
        case landing(text: String)
        /// Heard, but its chat was not opened: what went wrong, or nil when the person stopped waiting.
        case held(text: String, problem: String?)
        /// The app left the screen while it listened.
        case stopped
    }

    private(set) var shown = false
    private(set) var stage = Stage.finding
    private(set) var target: ResolvedDictationTarget?

    @ObservationIgnored private var request: DictateRequest?
    @ObservationIgnored private var work: Task<Void, Never>?
    @ObservationIgnored private var watches: [HostWatch] = []

    private static let hostWait: TimeInterval = 1
    private static let anyWait: TimeInterval = 10

    private var voice: VoiceStore { VoiceStore.shared }

    /// Closing the sheet now would lose words.
    var holdsWords: Bool {
        switch stage {
        case .speaking: voice.dictation.isActive || voice.dictation.retryPending != nil
        case .landing, .held: true
        case .finding, .nowhere, .blocked, .stopped: false
        }
    }

    func open(_ request: DictateRequest) {
        Covers.dismiss()
        if shown, holdsWords {
            if request.project != nil || request.core != nil,
                let next = DictationPlumbing.resolveTarget(request: request), next.source == .explicit
            {
                choose(next)
            }
            return
        }
        Keyboard.dismiss()
        self.request = request
        shown = true
        watchHosts()
        find()
    }

    /// Looks for the project again, or listens again to the one already found.
    func restart() {
        voice.dismissDictationError()
        if target == nil { find() } else { listen() }
    }

    func choose(_ next: ResolvedDictationTarget) {
        target = next
        if stage == .speaking { voice.retargetQuickDictation(to: next.toDictationTarget()) }
    }

    func retry() { voice.retryPendingDictation() }

    func land() {
        if case .held(let text, _) = stage { land(text) }
    }

    /// Stops waiting for the chat; what was said stays in the sheet.
    func keepWords() {
        guard case .landing(let text) = stage else { return }
        work?.cancel()
        stage = .held(text: text, problem: nil)
    }

    /// Throws away whatever is held and closes.
    func close() {
        shown = false
        work?.cancel()
        work = nil
        for watch in watches { watch.cancel() }
        watches = []
        guard stage == .speaking else { return }
        if voice.dictation.target?.isQuick == true {
            voice.cancelDictation()
        } else {
            voice.nextDictation = nil
        }
    }

    func discardOtherAndListen() {
        voice.discardPendingDictation()
        listen()
    }

    func follow(_ phase: VoiceDictationState.Phase) {
        guard shown, stage == .speaking else { return }
        switch phase {
        case .idle: stage = .stopped
        case .retryPending(let pending) where !pending.target.isQuick:
            voice.nextDictation = nil
            stage = .blocked
        case .recording, .polishing, .retryPending, .error: break
        }
    }

    // MARK: - Finding the project

    private func watchHosts() {
        guard watches.isEmpty else { return }
        watches = Hub.shared.devices.filter { $0.access == .full }.map { Hub.shared.watch($0.core) }
    }

    private func find() {
        target = nil
        stage = .finding
        work?.cancel()
        let began = Date()
        work = Task { [weak self] in
            while let self, !Task.isCancelled {
                let waited = Date().timeIntervalSince(began)
                if let found = found(waited: waited) {
                    target = found
                    listen()
                    return
                }
                if !Hub.shared.devices.contains(where: { $0.access == .full }) {
                    stage = .nowhere(String(localized: "Pair a host with full access to dictate to its projects."))
                    return
                }
                if waited > Self.anyWait {
                    stage = .nowhere(String(localized: "None of your hosts could be reached to find a project."))
                    return
                }
                try? await Task.sleep(for: .milliseconds(60))
            }
        }
    }

    /// The wanted project, or after a moment any, since its host may only be slow to answer.
    private func found(waited: TimeInterval) -> ResolvedDictationTarget? {
        let pinned = DictationTargetPrefs.pinnedProject()
        let wanted = request?.core ?? pinned?.core ?? ShareExtension.currentLastOpenProject()?.core
        let best = DictationPlumbing.resolveTarget(request: request)
        guard let wanted, let device = Hub.shared.device(wanted), device.access == .full,
            Hub.shared.live(wanted).view == nil
        else { return best }
        if best?.core == wanted || best?.source == .explicit { return best }
        guard waited > Self.hostWait else { return nil }
        guard let pinned, pinned.core == wanted, request?.project == nil else { return best }
        return ResolvedDictationTarget(
            core: pinned.core, hostName: device.displayName, projectId: pinned.projectId,
            projectName: pinned.projectName ?? pinned.projectId, chiefAgentId: nil, spaceId: nil, isSpaceHome: false,
            source: .pinnedDefault)
    }

    // MARK: - Listening and landing

    private func listen() {
        guard let target else { return }
        if let pending = voice.dictation.retryPending, !pending.target.isQuick {
            stage = .blocked
            return
        }
        stage = .speaking
        #if DEBUG
            if VoiceStore.showcaseMode == "quick-landed" { return land(VoiceStore.showcaseWords) }
            if voice.stageShowcaseQuickDictation(target.toDictationTarget()) { return }
        #endif
        voice.startQuickDictation(target.toDictationTarget()) { [weak self] text in self?.land(text) }
    }

    private func land(_ text: String) {
        guard shown, let target else { return }
        stage = .landing(text: text)
        work?.cancel()
        work = Task { [weak self] in
            do {
                let now =
                    DictationPlumbing.projects().first { $0.core == target.core && $0.projectId == target.projectId }?
                    .resolved(as: target.source) ?? target
                let agent = try await DictationPlumbing.ensureChiefAgentId(for: now)
                guard let self, shown, !Task.isCancelled else { return }
                close()
                Router.shared.handoffDictationDraft(
                    core: now.core, agentId: agent, project: now.projectId, text: text)
            } catch {
                guard let self, shown, !Task.isCancelled else { return }
                stage = .held(text: text, problem: Sikemux.problem(error))
            }
        }
    }
}

extension View {
    /// Opens the quick-dictation sheet over the app whenever one is asked for and the app is unlocked.
    func quickDictation(signedIn: Bool, ready: Bool, settled: Bool) -> some View {
        modifier(QuickDictationHost(signedIn: signedIn, ready: ready, settled: settled))
    }
}

private struct QuickDictationHost: ViewModifier {
    let signedIn: Bool
    let ready: Bool
    let settled: Bool
    private let quick = QuickDictation.shared
    private let router = Router.shared

    func body(content: Content) -> some View {
        content
            .overlay {
                Color.clear
                    .allowsHitTesting(false)
                    .sheet(
                        shown: Binding(get: { quick.shown && ready }, set: { if !$0 { quick.close() } }),
                        held: quick.holdsWords
                    ) {
                        QuickDictateSheet()
                    }
                    .environment(\.palette, look)
            }
            .onChange(of: wanted, initial: true) {
                guard wanted != nil, let request = router.consumeDictateRequest() else { return }
                if ready { quick.open(request) }
            }
            .onChange(of: VoiceStore.shared.dictation.phase) { _, phase in quick.follow(phase) }
    }

    /// The request to act on now; one made while signed out is dropped rather than kept for after the sign-in.
    private var wanted: UUID? {
        ready || (settled && !signedIn) ? router.pendingDictateRequest?.requestId : nil
    }

    private var look: Palette {
        guard let core = quick.target?.core else { return .standard }
        return HostLook.palette(Hub.shared.live(core), Hub.shared.device(core))
    }
}
