import Foundation
import QuartzCore
import SikemuxCore

/// The chat as the host folds it, and where its changes got to.
@MainActor
final class Feed {
    enum Earlier { case idle, loading, failed }

    enum Opened: Sendable {
        case live(ChatRows, ChatMark, Int)
        case resumed(UInt64, [ChatChange], ChatRows, Touched, ChatMark, Int)
        case missing
    }

    /// Turns of earlier rows asked for at a time.
    private static let pageTurns: UInt32 = 20
    /// Finished calls whose change and output are kept once read, so a row opened again shows them at once.
    private static let keptDetails = 40

    var chat = ChatRows.empty
    /// Monotonic counter bumped on every mutation to `chat`, for O(1) staleness checks off-main.
    private(set) var revision: UInt64 = 0
    /// The last change the chat holds; a reconnect asks only for what comes after it.
    var mark: ChatMark?
    var earlier = Earlier.idle
    /// What changed since the transcript last drew.
    var touched = Touched()

    /// The chat changed from `before`.
    var applied: (ChatRows) -> Void = { _ in }
    var emit: () -> Void = {}
    /// Some changes never arrived or could not be read; `true` asks for a full snapshot instead of resuming.
    var fellBehind: (Bool) -> Void = { _ in }

    /// Characters in the newest row past which laying it out every frame costs a frame, so changes are drawn every
    /// other frame instead.
    private static let longRow = 4000

    private func drawingIsLong() -> Bool {
        guard let last = chat.messages.last else { return false }
        var length = 0
        for part in last.parts {
            if case .text(let text) = part { length += text.text.utf16.count }
            if length > Self.longRow { return true }
        }
        return false
    }

    /// The last change taken, applied or not yet.
    private var taken: UInt64?
    private var pending: [ChatChange] = []
    private var frame: FrameOnce?
    private var paging: Task<Bool, Never>?
    /// Counts cuts, so a page that comes back after the chat was taken up again is dropped.
    private var generation = 0
    private var details: [String: Task<ToolDetail, Error>] = [:]
    private var detailOrder: [String] = []
    private var keptRevision: UInt64?
    private let store: KeptChat

    init(store: KeptChat) {
        self.store = store
    }

    var hasKeptFile: Bool { store.exists }

    /// Draws the chat as this phone last kept it; the first attach asks only for what came after.
    func restore() async -> Bool {
        guard let kept = await store.load(), mark == nil else { return false }
        chat = kept.chat
        revision += 1
        keptRevision = revision
        mark = ChatMark(feed: kept.feed, seq: kept.seq)
        taken = kept.seq
        touched.all = true
        return true
    }

    /// Writes the chat down as drawn, unless it has not changed since it last was.
    func keep() {
        guard let mark, revision != keptRevision else { return }
        keptRevision = revision
        store.save(KeptChat.Kept(chat: chat, feed: mark.feed, seq: mark.seq))
    }

    /// Forgets where the chat got to, so the next attach reads it whole.
    func forget() {
        mark = nil
        taken = nil
    }

    /// Lets go of what the last attach had under way.
    func cut() {
        generation += 1
        if earlier == .loading { earlier = .idle }
        paging = nil
    }

    func apply(_ change: (inout ChatRows, inout Touched) -> Void) {
        let before = chat
        change(&chat, &touched)
        revision += 1
        applied(before)
    }

    /// Reads what the attach answered off the main thread; a long chat's view is megabytes of JSON.
    nonisolated static func decode(_ attachment: ChatAttachment, onto base: ChatRows, revision: UInt64) async throws
        -> Opened
    {
        try await Task.detached(priority: .userInitiated) {
            switch attachment {
            case .live(let json, let mark):
                let view = try JSONDecoder().decode(ChatView.self, from: Data(json.utf8))
                return .live(ChatRows(view: view), mark, json.utf8.count)
            case .resumed(let json, let mark):
                let changes = try JSONDecoder().decode([ChatChange].self, from: Data(json.utf8))
                var (next, delta) = (base, Touched())
                next.apply(changes, touched: &delta)
                return .resumed(revision, changes, next, delta, mark, json.utf8.count)
            case .missing:
                return .missing
            }
        }.value
    }

    /// Starts again from the host's whole view, as of `mark`.
    func open(at view: ChatView, _ mark: ChatMark) {
        open(rows: ChatRows(view: view), mark)
    }

    func open(rows: ChatRows, _ mark: ChatMark) {
        pending = []
        apply { chat, touched in
            chat = rows
            touched.all = true
            touched.head = true
        }
        attached(at: mark)
    }

    /// Catches up with what the host sent since the mark this phone held, up to `mark`.
    func resume(at changes: [ChatChange], _ mark: ChatMark) {
        apply { chat, touched in chat.apply(changes, touched: &touched) }
        attached(at: mark)
    }

    func applyResumed(rows: ChatRows, touched delta: Touched, _ mark: ChatMark) {
        apply { chat, touched in
            chat = rows
            touched.formUnion(delta)
        }
        attached(at: mark)
    }

    private func attached(at mark: ChatMark) {
        self.mark = mark
        taken = mark.seq
    }

    func take(_ deliveries: [ChatDelivery]) {
        for delivery in deliveries {
            if let taken, delivery.seq <= taken { continue }
            if delivery.decodeFailed {
                fellBehind(true)
                return
            }
            let changes: [ChatChange]
            if let predecoded = delivery.changes {
                changes = predecoded
            } else {
                do {
                    changes = try JSONDecoder().decode([ChatChange].self, from: Data(delivery.changesJson.utf8))
                } catch {
                    print("sikemux: could not read a chat change: \(error)")
                    fellBehind(true)
                    return
                }
            }
            if let taken, delivery.seq != taken + 1, !Self.follows(changes, taken) {
                fellBehind(false)
                return
            }
            pending.append(contentsOf: changes)
            taken = delivery.seq
        }
        // A stream of tokens is drawn at most once a frame, not once a change.
        if frame == nil { frame = FrameOnce(skipping: drawingIsLong() ? 1 : 0) { [weak self] in self?.applyPending() } }
    }

    /// Whether a delivery that catches this phone up after it fell behind starts from `taken`.
    private static func follows(_ changes: [ChatChange], _ taken: UInt64) -> Bool {
        if case .head(let head) = changes.first, let follows = head.follows { return UInt64(follows) == taken }
        return false
    }

    /// Applies what was taken, and only then moves the mark past it.
    func applyPending() {
        frame?.cancel()
        frame = nil
        let advanced = mark != nil && taken != nil && taken != mark?.seq
        guard !pending.isEmpty || advanced else { return }
        let batch = pending
        pending = []
        if !batch.isEmpty { apply { chat, touched in chat.apply(batch, touched: &touched) } }
        if let taken, mark != nil { mark?.seq = taken }
        emit()
    }

    /// Answers whether earlier rows came; a fetch already under way is waited on rather than asked again.
    func pageBack(_ connection: Connection?, _ agentId: String) async -> Bool {
        if let paging { return await paging.value }
        guard let before = chat.olderBefore, let feed = mark?.feed, let connection else { return false }
        earlier = .loading
        emit()
        let generation = generation
        let paging = Task { @MainActor [weak self] () -> Bool in
            do {
                let json = try await connection.chatHistory(
                    agentId: agentId, feed: feed, before: UInt64(before), turns: Self.pageTurns)
                let page = try await Task.detached { try JSONDecoder().decode(ChatPage.self, from: Data(json.utf8)) }
                    .value
                guard let self, generation == self.generation else { return false }
                var sanitized = page
                sanitized.olderBefore = page.olderBefore.flatMap { $0 < before ? $0 : nil }
                let beforeCount = chat.messages.count
                chat.addPage(sanitized)
                revision += 1
                touched.all = true
                earlier = .idle
                return chat.messages.count > beforeCount || sanitized.olderBefore != nil
            } catch {
                guard let self, generation == self.generation else { return false }
                if case MobileError.Refused = error {
                    chat.olderBefore = nil
                    earlier = .idle
                } else {
                    earlier = .failed
                }
                return false
            }
        }
        self.paging = paging
        let came = await paging.value
        if self.paging == paging { self.paging = nil }
        emit()
        return came
    }

    /// A call's whole change and what it printed, which rows carry only counts of. `done` calls are read once.
    func toolDetail(_ connection: Connection?, _ agentId: String, _ toolCallId: String, done: Bool) async throws
        -> ToolDetail
    {
        if let kept = details[toolCallId] { return try await kept.value }
        let reading = Task { @MainActor () throws -> ToolDetail in
            guard let connection, connection.isOpen() else { throw ChatProblem.notConnected }
            return try await connection.call(
                PhoneCall.ChatToolDetail.self, ToolDetailParams(agentId: agentId, toolCallId: toolCallId))
        }
        guard done else { return try await reading.value }
        details[toolCallId] = reading
        detailOrder.append(toolCallId)
        if detailOrder.count > Self.keptDetails { details[detailOrder.removeFirst()] = nil }
        do {
            return try await reading.value
        } catch {
            details[toolCallId] = nil
            throw error
        }
    }
}

extension ChatDelivery {
    static func decoded(agentId: String, seq: UInt64, json: String, with decoder: JSONDecoder) -> ChatDelivery {
        let parsed = try? decoder.decode([ChatChange].self, from: Data(json.utf8))
        return ChatDelivery(
            agentId: agentId, seq: seq, changesJson: json, changes: parsed, decodeFailed: parsed == nil)
    }
}

/// Runs once, just before a coming frame is drawn.
@MainActor
final class FrameOnce {
    private nonisolated(unsafe) var link: CADisplayLink?
    private let run: () -> Void
    /// Frames to let pass first.
    private var skipping: Int

    init(skipping: Int = 0, _ run: @escaping () -> Void) {
        self.run = run
        self.skipping = skipping
        let link = CADisplayLink(target: Target(self), selector: #selector(Target.fire))
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    deinit {
        link?.invalidate()
    }

    func cancel() {
        link?.invalidate()
        link = nil
    }

    fileprivate func fire() {
        guard link != nil else { return }
        if skipping > 0 {
            skipping -= 1
            return
        }
        cancel()
        run()
    }

    @MainActor private final class Target: NSObject {
        weak var owner: FrameOnce?
        init(_ owner: FrameOnce) { self.owner = owner }
        @objc func fire() { owner?.fire() }
    }
}
