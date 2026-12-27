import Foundation
import Observation

extension PersonCall {
    func isWaiting(at now: Date = Date()) -> Bool {
        let nowMs = Int(now.timeIntervalSince1970 * 1000)
        return state == .open && forwarded == nil && (snoozedUntil == nil || (snoozedUntil ?? 0) <= nowMs)
    }

    func isSnoozed(at now: Date = Date()) -> Bool {
        let nowMs = Int(now.timeIntervalSince1970 * 1000)
        return state == .open && forwarded == nil && (snoozedUntil ?? 0) > nowMs
    }

    func shownInChat(_ agentId: String) -> Bool {
        if let desks = shownIn, !desks.isEmpty { return desks.contains(agentId) }
        return asker.agentId == agentId
    }

    /// Open and waiting on the person now, not snoozed out of the asks.
    var waiting: Bool { isWaiting() }
    /// Open but snoozed out of the asks until a time.
    var snoozed: Bool { isSnoozed() }
}

/// What the person has done on a call's card while it waits: the options chosen, the note or their own words, and
/// whether what runs shows.
@MainActor @Observable
final class CallDraft {
    /// The options chosen; until the person touches the rows, the asker's pick.
    var chosen: [String]?
    var explicitChosen: [String] = []
    /// The note or own words, with their files.
    let composer = ComposerDraft.ephemeral()
    var typed: String {
        get { composer.text }
        set { composer.write(newValue) }
    }
    var attachments: [Attachment] {
        get { composer.attachments }
        set { composer.attachments = newValue }
    }
    var runsOpen = false
    var sending = false

    func chosen(in call: PersonCall) -> [String] {
        chosen ?? (call.pick.map { [$0] } ?? [])
    }

    /// Chooses an option, or clears the one chosen.
    func choose(_ option: String, in call: PersonCall) {
        let now = chosen(in: call)
        let next: [String]
        if call.multi == true {
            next = now.contains(option) ? now.filter { $0 != option } : now + [option]
        } else {
            next = now == [option] ? [] : [option]
        }
        chosen = next
        explicitChosen = next
    }

    func chooseExplicit(_ option: String, in call: PersonCall) {
        let next: [String]
        if call.multi == true {
            next = explicitChosen.contains(option) ? explicitChosen.filter { $0 != option } : explicitChosen + [option]
        } else {
            next = explicitChosen == [option] ? [] : [option]
        }
        chosen = next
        explicitChosen = next
    }

    func clearExplicit() {
        chosen = []
        explicitChosen = []
    }

    /// What answers the call as the card stands: the options chosen with the note, or the person's own words alone.
    func answer(_ call: PersonCall, paths: [String] = []) -> AnswerCallParams? {
        let words = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        let text = words.isEmpty ? nil : words
        let attached = paths.isEmpty ? nil : paths
        let now = chosen(in: call)
        if now.isEmpty {
            return text.map { AnswerCallParams(id: call.id, words: $0, paths: attached) }
        }
        if call.multi == true {
            return AnswerCallParams(id: call.id, options: now, note: text, paths: attached)
        }
        return AnswerCallParams(id: call.id, option: now.first, note: text, paths: attached)
    }
}

/// The calls one host puts to the person, as its view lists them, with what the person has done on each card, and
/// the calls that reach that host.
@MainActor @Observable
final class HostCalls {
    private static var kept: [String: HostCalls] = [:]

    static func of(_ core: String) -> HostCalls {
        if let found = kept[core] { return found }
        let made = HostCalls(core: core)
        kept[core] = made
        return made
    }

    let core: String
    /// What the person has done on each open card, kept out of observation: each draft is observed on its own.
    @ObservationIgnored private var drafts: [String: CallDraft] = [:]
    /// The calls the core has taken word that this phone drew, which a production call needs before its answer counts.
    private(set) var seen: Set<String> = []
    @ObservationIgnored private var seeing: Set<String> = []
    /// Why an answer from a notification did not go, by call.
    private(set) var failed: [String: String] = [:]

    private init(core: String) {
        self.core = core
    }

    private var view: DeviceView? { Hub.shared.live(core).view }

    /// The calls waiting on the person, newest first, in `project` or in every project.
    func open(in project: ProjectInfo?, now: Date = Date()) -> [PersonCall] {
        (view?.calls ?? [])
            .filter { $0.isWaiting(at: now) && (project == nil || $0.project == project?.path) }
            .sorted { $0.raisedAt > $1.raisedAt }
    }

    /// The calls snoozed out of the asks, soonest back first, in `project` or in every project.
    func snoozed(in project: ProjectInfo?, now: Date = Date()) -> [PersonCall] {
        (view?.calls ?? [])
            .filter { $0.isSnoozed(at: now) && (project == nil || $0.project == project?.path) }
            .sorted { ($0.snoozedUntil ?? 0, -$0.raisedAt) < ($1.snoozedUntil ?? 0, -$1.raisedAt) }
    }

    /// The calls answered or closed lately, newest first, in `project` or in every project.
    func settled(in project: ProjectInfo?) -> [PersonCall] {
        (view?.calls ?? [])
            .filter { $0.state != .open && (project == nil || $0.project == project?.path) }
            .sorted { Self.settledAt($0) > Self.settledAt($1) }
    }

    /// Every open call agent `agentId`'s chat lists, oldest first.
    func queue(for agentId: String, now: Date = Date()) -> [PersonCall] {
        (view?.calls ?? [])
            .filter { $0.isWaiting(at: now) && $0.shownInChat(agentId) }
            .sorted { $0.raisedAt < $1.raisedAt }
    }

    /// Earliest future snooze expiry in milliseconds for agent `agentId`'s chat.
    func nextSnoozeExpiryMs(for agentId: String, now: Date = Date()) -> Int? {
        (view?.calls ?? [])
            .filter { $0.isSnoozed(at: now) && $0.shownInChat(agentId) }
            .compactMap(\.snoozedUntil)
            .min()
    }

    /// What the person has done on `call`'s card. Drafts of calls no longer open go.
    func draft(_ call: PersonCall) -> CallDraft {
        if let held = drafts[call.id] { return held }
        let open = Set((view?.calls ?? []).filter { $0.state == .open }.map(\.id))
        drafts = drafts.filter { open.contains($0.key) }
        let made = CallDraft()
        drafts[call.id] = made
        return made
    }

    private static func settledAt(_ call: PersonCall) -> Int {
        call.outcome?.at ?? call.answer?.at ?? call.raisedAt
    }

    /// Tells the host this phone drew the call, until the core has taken it: a few tries a few seconds apart, and
    /// again when the card sees a new connection.
    func see(_ call: PersonCall) async {
        guard !seen.contains(call.id), !seeing.contains(call.id) else { return }
        seeing.insert(call.id)
        defer { seeing.remove(call.id) }
        for wait in [0, 2, 5, 10] {
            if wait > 0 { try? await Task.sleep(for: .seconds(wait)) }
            guard !Task.isCancelled, let connection = Hub.shared.live(core).connection else { return }
            do {
                _ = try await connection.call(PhoneCall.CallSeen.self, CallParams(id: call.id))
                seen.insert(call.id)
                return
            } catch {
                print("sikemux: the host did not take that this phone drew a call: \(error)")
            }
        }
    }

    /// Answers a call optimistically: marks it answered locally so the screen pops and badges update on tap,
    /// rolling back with the error if the host refuses. The first answer anywhere wins.
    func answer(_ call: PersonCall, _ params: AnswerCallParams, report: @escaping (String) -> Void) {
        let draft = draft(call)
        guard !draft.sending, let connection = Hub.shared.live(core).connection else { return }
        let files = draft.attachments
        let attachAgentId = uploadAgentId(for: call)
        draft.sending = true
        failed[call.id] = nil
        Task {
            var finalParams = params
            if !files.isEmpty {
                let uploaded = await Uploads.send(
                    to: connection,
                    agentId: attachAgentId,
                    attachments: files,
                    onUpdate: { draft.attachments = $0 }
                )
                guard let paths = uploaded.paths else {
                    draft.sending = false
                    Haptics.failure()
                    let message = uploaded.problem ?? String(localized: "Could not send every file to the host")
                    answerFailed(call.id, message)
                    report(message)
                    return
                }
                if !paths.isEmpty { finalParams.paths = paths }
            }
            let overlay = Hub.shared.applyOverlay(core: core) { view in
                var next = view
                guard var calls = next.calls,
                    let index = calls.firstIndex(where: { $0.id == call.id && $0.state == .open })
                else { return view }
                let wasWaiting = calls[index].waiting
                calls[index].state = .answered
                calls[index].snoozedUntil = nil
                next.calls = calls
                if wasWaiting,
                    let projectIndex = next.workspace.projects.firstIndex(where: {
                        $0.path == call.project && ($0.calls ?? 0) > 0
                    })
                {
                    next.workspace.projects[projectIndex].calls =
                        (next.workspace.projects[projectIndex].calls ?? 1) - 1
                }
                return next
            }
            do {
                _ = try await connection.call(PhoneCall.AnswerCall.self, finalParams)
                overlay.settle()
                Haptics.success()
                draft.attachments = []
                drafts[call.id] = nil
            } catch {
                overlay.rollback()
                draft.sending = false
                Haptics.failure()
                let message = problem(error)
                answerFailed(call.id, message)
                report(message)
            }
        }
    }

    private func uploadAgentId(for call: PersonCall) -> String {
        let openIds = Set((view?.chats ?? []).map(\.agentId))
        return openIds.contains(call.asker.agentId) ? call.asker.agentId : CallWords.desk(call)
    }

    /// Snoozes `call` out of the asks until `until`, or brings it back now with none, with a note to take it back.
    func snooze(_ call: PersonCall, until: Int?) {
        guard let connection = Hub.shared.live(core).connection else {
            Haptics.failure()
            return
        }
        Haptics.tap()
        let overlay = Hub.shared.applyOverlay(core: core) { Self.patch($0, call.id, until: until) }
        if let until {
            AwayNote.shown.offer(
                AwayNote(text: String(localized: "Snoozed until \(AwaySheet.clock(Format.date(millis: until)))")) {
                    [weak self] in self?.snooze(call, until: nil)
                })
        }
        Task {
            do {
                _ = try await connection.call(PhoneCall.SnoozeCall.self, SnoozeCallParams(id: call.id, until: until))
                overlay.settle()
            } catch {
                overlay.rollback()
                AwayNote.shown.clear()
                Haptics.failure()
                print("sikemux: could not snooze the ask: \(error)")
            }
        }
    }

    private static func patch(_ view: DeviceView, _ id: String, until: Int?) -> DeviceView {
        var next = view
        guard var calls = next.calls, let index = calls.firstIndex(where: { $0.id == id && $0.state == .open })
        else { return view }
        let was = calls[index].waiting
        calls[index].snoozedUntil = until
        next.calls = calls
        let step = was == calls[index].waiting ? 0 : (was ? -1 : 1)
        let project = calls[index].project
        if step != 0, let projectIndex = next.workspace.projects.firstIndex(where: { $0.path == project }) {
            let count = next.workspace.projects[projectIndex].calls ?? 0
            next.workspace.projects[projectIndex].calls = max(0, count + step)
        }
        return next
    }

    /// An answer from a notification did not go: its card says so, and why, until it is answered.
    func answerFailed(_ callId: String, _ why: String) {
        let live = Hub.shared.live(core)
        if live.connection != nil, let view = live.view {
            let open = Set((view.calls ?? []).filter { $0.state == .open }.map(\.id))
            guard open.contains(callId) else { return }
            failed = failed.filter { open.contains($0.key) }
        }
        failed[callId] = why
    }
}
