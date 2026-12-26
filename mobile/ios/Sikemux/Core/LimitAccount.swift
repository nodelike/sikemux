import Foundation

enum LimitSignal: Equatable, Sendable {
    case calm, warn, danger
}

/// What one limit says now.
enum LimitReading: Equatable, Sendable {
    /// Percent used, and when it refills.
    case used(Double, Date?)
    /// Its clock ran out and the host is reading it again.
    case refilling
    /// Its clock ran out and nothing has been read since, so its number means nothing.
    case old(String)
}

/// A limit beside the plan's own session and week, a model's two together.
struct LimitScope: Hashable, Sendable {
    let name: String
    var session: UsageWindow?
    var week: UsageWindow?
}

/// One account's plan, as the limits sheet draws it.
struct LimitAccount: Identifiable, Hashable, Sendable {
    let core: String
    /// Whether this phone may spend the account's resets.
    let canReset: Bool
    let usage: AccountUsage
    /// Whether new chats of its agent start on it.
    var startsHere = false

    var id: String { "\(core)|\(usage.launcher)|\(usage.label)|\(usage.email ?? "")" }
    var provider: String { usage.provider.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() }
    var agent: String { LimitsFormat.agentName(provider) }

    private var windows: [UsageWindow] { usage.usage?.windows ?? [] }
    var session: UsageWindow? { windows.first { $0.windowMinutes == 300 && $0.scope == nil } }
    var week: UsageWindow? { windows.first { $0.windowMinutes == 10_080 && $0.scope == nil } }
    var hasLimits: Bool { usage.signedIn && !windows.isEmpty }
    var resets: [ResetKind] { usage.signedIn ? usage.usage?.resets?.kinds ?? [] : [] }

    var scopes: [LimitScope] {
        let own = [session, week]
        var found: [LimitScope] = []
        for window in windows where !own.contains(window) {
            let name = window.scope ?? window.label
            let at =
                found.firstIndex { $0.name == name }
                ?? {
                    found.append(LimitScope(name: name))
                    return found.count - 1
                }()
            if window.windowMinutes == 300 { found[at].session = window } else { found[at].week = window }
        }
        return found
    }

    /// The email it is signed in with, else the name that tells it from its agent's other accounts.
    var signIn: SignIn? {
        let name = LimitsFormat.stripAgentName(usage.label, provider: provider)
        if let email = usage.email ?? (name.contains("@") ? name : nil) { return .email(MaskedEmail(email)) }
        return name.isEmpty || name.caseInsensitiveCompare(agent) == .orderedSame ? nil : .name(name)
    }

    var spoken: String { [agent, signIn?.spoken].compactMap { $0 }.joined(separator: " ") }

    /// Why a signed-in account has nothing to draw.
    var nothing: String {
        guard let reading = usage.usage else {
            return usage.problem == nil ? String(localized: "Not read yet") : String(localized: "Could not read")
        }
        switch reading.unavailableReason {
        case "Subscription payment is past due": return String(localized: "Past due")
        case "Subscription has ended": return String(localized: "Subscription ended")
        case "Account needs Google verification": return String(localized: "Unverified")
        case "Account has no valid license": return String(localized: "No license")
        default:
            return usage.problem == nil ? String(localized: "No plan limits") : String(localized: "Could not read")
        }
    }

    /// Whether its plan is what stops it, which the person has to put right.
    var isInactive: Bool {
        [
            "Subscription payment is past due", "Subscription has ended", "Account needs Google verification",
            "Account has no valid license",
        ].contains(usage.usage?.unavailableReason ?? "")
    }

    func reading(_ window: UsageWindow, now: Date) -> LimitReading {
        let refills = window.resetsAt?.date
        guard let refills, refills <= now else { return .used(min(100, max(0, window.usedPercent)), refills) }
        guard LimitsFormat.isStale(usage, now: now) else { return .refilling }
        return .old(usage.readAt.map { Format.ago(Format.date(millis: $0), now: now) } ?? "")
    }

    /// How much of `window` is used now: nothing once it has started over.
    func used(_ window: UsageWindow, now: Date) -> Double {
        if let refills = window.resetsAt?.date, refills <= now { return 0 }
        return min(100, max(0, window.usedPercent))
    }

    /// The limit a reset of `kind` refills, as it reads mid-sentence; none when it starts every used-up one over.
    func refilled(by kind: ResetKind) -> String? {
        guard let label = kind.window, let window = windows.first(where: { $0.label == label }) else { return nil }
        if let scope = window.scope { return scope }
        switch window.windowMinutes {
        case 300: return String(localized: "session")
        case 10_080: return String(localized: "week")
        default: return window.label
        }
    }
}

enum SignIn: Hashable, Sendable {
    case email(MaskedEmail)
    case name(String)

    var spoken: String {
        switch self {
        case .email(let email): email.text
        case .name(let name): name
        }
    }
}

/// An email with its middle hidden, as the Mac shows it: enough to tell two accounts apart, never the whole address.
struct MaskedEmail: Hashable, Sendable {
    let start: String
    let end: String

    init(_ email: String) {
        let parts = email.split(separator: "@", maxSplits: 1, omittingEmptySubsequences: false)
        let local = parts[0]
        start = String(local.prefix(min(3, local.count / 2)))
        let last = local.count > 4 ? String(local.suffix(1)) : ""
        end = parts.count > 1 ? "\(last)@\(parts[1])" : last
    }

    var text: String { "\(start)•••\(end)" }
}

enum LimitsFormat {
    static let staleAfter: TimeInterval = 15 * 60

    private static let agentOrder = [
        "claude", "antigravity", "codex", "grok", "gemini", "cursor", "opencode", "omp", "muse", "pi",
    ]

    static func signal(for used: Double) -> LimitSignal {
        used >= 90 ? .danger : used >= 70 ? .warn : .calm
    }

    static func isStale(_ account: AccountUsage, now: Date) -> Bool {
        if let problem = account.problem, !problem.isEmpty { return true }
        guard let readAt = account.readAt else { return false }
        return now.timeIntervalSince(Format.date(millis: readAt)) >= staleAfter
    }

    /// How long until a limit refills; its date once that is a week or more off.
    static func refillsIn(_ at: Date, now: Date) -> String {
        let minutes = max(1, Int(ceil(at.timeIntervalSince(now) / 60)))
        let (hours, days) = (minutes / 60, minutes / 1440)
        if minutes < 60 { return "\(minutes)m" }
        if hours < 24 { return minutes % 60 == 0 ? "\(hours)h" : "\(hours)h \(minutes % 60)m" }
        if days < 7 { return hours % 24 == 0 ? "\(days)d" : "\(days)d \(hours % 24)h" }
        return day(at)
    }

    /// The hour a limit refills by the person's clock.
    static func refillsAt(_ at: Date, now: Date) -> String {
        let calendar = Calendar.current
        let days =
            calendar.dateComponents([.day], from: calendar.startOfDay(for: now), to: calendar.startOfDay(for: at)).day
            ?? 0
        let time = at.formatted(date: .omitted, time: .shortened)
        if days <= 0 { return String(localized: "today \(time)") }
        if days < 7 { return "\(at.formatted(.dateTime.weekday(.abbreviated))) \(time)" }
        return "\(day(at)), \(time)"
    }

    static func day(_ at: Date) -> String { at.formatted(.dateTime.month(.abbreviated).day()) }

    /// `label` without the agent's name in front, which its row already says.
    static func stripAgentName(_ label: String, provider: String) -> String {
        let label = label.trimmingCharacters(in: .whitespacesAndNewlines)
        for name in [agentName(provider), provider] where !name.isEmpty {
            guard let found = label.range(of: name, options: [.caseInsensitive, .anchored]) else { continue }
            let rest = label[found.upperBound...].drop { $0.isWhitespace }
            guard let mark = rest.first, "·•:-—–".contains(mark) else { continue }
            return rest.dropFirst().trimmingCharacters(in: .whitespaces)
        }
        return label
    }

    static func agentName(_ provider: String) -> String {
        switch provider.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "": "Agent"
        case "opencode": "OpenCode"
        case "omp": "OMP"
        case let other: other.prefix(1).uppercased() + other.dropFirst()
        }
    }

    /// Every account the hosts report once, from its newest reading, agent by agent in each host's own order.
    static func accounts(byHost: [String: [AccountUsage]], devices: [PairedDevice], host: String?) -> [LimitAccount] {
        var place: [String: Int] = [:]
        var found: [LimitAccount] = []
        for device in devices where host == nil || device.core == host {
            for usage in byHost[device.core] ?? [] {
                let account = LimitAccount(core: device.core, canReset: device.access == .full, usage: usage)
                let key = "\(account.provider)|\(usage.launcher)|\(usage.label)|\(usage.email ?? "")"
                guard let at = place[key] else {
                    place[key] = found.count
                    found.append(account)
                    continue
                }
                let (old, new) = (found[at].usage.readAt ?? -1, usage.readAt ?? -1)
                if new > old || (new == old && account.canReset && !found[at].canReset) { found[at] = account }
            }
        }
        let byAgent = Dictionary(grouping: found, by: \.provider)
        let agents = byAgent.keys.sorted { (order($0), $0) < (order($1), $1) }
        return agents.flatMap { agent in
            var accounts = byAgent[agent] ?? []
            if !accounts.contains(where: { $0.usage.next == true }) {
                accounts[0].startsHere = true
            } else {
                for at in accounts.indices { accounts[at].startsHere = accounts[at].usage.next == true }
            }
            return accounts
        }
    }

    private static func order(_ provider: String) -> Int {
        agentOrder.firstIndex(of: provider) ?? agentOrder.count
    }

    /// How full the fullest session or week is among the accounts new chats start on.
    static func tightest(_ accounts: [LimitAccount], now: Date) -> Double? {
        accounts.filter { $0.startsHere && $0.hasLimits }.flatMap { account in
            [account.session, account.week].compactMap { $0 }.compactMap { window -> Double? in
                switch account.reading(window, now: now) {
                case .used(let used, _): used
                case .refilling: 0
                case .old: nil
                }
            }
        }.max()
    }
}

extension ResetKind {
    /// The kind as the person says it: Weekly, Fable, Full.
    var short: String {
        guard label.hasSuffix(" reset") else { return label }
        let short = String(label.dropLast(" reset".count))
        return short == "5-hour" ? String(localized: "Session") : short
    }
}
