import Foundation

/// Every word the phone says about how a turn stands and about a call, in one table (the push's buttons aside), as the Mac's
/// `app/src/turn_line.rs` and `app/src/calls.rs` say them. The Android app copies this table.
enum CallWords {
    // MARK: The turn's line

    /// The state's word, then what it is on and how long, said between dots.
    struct Said: Equatable {
        let word: String
        let phase: TurnPhase
        let parts: [String]
    }

    /// What `turn` says for an agent of `maker` (its own name, such as Claude). Working with nothing said about what
    /// it is on says nothing, so the chat shows its live activity instead.
    static func said(_ turn: TurnState, maker: String, now: Date = Date()) -> Said? {
        let nowMs = Int(now.timeIntervalSince1970 * 1000)
        switch turn.state {
        case .working:
            guard let on = turn.on else { return nil }
            return Said(
                word: String(localized: "Working"), phase: .working,
                parts: [lowered(on), elapsed((nowMs - turn.since) / 1000)])
        case .waiting:
            guard let wait = turn.wait else { return nil }
            return Said(word: waitingOn(wait), phase: .waiting, parts: waited(wait, nowMs: nowMs))
        case .needsYou:
            guard let call = turn.call else { return nil }
            let more = call.count > 1 ? String(localized: " and \(call.count - 1) more") : ""
            return Said(
                word: String(localized: "Needs you"), phase: .needsYou,
                parts: ["\(call.question)\(more)", Format.age(Format.date(millis: call.waitingSince), now: now)])
        case .done:
            guard let done = turn.done else { return Said(word: String(localized: "Done"), phase: .done, parts: []) }
            var parts = changed(done.changes).map { [$0] } ?? []
            switch (done.changes == .none, done.checks, done.tests) {
            case (false, .pass, let tests?): parts.append(String(localized: "\(tests) tests pass"))
            case (false, .pass, nil): parts.append(String(localized: "checks pass"))
            case (false, .failed, _): parts.append(String(localized: "checks fail"))
            default: break
            }
            return Said(word: String(localized: "Done"), phase: .done, parts: parts)
        case .stopped:
            var parts = turn.stopped?.left.map { [lowered($0)] } ?? []
            parts.append(
                turn.stopped?.by.map { String(localized: "by @\($0)") } ?? String(localized: "nothing set to wake it"))
            return Said(word: String(localized: "Stopped"), phase: .stopped, parts: parts)
        case .failed:
            guard let failed = turn.failed else { return nil }
            let why: String =
                switch failed.why {
                case .limit: String(localized: "\(maker)'s limit")
                case .signIn: String(localized: "signed out of \(maker)")
                case .network: String(localized: "lost the connection to \(maker)")
                default: failed.said ?? String(localized: "the turn did not finish")
                }
            var parts = [why]
            if let resets = failed.resetsAt, resets > nowMs {
                parts.append(String(localized: "resets \(ChatWords.clock(resets))"))
            }
            return Said(word: String(localized: "Failed"), phase: .failed, parts: parts)
        case .unknown:
            return nil
        }
    }

    /// The line over a call docked on the chat, which already shows the question: the word, how many calls wait when
    /// more than one does, and how long.
    static func docked(_ said: Said, waiting: Int) -> Said {
        guard said.phase == .needsYou else { return said }
        let more = waiting > 1 ? [String(localized: "\(waiting) asks")] : []
        return Said(word: said.word, phase: said.phase, parts: more + Array(said.parts.suffix(1)))
    }

    /// The agent a wait names first, with how many more it waits on: `@Otter +14`.
    private static func agentsWaitedOn(_ wait: TurnWait) -> String {
        let first = wait.what.hasPrefix("@") ? wait.what : "@\(wait.what)"
        let more = (wait.agents?.count ?? 0) - 1
        return more > 0 ? "\(first) +\(more)" : first
    }

    static func waitingOn(_ wait: TurnWait) -> String {
        switch wait.kind {
        case .ci: String(localized: "Waiting on CI")
        case .deploy: String(localized: "Waiting on the deploy")
        case .check: String(localized: "Waiting on the checks")
        case .agent: String(localized: "Waiting on \(agentsWaitedOn(wait))")
        case .timer:
            wait.until.map { String(localized: "Waiting until \(ChatWords.clock($0))") } ?? String(localized: "Waiting")
        case .line: wait.what
        case .inUse: String(localized: "Waiting for \(wait.what)")
        case .land: String(localized: "Waiting to land on \(wait.what)")
        case .process, .watch, .unknown: String(localized: "Waiting on \(wait.what)")
        }
    }

    /// How long a wait has gone, against how long it usually takes once that is known; for a command in line, its
    /// place and about how long it has left.
    static func waited(_ wait: TurnWait, nowMs: Int) -> [String] {
        switch wait.kind {
        case .timer: return []
        case .line, .land: return [wait.place.map(inLine), wait.expectedMs.map(about)].compactMap { $0 }
        case .inUse:
            let gone = max(0, nowMs - wait.startedAt) / 60_000
            return [
                wait.by.map { String(localized: "in use by @\($0)") },
                gone > 0 ? String(localized: "\(gone) min") : nil,
            ]
            .compactMap { $0 }
        default:
            let gone = max(0, nowMs - wait.startedAt) / 60_000
            guard let expected = wait.expectedMs else { return [String(localized: "\(gone) min")] }
            let usual = (expected + 59_999) / 60_000
            return [String(localized: "\(gone) of ~\(usual) min")]
        }
    }

    /// A place in the host's line on its own: "next in line", "2nd in line".
    static func inLine(_ place: Int) -> String {
        place > 1 ? String(localized: "\(ordinal(place)) in line") : String(localized: "next in line")
    }

    private static func ordinal(_ place: Int) -> String {
        switch (place % 100, place % 10) {
        case (11...13, _): String(localized: "\(place)th")
        case (_, 1): String(localized: "\(place)st")
        case (_, 2): String(localized: "\(place)nd")
        case (_, 3): String(localized: "\(place)rd")
        default: String(localized: "\(place)th")
        }
    }

    /// How long a wait has left, roughly: "about 4 min".
    static func about(_ ms: Int) -> String {
        String(localized: "about \(max(1, (ms + 59_999) / 60_000)) min")
    }

    static func changed(_ changes: WorkAt) -> String? {
        switch changes {
        case .none: String(localized: "no changes")
        case .uncommitted: String(localized: "uncommitted")
        case .committed: String(localized: "committed")
        case .landed: String(localized: "landed")
        case .staged: String(localized: "on staging")
        case .shipped: String(localized: "shipped")
        case .unknown: nil
        }
    }

    /// The words on a step's button.
    static func step(_ step: TurnStep) -> String? {
        switch step {
        case .commit: String(localized: "Commit")
        case .push: String(localized: "Push")
        case .deployStaging: String(localized: "Deploy to staging")
        case .shipProduction: String(localized: "Ship to production…")
        case .rollBack: String(localized: "Roll back")
        case .tryIt: String(localized: "Try it")
        case .carryOn: String(localized: "Carry on")
        case .undo: String(localized: "Undo")
        case .unknown: nil
        }
    }

    /// The button that brings the call a waiting agent asks into view.
    static let look = String(localized: "Look")

    /// How long a turn has run, clock style as the Mac says it: `45s`, `3m 07s`, `2h 05m`.
    static func elapsed(_ seconds: Int) -> String {
        let seconds = max(0, seconds)
        let two = { (value: Int) in value < 10 ? "0\(value)" : "\(value)" }
        if seconds < 60 { return String(localized: "\(seconds)s") }
        if seconds < 3600 { return String(localized: "\(seconds / 60)m \(two(seconds % 60))s") }
        return String(localized: "\(seconds / 3600)h \(two(seconds / 60 % 60))m")
    }

    /// The agent's own words, as they read after a dot: the first letter small unless it starts a name.
    static func lowered(_ words: String) -> String {
        var trimmed = words.trimmingCharacters(in: .whitespaces)
        while trimmed.hasSuffix(".") { trimmed.removeLast() }
        guard let first = trimmed.first, trimmed.count > 1 else { return trimmed }
        let second = trimmed[trimmed.index(after: trimmed.startIndex)]
        return second.isUppercase ? trimmed : first.lowercased() + trimmed.dropFirst()
    }

    // MARK: A row's short mark

    /// How far a CI or check wait with an estimate has gone, which its row draws as a filling ring; nil for any other
    /// wait, which the row draws as the pink timer.
    static func ringShare(_ wait: TurnWait?, now: Date = Date()) -> Double? {
        guard let wait, wait.kind == .ci || wait.kind == .check, let expected = wait.expectedMs, expected > 0 else {
            return nil
        }
        let gone = now.timeIntervalSince1970 * 1000 - Double(wait.startedAt)
        return min(1, max(0, gone / Double(expected)))
    }

    /// The time beside a row's mark: how long a call has waited, the minutes left on a wait with an estimate, or how
    /// long until a set time; nothing else has a time.
    static func rowMinutes(_ turn: TurnState, now: Date = Date()) -> String? {
        let nowMs = Int(now.timeIntervalSince1970 * 1000)
        switch turn.state {
        case .needsYou:
            return turn.call.map { Format.age(Format.date(millis: $0.waitingSince), now: now) }
        case .waiting:
            guard let wait = turn.wait else { return nil }
            if ringShare(wait, now: now) != nil, let expected = wait.expectedMs {
                let left = max(1, (wait.startedAt + expected - nowMs + 59_999) / 60_000)
                return String(localized: "\(left)m")
            }
            return wait.until.map { countdown($0 - nowMs) }
        default:
            return nil
        }
    }

    /// Time left until something fires: now, 12m, 3h, 4d; minutes rounded up under an hour.
    static func countdown(_ ms: Int) -> String {
        guard ms > 0 else { return String(localized: "now") }
        let minutes = (ms + 59_999) / 60_000
        if minutes < 60 { return String(localized: "\(minutes)m") }
        if minutes < 24 * 60 { return String(localized: "\(minutes / 60)h") }
        return String(localized: "\(minutes / (24 * 60))d")
    }

    /// What a row's mark says to VoiceOver, the hover card's words on the Mac.
    static func rowLabel(_ turn: TurnState, now: Date = Date()) -> String {
        switch turn.state {
        case .working: String(localized: "Working")
        case .waiting:
            turn.wait.map { "\(waitingOn($0)), \(rowMinutes(turn, now: now) ?? "")" } ?? String(localized: "Waiting")
        case .needsYou: String(localized: "Needs you, \(rowMinutes(turn, now: now) ?? "")")
        case .done: String(localized: "Done")
        case .stopped: String(localized: "Stopped")
        case .failed: String(localized: "Failed")
        case .unknown: ""
        }
    }

    // MARK: The call card

    static let pick = String(localized: "pick")
    static let againstIt = String(localized: "Against it:")
    static let about = String(localized: "about")
    static let addNote = String(localized: "Add a note…")
    static let secretField = String(localized: "Type or paste it…")
    static let goWithThis = String(localized: "Go with this")
    static let openChat = String(localized: "Open chat")
    static let nextCall = String(localized: "Next ask")
    static let whyItCameUp = String(localized: "Why it came up")
    static func hasAskerAgent(_ call: PersonCall) -> Bool {
        !call.asker.agentId.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    static func askerName(_ call: PersonCall) -> String {
        let fromPerson = call.fromPerson?.name.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if !hasAskerAgent(call), !fromPerson.isEmpty { return fromPerson }
        return call.asker.name.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    static func askerLabel(_ call: PersonCall) -> String {
        let name = askerName(call)
        guard !name.isEmpty else { return "" }
        if !hasAskerAgent(call) { return name }
        return name.hasPrefix("@") ? name : "@\(name)"
    }

    /// A call's page goes by its short title, or by who asks it.
    static func pageTitle(_ call: PersonCall) -> String {
        let title = call.title?.trimmingCharacters(in: .whitespaces) ?? ""
        return title.isEmpty ? askerLabel(call) : title
    }
    /// What the empty composer on a call's page says its words will be.
    static func composerHint(_ call: PersonCall, chosen: [String]) -> String {
        if call.options.isEmpty { return String(localized: "Answer in your own words…") }
        if chosen.isEmpty { return String(localized: "Pick one above, or answer in your own words…") }
        return addNote
    }
    static let whatRuns = String(localized: "What runs")
    /// Go with this while the host has not yet taken that this phone drew the call.
    static let connecting = String(localized: "Connecting…")
    static let filesNeedChoiceOrWords = String(localized: "Pick a choice or write a line to go with the files.")
    static let filesNeedWords = String(localized: "Write a line to go with the files.")
    static func waiting(_ count: Int) -> String { String(localized: "\(count) asks") }
    static func newest(_ question: String) -> String { String(localized: "Newest: \(question)") }
    /// The agent whose chat shows `call`.
    static func desk(_ call: PersonCall) -> String { call.shownIn?.first ?? call.asker.agentId }

    /// Every artifact attached to `call`, in order and deduplicated by id.
    static func pages(_ call: PersonCall) -> [PageRef] {
        var seen: Set<String> = []
        var result: [PageRef] = []
        let all = [call.page].compactMap { $0 } + (call.morePages ?? [])
        for page in all {
            guard !page.id.isEmpty, seen.insert(page.id).inserted else { continue }
            let trimmed = page.title.trimmingCharacters(in: .whitespacesAndNewlines)
            result.append(PageRef(id: page.id, title: trimmed.isEmpty ? String(localized: "Artifact") : trimmed))
        }
        return result
    }

    /// Subtitle for an ask's attached artifact card, naming who the work belongs to.
    static func artifactSubtitle(_ call: PersonCall) -> String {
        let owner = call.about ?? call.asker
        if owner.agentId.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            let who = (call.fromPerson?.name ?? owner.name).trimmingCharacters(in: .whitespacesAndNewlines)
            return who.isEmpty ? String(localized: "In Artifacts") : String(localized: "Shared by \(who)")
        }
        let name = owner.name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { return String(localized: "In Artifacts") }
        let handle = name.hasPrefix("@") ? name : "@\(name)"
        return String(localized: "\(handle)'s artifact")
    }

    static func frontOwnerName(_ call: PersonCall, agentId: String, crew: Crew?) -> String {
        let candidates = [call.about, call.asker].compactMap { $0 } + (call.joined ?? [])
        if let found = candidates.first(where: { $0.agentId == agentId }) {
            let trimmed = found.name.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                return trimmed.hasPrefix("@") ? String(trimmed.dropFirst()) : trimmed
            }
        }
        if let named = crew?.agent(agentId)?.written {
            return named.hasPrefix("@") ? String(named.dropFirst()) : named
        }
        return agentId
    }

    static func tabHostLabel(_ rawUrl: String) -> String {
        guard let url = URL(string: rawUrl), let host = url.host, !host.isEmpty else { return rawUrl }
        let clean = host.hasPrefix("www.") ? String(host.dropFirst(4)) : host
        if let port = url.port { return "\(clean):\(port)" }
        return clean
    }

    static func isInternalPageUrl(_ rawUrl: String) -> Bool {
        guard let url = URL(string: rawUrl.trimmingCharacters(in: .whitespacesAndNewlines)),
            let scheme = url.scheme?.lowercased()
        else { return false }
        if scheme == "file" {
            let name = url.lastPathComponent
            let stem: String
            if name.hasSuffix(".html.zst") {
                stem = String(name.dropLast(".html.zst".count))
            } else if name.hasSuffix(".html") {
                stem = String(name.dropLast(".html".count))
            } else {
                stem = url.deletingPathExtension().lastPathComponent
            }
            return isPageId(stem)
        }
        guard scheme == "http", let host = url.host?.lowercased(), host == "127.0.0.1" || host == "localhost" else {
            return false
        }
        let firstSegment = url.pathComponents.first { $0 != "/" && !$0.isEmpty }
        return firstSegment.map(isPageId) ?? false
    }

    private static func isPageId(_ value: String) -> Bool {
        value.count == 32
            && value.utf8.allSatisfy {
                ($0 >= UInt8(ascii: "0") && $0 <= UInt8(ascii: "9"))
                    || ($0 >= UInt8(ascii: "a") && $0 <= UInt8(ascii: "f"))
                    || ($0 >= UInt8(ascii: "A") && $0 <= UInt8(ascii: "F"))
            }
    }

    static func title(_ call: PersonCall) -> String {
        if let raw = call.title {
            let clean = plainLine(raw)
            if !clean.isEmpty { return clean }
        }
        return headline(call)
    }

    static func headline(_ call: PersonCall) -> String {
        if let raw = call.headline {
            let clean = plainLine(raw)
            if !clean.isEmpty { return clean }
        }
        return plainLine(call.question)
    }

    private static func plainLine(_ text: String) -> String {
        let first =
            text.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .first { !$0.isEmpty && !$0.hasPrefix("```") } ?? ""
        let stripped = first.replacingOccurrences(of: "^#{1,6}\\s+", with: "", options: .regularExpression)
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        if let parsed = try? AttributedString(markdown: stripped, options: options) {
            return String(parsed.characters)
        }
        return stripped
    }
    /// The line that says what a call asks, and the lines under it.
    static func questionLines(_ call: PersonCall) -> (first: String, rest: [String]) {
        let lines = call.question.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
        let first = (lines.first ?? "").replacingOccurrences(of: "^#{1,6}\\s+", with: "", options: .regularExpression)
        return (first, Array(lines.dropFirst()))
    }
    /// On the card when the answer sent from its notification did not go.
    static func pushFailed(_ why: String) -> String {
        String(localized: "Your answer from the notification didn't go: \(why)")
    }
    /// How much a hidden answer holds, so the person can see their typing and paste landed.
    static func hidden(_ text: String) -> String {
        let lines = (text.hasSuffix("\n") ? String(text.dropLast()) : text).components(separatedBy: "\n").count
        let characters =
            text.count == 1
            ? String(localized: "1 character hidden") : String(localized: "\(text.count) characters hidden")
        return lines > 1 ? String(localized: "\(lines) lines, \(characters)") : characters
    }
    /// The name on a picture's corner: an evidence item's own words, when they are short enough to be a name (Now,
    /// New), else none.
    static func pictureLabel(_ words: String) -> String? {
        let trimmed = words.trimmingCharacters(in: .whitespacesAndNewlines)
        let count = trimmed.split(whereSeparator: \.isWhitespace).count
        return !trimmed.isEmpty && trimmed.count <= 20 && count <= 3 ? trimmed : nil
    }

    /// A weighty call's brief, which stands as its context.
    static func context(_ call: PersonCall) -> String? {
        call.brief.map { "\($0.tried) \($0.shows) \($0.cannotUndo)" } ?? call.context
    }

    // MARK: The chief

    /// The chief's row: @Chief, its role, and where projects share the list, the project.
    static let chief = "@Chief"
    static let chiefRole = String(localized: "Chief of staff")
    /// The composer's words in the chief's own chat.
    static let tellChief = String(localized: "Tell @Chief what you want")
    /// Under the chief's row when a tap cannot reach the host to open its chat.
    static func chiefAway(_ host: String, since: String) -> String {
        String(localized: "\(host) · out of reach since \(since)")
    }
    static func chiefElsewhere(_ host: String) -> String {
        String(localized: "@Chief lives on \(host). Pair this phone with \(host) to open its chat.")
    }
    static let chiefOffline = String(localized: "Not connected to this host yet, so its chief can't open.")
    /// On the chief's row while the host it lives on is out of reach.
    static let takeOver = String(localized: "Take over here")
    static func outOfReach(_ time: String) -> String { String(localized: "Out of reach since \(time)") }
    /// The composer's words in a worker's chat whose project's chief hears what is typed there.
    static func sendToTold(_ name: String) -> String { String(localized: "Send to @\(name) · @Chief is told") }

    // MARK: The chief's chat: an Overrule, the week's count

    static let overrule = String(localized: "Overrule")
    /// Under an Overrule or Undo that has no host to send it to.
    static let notConnected = String(localized: "Not connected to the host.")
    static let undo = String(localized: "Undo")
    /// The line under an agent's reply that says it recorded a decision itself.
    static let decided = String(localized: "Decided")
    static let overruled = String(localized: "Overruled")
    static let overruledUndone = String(localized: "Overruled, then undone")
    static let standsAgain = String(localized: "It stands again")
    static let stillKept = String(
        localized: "It stands again, but decisions like this still come to you: remove the rule in the Playbook")
    static let fromNowOn = String(localized: "Decisions like this come to you from now on")
    /// The line the board leaves when it closed a card by itself.
    static let closedByItself = String(localized: "Closed by itself")
    static let closedReopened = String(localized: "Closed by itself, then reopened")
    static func checkPassed(on commit: String) -> String {
        String(localized: "The check passed on \(String(commit.prefix(7)))")
    }
    /// A rule change's line as the Mac words it: its title, then the short hash of the check that holds it or who did
    /// it.
    static func ruleChange(_ line: RuleChange) -> (head: String, tail: String?) {
        if line.restored == true {
            return (String(localized: "Rule back"), line.backBy.map { String(localized: "by @\($0)") })
        }
        if let commit = line.commit { return (String(localized: "Now a check"), String(commit.prefix(7))) }
        let head = line.was != nil ? String(localized: "Rule changed") : String(localized: "Rule removed")
        return (head, String(localized: "by @\(line.by)"))
    }
    /// Where an agent kept a rule or a note, as the Mac words it.
    static func keptRuleHead(_ rule: KeptRule) -> String {
        let project = URL(fileURLWithPath: rule.project).lastPathComponent
        let sensitive = rule.sensitive == true
        if rule.undone == true {
            return rule.knowledge == true
                ? String(localized: "Kept as a note, then undone") : String(localized: "Kept as a rule, then undone")
        }
        if let org = rule.org {
            return rule.waiting == true
                ? String(localized: "Kept as a rule, waiting for \(org)'s admins")
                : String(localized: "Kept as a rule for \(org)")
        }
        if rule.store == .personal {
            return sensitive
                ? String(localized: "Kept privately for all projects") : String(localized: "Kept for all projects")
        }
        return sensitive ? String(localized: "Kept privately for \(project)") : String(localized: "Kept for \(project)")
    }
    /// What was decided, quoted, never as the person's own words.
    static func quoted(_ text: String) -> String { String(localized: "“\(text)”") }
    /// When the week's count came: `Monday · 09:00`.
    static func weekCame(_ at: Date) -> String {
        let days = [
            String(localized: "Sunday"), String(localized: "Monday"), String(localized: "Tuesday"),
            String(localized: "Wednesday"), String(localized: "Thursday"), String(localized: "Friday"),
            String(localized: "Saturday"),
        ]
        let day = days[Calendar.current.component(.weekday, from: at) - 1]
        let time = at.formatted(date: .omitted, time: .shortened)
        return String(localized: "\(day) · \(time)")
    }
    /// The chief's count of a week, as the Mac words it.
    static func weekCount(_ week: ChiefWeek) -> String {
        let (decided, overruled) = (Int(week.decided), Int(week.overruled))
        let first: String =
            switch (decided, overruled) {
            case (1, 0): String(localized: "Last week I decided 1 thing, and you overruled none.")
            case (1, _): String(localized: "Last week I decided 1 thing, and you overruled \(overruled).")
            case (_, 0): String(localized: "Last week I decided \(decided) things, and you overruled none.")
            default: String(localized: "Last week I decided \(decided) things, and you overruled \(overruled).")
            }
        let (answered, picked) = (Int(week.answered), Int(week.asPicked))
        if answered == 0 { return first }
        let second =
            answered == 1
            ? String(localized: "You answered \(picked) of 1 ask as I picked.")
            : String(localized: "You answered \(picked) of \(answered) asks as I picked.")
        return String(localized: "\(first) \(second)")
    }

    // MARK: The calls tab

    static let calls = String(localized: "Asks")
    static let answered = String(localized: "Answered")
    static let noCalls = String(localized: "Nothing waits on you.")

    /// What came of an answered or closed call, as its row in the calls tab says it.
    static func cameOf(_ call: PersonCall) -> String {
        switch call.outcome?.result {
        case .shipped:
            switch call.outcome?.healthy {
            case true?: return String(localized: "shipped · healthy")
            case false?: return String(localized: "shipped · unhealthy")
            case nil: return String(localized: "shipped")
            }
        case .notShipped: return String(localized: "not shipped")
        case .failed: return String(localized: "it failed")
        case .mayHaveRun: return String(localized: "may have run, Sikemux restarted")
        case .handedBack: return String(localized: "handed back")
        case .withdrawn:
            return call.outcome?.why == .takenBack
                ? String(localized: "took it back") : String(localized: "went on without you")
        case .heard, .unknown, nil: break
        }
        guard let answer = call.answer else { return String(localized: "closed") }
        let picked = answer.option.map { [$0] } ?? []
        if answer.words != nil { return String(localized: "in your words") }
        if !picked.isEmpty, picked == call.pick.map({ [$0] }) { return String(localized: "as picked") }
        let labels = picked.compactMap { id in call.options.first { $0.id == id }?.label }
        return labels.isEmpty ? String(localized: "answered") : labels.map { "“\($0)”" }.joined(separator: ", ")
    }

    // The push's buttons say what `CallPush` in `Shared/Notify/Card.swift` holds, where the notification extension
    // reads them.
}
