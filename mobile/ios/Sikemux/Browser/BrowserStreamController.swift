import Foundation
import Observation
import UIKit

@MainActor @Observable
final class BrowserStreamController {
    private(set) var state: BrowserStreamState = .idle

    let core: String
    let tabId: String?
    let agentId: String?
    let tier: BrowserStreamTier

    @ObservationIgnored private var transport: (any BrowserFrameTransport)?
    @ObservationIgnored private var streamId: String?
    @ObservationIgnored private var loopTask: Task<Void, Never>?

    init(core: String, tabId: String?, agentId: String?, tier: BrowserStreamTier) {
        self.core = core
        self.tabId = tabId
        self.agentId = agentId
        self.tier = tier
    }

    func start() {
        guard loopTask == nil else { return }
        guard let connection = Hub.shared.live(core).connection else {
            state = .unavailable(reason: CallWords.notConnected, olderCore: false)
            return
        }
        let chosen = Phase1JpegStreamTransport(connection: connection)
        transport = chosen
        state = .connecting
        loopTask = Task { [weak self] in
            await self?.runLoop(transport: chosen)
        }
    }

    func sendInput(_ event: BrowserStreamInput) {
        guard let activeId = streamId, let activeTransport = transport else { return }
        if case .live(let frame, _) = state {
            state = .live(frame: frame, inputPending: true)
        }
        Task { [weak self] in
            do {
                let result = try await activeTransport.sendInput(streamId: activeId, event: event)
                guard let self, case .live(var frame, _) = self.state else { return }
                frame.url = result.url
                frame.title = result.title
                frame.loading = result.loading
                frame.canGoBack = result.canGoBack
                frame.canGoForward = result.canGoForward
                self.state = .live(frame: frame, inputPending: false)
            } catch {
                guard let self, case .live(let frame, _) = self.state else { return }
                self.state = .live(frame: frame, inputPending: false)
            }
        }
    }

    func stop(notifyHandback: Bool = false) {
        loopTask?.cancel()
        loopTask = nil
        let activeId = streamId
        let activeTransport = transport
        streamId = nil
        transport = nil
        if let activeId, let activeTransport {
            Task { await activeTransport.stop(streamId: activeId) }
        }
        if notifyHandback, let tabId, !tabId.isEmpty, let agentId, !agentId.isEmpty,
            let connection = Hub.shared.live(core).connection
        {
            Task {
                _ = try? await connection.call(
                    PhoneCall.TakeoverTabClosed.self,
                    TakeoverTabClosedParams(agentId: agentId, tabId: tabId)
                )
            }
        }
    }

    private func runLoop(transport: any BrowserFrameTransport) async {
        var failures = 0
        do {
            let initial = try await transport.start(tabId: tabId, agentId: agentId, tier: tier)
            guard !Task.isCancelled else {
                await transport.stop(streamId: initial.streamId)
                return
            }
            streamId = initial.streamId
            state = .live(frame: initial, inputPending: false)
            var lastSeq = initial.seq
            var lastImage = initial.image
            while !Task.isCancelled {
                do {
                    let next = try await transport.nextFrame(
                        streamId: initial.streamId,
                        afterSeq: lastSeq,
                        tier: tier
                    )
                    failures = 0
                    lastSeq = next.seq
                    let mergedImage = next.image ?? lastImage
                    if next.image != nil { lastImage = next.image }
                    let merged = BrowserFrameData(
                        streamId: next.streamId,
                        tabId: next.tabId,
                        agentId: next.agentId,
                        seq: next.seq,
                        changed: next.changed,
                        viewportWidth: next.viewportWidth,
                        viewportHeight: next.viewportHeight,
                        url: next.url,
                        title: next.title,
                        loading: next.loading,
                        canGoBack: next.canGoBack,
                        canGoForward: next.canGoForward,
                        image: mergedImage
                    )
                    let pending: Bool
                    if case .live(_, let currentPending) = state { pending = currentPending } else { pending = false }
                    state = .live(frame: merged, inputPending: pending)
                } catch {
                    if Task.isCancelled { break }
                    if isUnsupportedHostCall(error) {
                        state = .unavailable(
                            reason: String(localized: "Update Sikemux on this host for live browser streaming."),
                            olderCore: true
                        )
                        break
                    }
                    failures += 1
                    if failures >= 4 {
                        state = .unavailable(reason: problem(error), olderCore: false)
                        break
                    }
                    try? await Task.sleep(for: .milliseconds(450))
                }
            }
        } catch {
            if !Task.isCancelled {
                let older = isUnsupportedHostCall(error)
                let reason =
                    older
                    ? String(localized: "Update Sikemux on this host for live browser streaming.")
                    : problem(error)
                state = .unavailable(reason: reason, olderCore: older)
            }
        }
        if let activeId = streamId {
            streamId = nil
            await transport.stop(streamId: activeId)
        }
    }
}
