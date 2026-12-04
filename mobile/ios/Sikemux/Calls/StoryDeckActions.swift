import Foundation
import Observation

private struct PendingUndoCommit {
    let id: String
    let core: String
    let call: PersonCall
    let params: AnswerCallParams
    let attachments: [Attachment]
    let overlay: HostOverlayHandle
    let task: Task<Void, Never>
}

@MainActor @Observable
final class StoryDeckSession {
    static let shared = StoryDeckSession()

    private(set) var recent: [DeckDecisionRecord] = []
    @ObservationIgnored private var pending: [String: PendingUndoCommit] = [:]

    func commitWithUndo(
        core: String,
        call: PersonCall,
        params: AnswerCallParams,
        summary: String,
        attachments: [Attachment] = []
    ) {
        guard Hub.shared.live(core).connection != nil else {
            Haptics.failure()
            AwayNote.shown.offer(AwayNote(text: CallWords.notConnected))
            return
        }
        cancelPending(callId: call.id, rollback: true)
        let overlay = Hub.shared.applyOverlay(core: core) { view in
            Self.markAnswered(view, call)
        }
        let recordId = "\(call.id):\(Int(Date().timeIntervalSince1970 * 1000))"
        record(
            DeckDecisionRecord(
                id: recordId,
                core: core,
                call: call,
                summary: summary,
                snoozed: false,
                undoable: true
            )
        )
        if params.option == CallWords.notDoingId { Haptics.failure() } else { Haptics.success() }
        AwayNote.shown.offer(
            AwayNote(text: summary) { [weak self] in
                self?.undoPending(callId: call.id, recordId: recordId)
            }
        )
        let task = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(StoryDeckRules.undoWindowMs))
            guard !Task.isCancelled else { return }
            await self?.finalizePending(callId: call.id, recordId: recordId)
        }
        pending[call.id] = PendingUndoCommit(
            id: recordId,
            core: core,
            call: call,
            params: params,
            attachments: attachments,
            overlay: overlay,
            task: task
        )
    }

    func undoPending(callId: String, recordId: String? = nil) {
        guard cancelPending(callId: callId, rollback: true) else { return }
        Haptics.tap()
        recent.removeAll { $0.call.id == callId && (recordId == nil || $0.id == recordId) }
    }

    func flushPending() {
        let entries = Array(pending.values)
        for entry in entries {
            entry.task.cancel()
            Task { [weak self] in
                await self?.finalizePending(callId: entry.call.id, recordId: entry.id)
            }
        }
    }

    func recordImmediate(core: String, call: PersonCall, summary: String, snoozed: Bool = false) {
        record(
            DeckDecisionRecord(
                id: "\(call.id):\(Int(Date().timeIntervalSince1970 * 1000))",
                core: core,
                call: call,
                summary: summary,
                snoozed: snoozed,
                undoable: false
            )
        )
    }

    func sendNoteWithoutApproving(
        core: String,
        call: PersonCall,
        text: String,
        attachments: [Attachment],
        onDone: @escaping () -> Void,
        onError: @escaping (String) -> Void
    ) {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty || !attachments.isEmpty else { return }
        guard let connection = Hub.shared.live(core).connection else {
            onError(CallWords.notConnected)
            Haptics.failure()
            return
        }
        let targetAgent = targetAgentId(core: core, call: call)
        let draft = HostCalls.of(core).draft(call)
        draft.sending = true
        Task {
            var paths: [String] = []
            if !attachments.isEmpty {
                let uploaded = await Uploads.send(
                    to: connection,
                    agentId: targetAgent,
                    attachments: attachments,
                    onUpdate: { _ in }
                )
                guard let sentPaths = uploaded.paths else {
                    draft.sending = false
                    Haptics.failure()
                    onError(uploaded.problem ?? String(localized: "Could not upload files."))
                    return
                }
                paths = sentPaths
            }
            let title = String(CallWords.title(call).prefix(200))
            let context = ChatContext(
                uri: "sikemux://call/\(call.id)",
                title: title,
                text: "\(title)\nOn your call \(call.id) \"\(title)\", which stays open."
            )
            do {
                _ = try await connection.call(
                    PhoneCall.PromptChat.self,
                    PromptChatParams(
                        agentId: targetAgent,
                        text: trimmed,
                        paths: paths.isEmpty ? nil : paths,
                        context: [context]
                    )
                )
                draft.sending = false
                let handle = call.asker.name.replacingOccurrences(of: "@", with: "")
                AwayNote.shown.offer(AwayNote(text: String(localized: "Sent to @\(handle), ask stays open")))
                Haptics.success()
                onDone()
            } catch {
                draft.sending = false
                Haptics.failure()
                onError(problem(error))
            }
        }
    }

    func selectFromArtifact(core: String, callId: String, optionId: String) {
        guard let view = Hub.shared.live(core).view,
            let call = (view.calls ?? []).first(where: { $0.id == callId })
        else { return }
        let draft = HostCalls.of(core).draft(call)
        draft.chosen = [optionId]
        draft.explicitChosen = [optionId]
    }

    func nextDeckAtMs(core: String?) -> Int? {
        if let core {
            return Hub.shared.live(core).view?.attention?.nextDeckAt
        }
        return Hub.shared.devices
            .compactMap { Hub.shared.live($0.core).view?.attention?.nextDeckAt }
            .min()
    }

    private func finalizePending(callId: String, recordId: String) async {
        guard let entry = pending.removeValue(forKey: callId) else { return }
        markNotUndoable(recordId)
        guard let connection = Hub.shared.live(entry.core).connection else {
            entry.overlay.rollback()
            AwayNote.shown.offer(AwayNote(text: CallWords.notConnected))
            Haptics.failure()
            return
        }
        let files = entry.call.secret == true ? [] : entry.attachments
        var finalParams = entry.params
        if !files.isEmpty {
            let uploaded = await Uploads.send(
                to: connection,
                agentId: targetAgentId(core: entry.core, call: entry.call),
                attachments: files,
                onUpdate: { _ in }
            )
            guard let paths = uploaded.paths else {
                entry.overlay.rollback()
                AwayNote.shown.offer(AwayNote(text: uploaded.problem ?? String(localized: "Could not upload files.")))
                Haptics.failure()
                return
            }
            if !paths.isEmpty { finalParams.paths = paths }
        }
        do {
            _ = try await connection.call(PhoneCall.AnswerCall.self, finalParams)
            entry.overlay.settle()
        } catch {
            entry.overlay.rollback()
            AwayNote.shown.offer(AwayNote(text: problem(error)))
            Haptics.failure()
        }
    }

    @discardableResult
    private func cancelPending(callId: String, rollback: Bool) -> Bool {
        guard let existing = pending.removeValue(forKey: callId) else { return false }
        existing.task.cancel()
        if rollback { existing.overlay.rollback() }
        return true
    }

    private func record(_ item: DeckDecisionRecord) {
        recent = Array(([item] + recent).prefix(12))
    }

    private func markNotUndoable(_ recordId: String) {
        for index in recent.indices where recent[index].id == recordId {
            recent[index].undoable = false
        }
    }

    private func targetAgentId(core: String, call: PersonCall) -> String {
        let openIds = Set((Hub.shared.live(core).view?.chats ?? []).map(\.agentId))
        return openIds.contains(call.asker.agentId) ? call.asker.agentId : CallWords.desk(call)
    }

    private static func markAnswered(_ view: DeviceView, _ call: PersonCall) -> DeviceView {
        var next = view
        guard var calls = next.calls,
            let index = calls.firstIndex(where: { $0.id == call.id && $0.state == .open })
        else { return view }
        calls[index].state = .answered
        next.calls = calls
        if let projIndex = next.workspace.projects.firstIndex(where: {
            $0.path == call.project && ($0.calls ?? 0) > 0
        }) {
            next.workspace.projects[projIndex].calls = (next.workspace.projects[projIndex].calls ?? 1) - 1
        }
        return next
    }
}
