import Foundation

/// The words the transcript says times, counts and calls in, as the Mac says them.
enum ChatWords {
    static func duration(ms: Double) -> String {
        let elapsed = max(0, ms)
        // Tool calls are often quicker than a tenth of a second, and rounding those to seconds reported every one of
        // them as the same 0.0s.
        if elapsed < 1000 { return String(localized: "\(Int(elapsed.rounded()))ms") }
        return Self.elapsed(seconds: Int((elapsed / 1000).rounded()))
    }

    static func elapsed(seconds: Int) -> String {
        if seconds < 60 { return String(localized: "\(seconds)s") }
        if seconds < 3600 { return String(localized: "\(seconds / 60)m \(String(format: "%02d", seconds % 60))s") }
        return String(localized: "\(seconds / 3600)h \(String(format: "%02d", (seconds / 60) % 60))m")
    }

    static func calls(_ count: Int) -> String {
        count == 1 ? String(localized: "1 tool call") : String(localized: "\(count) tool calls")
    }

    static func callCount(_ count: Int) -> String {
        count == 1 ? String(localized: "1 call") : String(localized: "\(count) calls")
    }

    /// How a settled turn's line begins: whether it worked, only thought or was stopped, and after how long once
    /// that is a second or more.
    static func settled(_ took: Int?, thought: Bool = false, stopped: Bool = false) -> String {
        guard let took, took >= 1000 else {
            return stopped
                ? String(localized: "Stopped") : thought ? String(localized: "Thought") : String(localized: "Worked")
        }
        let spent = duration(ms: Double(took))
        if stopped { return String(localized: "Stopped after \(spent)") }
        return thought ? String(localized: "Thought for \(spent)") : String(localized: "Worked for \(spent)")
    }

    /// What folded work did, at most `phrases` kinds of it by name and the rest as a count, or only how many calls it
    /// made where none has a name.
    static func did(_ did: [WorkDid], calls count: Int, phrases: Int, rest: Bool) -> String? {
        let named = did.filter { $0.kind != .other && $0.count > 0 }
        guard !named.isEmpty else { return count > 0 ? calls(count) : nil }
        var said = named.prefix(phrases).map { phrase($0) }
        let more = did.reduce(0) { $0 + $1.count } - named.prefix(phrases).reduce(0) { $0 + $1.count }
        if rest, more > 0 { said.append(String(localized: "\(more) more")) }
        return said.joined(separator: ", ")
    }

    private static func phrase(_ did: WorkDid) -> String {
        let one = did.count == 1
        let count = did.count
        return switch did.kind {
        case .edited: one ? String(localized: "edited 1 file") : String(localized: "edited \(count) files")
        case .ran: one ? String(localized: "ran 1 command") : String(localized: "ran \(count) commands")
        case .read: one ? String(localized: "read 1 file") : String(localized: "read \(count) files")
        case .searched: one ? String(localized: "1 search") : String(localized: "\(count) searches")
        case .browsed: one ? String(localized: "1 browser step") : String(localized: "\(count) browser steps")
        case .fetched: one ? String(localized: "fetched 1 page") : String(localized: "fetched \(count) pages")
        case .messaged: one ? String(localized: "sent 1 message") : String(localized: "sent \(count) messages")
        case .other: calls(count)
        }
    }

    /// How many times a quiet stretch woke; `short` is for a line with no room to say they were in the background.
    static func wakes(_ count: Int, short: Bool = false) -> String {
        if short { return count == 1 ? String(localized: "1 wake") : String(localized: "\(count) wakes") }
        return count == 1 ? String(localized: "1 background wake") : String(localized: "\(count) background wakes")
    }

    static func messages(_ count: Int) -> String {
        count == 1 ? String(localized: "1 message") : String(localized: "\(count) messages")
    }

    /// How a subagent stands, in a word.
    static func subagent(_ state: SubagentState) -> String {
        switch state {
        case .running: String(localized: "working")
        case .completed: String(localized: "done")
        case .failed: String(localized: "failed")
        case .cancelled: String(localized: "stopped")
        case .disconnected: String(localized: "lost")
        default: ""
        }
    }

    static func rate(_ rate: Double) -> String {
        rate < 10 ? "~\(String(format: "%.1f", rate)) tok/s" : "~\(Int(rate.rounded())) tok/s"
    }

    private static let time: DateFormatter = {
        let formatter = DateFormatter()
        formatter.setLocalizedDateFormatFromTemplate("HH:mm")
        return formatter
    }()

    private static let day: DateFormatter = {
        let formatter = DateFormatter()
        formatter.setLocalizedDateFormatFromTemplate("d MMM")
        return formatter
    }()

    private static let dayAndYear: DateFormatter = {
        let formatter = DateFormatter()
        formatter.setLocalizedDateFormatFromTemplate("d MMM yyyy")
        return formatter
    }()

    /// When a message was sent, as a reader scanning the transcript wants it: "Today, 21:07", "Yesterday, 14:02",
    /// "29 Sep, 09:15".
    static func sent(_ at: Int, now: Date = Date()) -> String {
        sent(at, now: now, today: { String(localized: "Today, \($0)") })
    }

    /// When a message came, as the line over someone else's bubble says it: today only the time.
    static func clock(_ at: Int, now: Date = Date()) -> String {
        sent(at, now: now, today: { $0 })
    }

    /// The time of day alone, as a wake's line says when it began.
    static func timeOfDay(_ at: Int) -> String { time.string(from: Format.date(millis: at)) }

    private static func sent(_ at: Int, now: Date, today: (String) -> String) -> String {
        let date = Format.date(millis: at)
        let calendar = Calendar.current
        let clock = time.string(from: date)
        let days =
            calendar.dateComponents([.day], from: calendar.startOfDay(for: date), to: calendar.startOfDay(for: now)).day
            ?? 0
        if days == 0 { return today(clock) }
        if days == 1 { return String(localized: "Yesterday, \(clock)") }
        let sameYear = calendar.component(.year, from: date) == calendar.component(.year, from: now)
        return "\((sameYear ? day : dayAndYear).string(from: date)), \(clock)"
    }

    static let earlierLost = String(localized: "Earlier messages are no longer kept.")

    /// What the running turn's line says the chat is doing, from what the core says it is doing.
    static func doing(_ activity: ChatActivity?) -> Doing? {
        switch activity {
        case .retrying(let retrying):
            let verb =
                retrying.connection
                ? String(localized: "Reconnecting")
                : retrying.attempt.map { String(localized: "Retrying, attempt \($0)") } ?? String(localized: "Retrying")
            return Doing(verb, retrying.reason)
        case .call(let call): return doing(call.row)
        case .subagent(let subagent):
            let count = subagent.count ?? 1
            return count > 1
                ? Doing(String(localized: "Waiting for \(count) subagents"))
                : Doing(String(localized: "Waiting for"), subagent.name)
        case .thinking: return Doing(String(localized: "Thinking"))
        case .starting: return Doing(String(localized: "Starting agent"))
        case .connecting: return Doing(String(localized: "Connecting to agent session"))
        default: return nil
        }
    }

    private static let actionWords: [ToolAction: String] = [
        .read: "read", .edit: "edit", .delete: "delete", .move: "move", .search: "search", .execute: "run",
        .think: "think", .fetch: "fetch", .switchMode: "mode", .mcp: "mcp", .other: "tool",
    ]

    private static let actionDoing: [ToolAction: String] = [
        .read: String(localized: "Reading"), .edit: String(localized: "Editing"),
        .delete: String(localized: "Deleting"), .move: String(localized: "Moving"),
        .search: String(localized: "Searching"), .execute: String(localized: "Running a command"),
        .think: String(localized: "Thinking"), .fetch: String(localized: "Fetching"),
        .switchMode: String(localized: "Switching mode"), .mcp: String(localized: "Working"),
        .other: String(localized: "Working"),
    ]

    /// What a running call is doing: its verb, and what it is on in its row's words.
    private static func doing(_ row: ToolRow) -> Doing {
        let target = row.target
        let subject = row.subject ?? target
        let agent = { (name: String) in name.isEmpty || name.hasPrefix("@") ? name : "@\(name)" }
        let family = row.family
        switch row.intent {
        case .run, .test, .build, .git, .commit:
            if family == .shell { return Doing(String(localized: "Running"), target, typed: true) }
            if row.intent == .commit { return Doing(String(localized: "Committing"), target) }
        case .wait:
            return family == .waiting && row.subject != nil
                ? Doing(String(localized: "Waiting for"), agent(subject)) : Doing(String(localized: "Waiting"), target)
        case .message: return Doing(String(localized: "Messaging"), agent(subject))
        case .start:
            return family == .agents
                ? Doing(String(localized: "Starting"), agent(subject)) : Doing(String(localized: "Starting"), subject)
        case .read:
            if family == .files || family == .shell { return Doing(String(localized: "Reading"), subject) }
        case .view: return Doing(String(localized: "Reading"), subject)
        case .search:
            return family == .web
                ? Doing(String(localized: "Searching the web for"), subject)
                : Doing(String(localized: "Searching for"), subject, typed: true)
        case .list: return Doing(String(localized: "Listing"), subject)
        case .edit: return Doing(String(localized: "Editing"), target)
        case .write: return Doing(String(localized: "Writing"), target)
        case .open: return Doing(String(localized: "Opening"), target)
        case .click:
            return Doing(family == .simulator ? String(localized: "Tapping") : String(localized: "Clicking"), target)
        case .type: return Doing(String(localized: "Typing"), target)
        case .look: return Doing(String(localized: "Taking a screenshot"))
        case .fetch: return Doing(String(localized: "Reading"), target)
        default: break
        }
        return Doing(row.activity ?? actionDoing[row.action] ?? String(localized: "Working"))
    }

    static func toolKind(_ tool: ToolCall) -> String {
        tool.row.verb ?? tool.row.server ?? actionWords[tool.row.action] ?? "tool"
    }
}

/// What the agent is doing, as a verb and what it is on: the command it runs, the agent it waits for, why it retries.
struct Doing: Equatable {
    let verb: String
    let what: String?
    /// `what` is a command, set as typed.
    let typed: Bool

    init(_ verb: String, _ what: String? = nil, typed: Bool = false) {
        let said = what?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false
        self.verb = verb
        self.what = said ? what : nil
        self.typed = said && typed
    }
}

extension ToolCall {
    var running: Bool {
        switch status ?? .pending {
        case .completed, .failed, .cancelled: false
        default: true
        }
    }
}
