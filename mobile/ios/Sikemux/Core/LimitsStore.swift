import Foundation
import Observation
import SikemuxCore

enum LimitSignal: Equatable, Sendable {
    case calm, warn, danger
}

struct LimitResetFeedback: Equatable, Sendable {
    let key: String
    let message: String
    let isError: Bool
}

struct LimitWindowDisplay: Identifiable, Hashable, Sendable {
    let id: String
    let label: String
    let usedPercent: Double
    let resetsAt: Date?
    let pastReset: Bool
    let windowMinutes: Int?
    let scope: String?

    var roundedPercent: Int { max(0, Int(usedPercent.rounded())) }
    var fraction: Double { min(1, max(0, usedPercent / 100.0)) }
    var signal: LimitSignal { LimitsFormat.signal(for: usedPercent) }
}

struct HostAccountUsage: Identifiable, Hashable, Sendable {
    let id: String
    let core: String
    let hostName: String
    let canReset: Bool
    let account: AccountUsage
}

struct HarnessUsageGroup: Identifiable, Hashable, Sendable {
    var id: String { provider }
    let provider: String
    let displayName: String
    let accounts: [HostAccountUsage]
}

struct CompactLimitEntry: Identifiable, Hashable, Sendable {
    let id: String
    let provider: String
    let indexInProvider: Int
    let totalInProvider: Int
    let item: HostAccountUsage
}

enum LimitsFormat {
    static let warnPercent = 70.0
    static let dangerPercent = 90.0
    static let staleAfter: TimeInterval = 15 * 60

    private static let harnessPriority = [
        "claude", "antigravity", "codex", "grok", "gemini", "cursor", "opencode", "omp", "muse", "pi",
    ]

    static func signal(for usedPercent: Double) -> LimitSignal {
        if usedPercent >= dangerPercent { return .danger }
        if usedPercent >= warnPercent { return .warn }
        return .calm
    }

    static func isStale(_ account: AccountUsage, now: Date) -> Bool {
        if let problem = account.problem, !problem.isEmpty { return true }
        guard let readAt = account.readAt else { return false }
        return now.timeIntervalSince(Format.date(millis: readAt)) >= staleAfter
    }

    static func effectiveUsedPercent(_ window: UsageWindow, now: Date, stale: Bool) -> Double {
        let resetsAt = window.resetsAt?.date
        let pastReset = resetsAt.map { $0 <= now } ?? false
        return (pastReset && !stale) ? 0 : max(0, window.usedPercent)
    }

    static func orderedWindows(_ account: AccountUsage, now: Date) -> [LimitWindowDisplay] {
        guard let windows = account.usage?.windows, !windows.isEmpty else { return [] }
        let stale = isStale(account, now: now)
        let sorted = windows.sorted { a, b in
            let aScoped = !(a.scope?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ?? true)
            let bScoped = !(b.scope?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ?? true)
            if aScoped != bScoped { return !aScoped }
            let aScope = (a.scope ?? "").lowercased()
            let bScope = (b.scope ?? "").lowercased()
            if aScope != bScope { return aScope < bScope }
            let aMin = a.windowMinutes ?? Int.max
            let bMin = b.windowMinutes ?? Int.max
            if aMin != bMin { return aMin < bMin }
            return a.label.lowercased() < b.label.lowercased()
        }
        return sorted.enumerated().map { index, window in
            let resetsAt = window.resetsAt?.date
            let pastReset = resetsAt.map { $0 <= now } ?? false
            let label = windowLabel(window)
            return LimitWindowDisplay(
                id: "\(index):\(label)",
                label: label,
                usedPercent: effectiveUsedPercent(window, now: now, stale: stale),
                resetsAt: resetsAt,
                pastReset: pastReset,
                windowMinutes: window.windowMinutes,
                scope: window.scope
            )
        }
    }

    private static func windowLabel(_ window: UsageWindow) -> String {
        let scope = window.scope?.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanScope =
            (scope?.isEmpty == false)
            ? scope?.replacingOccurrences(of: " and ", with: " & ")
            : nil
        let unit: String? =
            switch window.windowMinutes {
            case 300: "5h"
            case 10_080: "7d"
            case 43_200: "30d"
            default: nil
            }
        if let cleanScope, let unit { return "\(cleanScope) · \(unit)" }
        if let cleanScope { return cleanScope }
        if let unit { return unit }
        let trimmed = window.label
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: " and ", with: " & ")
        return trimmed.isEmpty ? "Limit" : trimmed
    }

    static func countdown(until resetsAt: Date?, now: Date) -> String {
        guard let resetsAt else { return "" }
        let remaining = resetsAt.timeIntervalSince(now)
        guard remaining > 0 else { return "" }
        let minutes = max(1, Int(ceil(remaining / 60.0)))
        if minutes < 60 { return "\(minutes)m" }
        if minutes < 24 * 60 {
            let hours = minutes / 60
            let rem = minutes % 60
            return rem == 0 ? "\(hours)h" : "\(hours)h \(rem)m"
        }
        let days = minutes / (24 * 60)
        let remHours = (minutes % (24 * 60)) / 60
        return remHours == 0 ? "\(days)d" : "\(days)d \(remHours)h"
    }

    static func useByText(millis: Int) -> String {
        let date = Format.date(millis: millis)
        let formatted = date.formatted(.dateTime.month(.abbreviated).day().locale(Locale(identifier: "en_US_POSIX")))
        return "until \(formatted)"
    }

    static func safeAccountName(_ label: String, provider: String, index: Int, total: Int) -> String {
        let stripped = stripHarnessPrefix(label, provider: provider)
        let looksLikeEmail: Bool = {
            guard let at = stripped.firstIndex(of: "@") else { return false }
            return stripped[at...].contains(".")
        }()
        if stripped.isEmpty || looksLikeEmail {
            return total <= 1 ? harnessDisplayName(provider) : "Account \(index + 1)"
        }
        return stripped
    }

    static func marbleSeed(_ account: AccountUsage) -> String {
        let launcher = account.launcher.trimmingCharacters(in: .whitespacesAndNewlines)
        if let colon = launcher.firstIndex(of: ":") {
            let profileId = launcher[launcher.index(after: colon)...]
                .trimmingCharacters(in: .whitespacesAndNewlines)
            if !profileId.isEmpty { return profileId }
        }
        let provider = account.provider.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return provider.isEmpty ? launcher : provider
    }

    private static func stripHarnessPrefix(_ label: String, provider: String) -> String {
        let trimmed = label.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return "" }
        let candidates = [harnessDisplayName(provider), provider.trimmingCharacters(in: .whitespacesAndNewlines)]
        var seen: Set<String> = []
        for prefix in candidates where !prefix.isEmpty && seen.insert(prefix.lowercased()).inserted {
            guard trimmed.count >= prefix.count else { continue }
            let splitIndex = trimmed.index(trimmed.startIndex, offsetBy: prefix.count)
            guard trimmed[..<splitIndex].caseInsensitiveCompare(prefix) == .orderedSame else { continue }
            let rest = trimmed[splitIndex...]
            if rest.isEmpty { return trimmed }
            let afterSpace = rest.drop { $0.isWhitespace }
            if let first = afterSpace.first, first == "·" || first == "•" || first == ":" {
                return String(afterSpace.dropFirst().drop { $0.isWhitespace })
            }
            for sep in [" - ", " — ", " – "] where rest.hasPrefix(sep) {
                return String(rest.dropFirst(sep.count).drop { $0.isWhitespace })
            }
        }
        return trimmed
    }

    static func harnessDisplayName(_ provider: String) -> String {
        switch provider.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "claude": return "Claude"
        case "codex": return "Codex"
        case "antigravity": return "Antigravity"
        case "grok": return "Grok"
        case "gemini": return "Gemini"
        case "cursor": return "Cursor"
        case "opencode": return "OpenCode"
        case "omp": return "OMP"
        case "muse": return "Muse"
        case "pi": return "Pi"
        case let other where !other.isEmpty:
            return other.prefix(1).uppercased() + other.dropFirst()
        default:
            return "Agent"
        }
    }

    static func harnessOrder(_ provider: String) -> Int {
        harnessPriority.firstIndex(of: provider.lowercased()) ?? harnessPriority.count
    }

    static func flatten(_ groups: [HarnessUsageGroup]) -> [CompactLimitEntry] {
        groups.flatMap { group in
            let total = group.accounts.count
            return group.accounts.enumerated().map { index, item in
                CompactLimitEntry(
                    id: "\(item.core)|\(group.provider)|\(item.account.launcher)|\(item.account.label)",
                    provider: group.provider,
                    indexInProvider: index,
                    totalInProvider: total,
                    item: item
                )
            }
        }
    }

    static func railWindows(from windows: [LimitWindowDisplay]) -> [LimitWindowDisplay] {
        guard !windows.isEmpty else { return [] }
        let unscoped = windows.filter { $0.scope?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ?? true }
        let session = unscoped.first { $0.windowMinutes == 300 }
        let week = unscoped.first { $0.windowMinutes == 10_080 }
        let primary = [session, week].compactMap { $0 }
        if !primary.isEmpty { return primary }
        if !unscoped.isEmpty { return Array(unscoped.prefix(2)) }
        if let tightest = windows.max(by: { $0.usedPercent < $1.usedPercent }) { return [tightest] }
        return []
    }

    static func totalResetsLeft(_ entries: [CompactLimitEntry]) -> Int {
        entries.reduce(0) { sum, entry in
            sum + (entry.item.account.usage?.resets?.kinds ?? []).reduce(0) { $0 + max(0, $1.left) }
        }
    }

    static func group(
        byHost: [String: [AccountUsage]],
        devices: [PairedDevice],
        hostFilter: String?
    ) -> [HarnessUsageGroup] {
        let byCore = Dictionary(uniqueKeysWithValues: devices.map { ($0.core, $0) })
        let selected: [(String, [AccountUsage])] =
            if let hostFilter {
                [(hostFilter, byHost[hostFilter] ?? [])]
            } else {
                devices.map { ($0.core, byHost[$0.core] ?? []) }
                    + byHost.filter { byCore[$0.key] == nil }.map { ($0.key, $0.value) }
            }

        var deduped: [String: HostAccountUsage] = [:]
        var order: [String] = []
        for (core, accounts) in selected {
            let device = byCore[core]
            let hostName = device?.displayName ?? String(core.prefix(8))
            let canReset = device?.access == .full
            for account in accounts {
                let providerKey = account.provider.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
                let key =
                    hostFilter != nil
                    ? "\(core)|\(providerKey)|\(account.launcher)|\(account.label)"
                    : "\(providerKey)|\(account.launcher)|\(account.label)"
                let candidate = HostAccountUsage(
                    id: "\(core)|\(account.launcher)|\(account.label)",
                    core: core,
                    hostName: hostName,
                    canReset: canReset,
                    account: account
                )
                if let existing = deduped[key] {
                    let candidateRead = account.readAt ?? -1
                    let existingRead = existing.account.readAt ?? -1
                    let prefersCandidate =
                        candidateRead > existingRead
                        || (candidateRead == existingRead && canReset && !existing.canReset)
                    if prefersCandidate {
                        deduped[key] = candidate
                    }
                } else {
                    deduped[key] = candidate
                    order.append(key)
                }
            }
        }

        let items = order.compactMap { deduped[$0] }
        let grouped = Dictionary(grouping: items) {
            $0.account.provider.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        }
        return grouped.keys
            .sorted { (harnessOrder($0), $0) < (harnessOrder($1), $1) }
            .map { provider in
                let sortedAccounts = (grouped[provider] ?? []).sorted { a, b in
                    if a.account.signedIn != b.account.signedIn { return a.account.signedIn }
                    let aNext = a.account.next == true
                    let bNext = b.account.next == true
                    if aNext != bNext { return aNext }
                    return stripHarnessPrefix(a.account.label, provider: provider).lowercased()
                        < stripHarnessPrefix(b.account.label, provider: provider).lowercased()
                }
                return HarnessUsageGroup(
                    provider: provider,
                    displayName: harnessDisplayName(provider),
                    accounts: sortedAccounts
                )
            }
    }
}

/// Shared observable store for agent plan usages across connected hosts, reused by Home, LimitsSheet, and widgets.
@MainActor @Observable
final class LimitsStore {
    static let shared = LimitsStore()
    static let refreshInterval: TimeInterval = 5 * 60

    private(set) var byHost: [String: [AccountUsage]] = [:]
    private(set) var readAtByHost: [String: Date] = [:]
    private(set) var refreshing = false
    private(set) var resettingKey: String?
    private(set) var feedback: LimitResetFeedback?
    private(set) var problem: String?

    @ObservationIgnored private var lastAttempt: [String: Date] = [:]

    private init() {}

    static func resetKey(core: String, launcher: String, kindId: String?) -> String {
        "\(core):\(launcher):\(kindId ?? "")"
    }

    func latestReadAt(coreFilter: String? = nil) -> Date? {
        let recorded: [Date] =
            if let coreFilter {
                readAtByHost[coreFilter].map { [$0] } ?? []
            } else {
                Array(readAtByHost.values)
            }
        let accountTimes: [Date] =
            if let coreFilter {
                (byHost[coreFilter] ?? []).compactMap { $0.readAt.map(Format.date(millis:)) }
            } else {
                byHost.values.flatMap { $0 }.compactMap { $0.readAt.map(Format.date(millis:)) }
            }
        return (recorded + accountTimes).max()
    }

    func tightestActivePercent(now: Date = Date(), coreFilter: String? = nil) -> Double? {
        let accounts: [AccountUsage] =
            if let coreFilter {
                byHost[coreFilter] ?? []
            } else {
                byHost.values.flatMap { $0 }
            }
        var maxUsed: Double?
        for account in accounts where account.signedIn {
            let stale = LimitsFormat.isStale(account, now: now)
            for window in account.usage?.windows ?? [] {
                let used = LimitsFormat.effectiveUsedPercent(window, now: now, stale: stale)
                if let current = maxUsed {
                    if used > current { maxUsed = used }
                } else {
                    maxUsed = used
                }
            }
        }
        return maxUsed
    }

    func signalAt(now: Date = Date(), coreFilter: String? = nil) -> LimitSignal {
        LimitsFormat.signal(for: tightestActivePercent(now: now, coreFilter: coreFilter) ?? 0)
    }

    func refreshIfDue(coreFilter: String? = nil) async {
        let now = Date()
        let targets = Hub.shared.openConnections.filter { core, _ in
            if let coreFilter, core != coreFilter { return false }
            let elapsed = now.timeIntervalSince(lastAttempt[core] ?? .distantPast)
            return elapsed >= Self.refreshInterval || byHost[core] == nil
        }
        guard !targets.isEmpty else { return }
        for (core, _) in targets { lastAttempt[core] = now }
        await fetch(targets: targets, liveRefresh: false, now: now, markRefreshing: false)
    }

    func refreshNow(coreFilter: String? = nil) async {
        let now = Date()
        let targets = Hub.shared.openConnections.filter { core, _ in
            coreFilter == nil || core == coreFilter
        }
        guard !targets.isEmpty else {
            refreshing = false
            return
        }
        for (core, _) in targets { lastAttempt[core] = now }
        await fetch(targets: targets, liveRefresh: true, now: now, markRefreshing: true)
    }

    func useReset(core: String, launcher: String, kindId: String?) async {
        let key = Self.resetKey(core: core, launcher: launcher, kindId: kindId)
        guard let connection = Hub.shared.openConnections.first(where: { $0.core == core })?.connection else {
            resettingKey = nil
            feedback = LimitResetFeedback(key: key, message: "Host offline.", isError: true)
            return
        }

        resettingKey = key
        feedback = nil
        do {
            let used = try await connection.call(
                PhoneCall.UseAgentReset.self,
                UsingReset(launcher: launcher, kind: kindId)
            )
            resettingKey = nil
            switch used.outcome {
            case .reset:
                feedback = LimitResetFeedback(key: key, message: "Quota reset.", isError: false)
                await refreshNow(coreFilter: core)
            case .nothingToReset:
                feedback = LimitResetFeedback(key: key, message: "Nothing to reset yet.", isError: false)
            case .noReset:
                feedback = LimitResetFeedback(key: key, message: "No resets left.", isError: true)
            case .unknown:
                feedback = LimitResetFeedback(key: key, message: "Updated.", isError: false)
            }
        } catch {
            resettingKey = nil
            feedback = LimitResetFeedback(key: key, message: "Couldn't use reset.", isError: true)
        }
    }

    func clearFeedback() {
        feedback = nil
    }

    func forgetHost(_ core: String) {
        lastAttempt[core] = nil
        byHost[core] = nil
        readAtByHost[core] = nil
    }

    func forget() {
        lastAttempt = [:]
        byHost = [:]
        readAtByHost = [:]
        refreshing = false
        resettingKey = nil
        feedback = nil
        problem = nil
    }

    private func fetch(
        targets: [(core: String, connection: Connection)],
        liveRefresh: Bool,
        now: Date,
        markRefreshing: Bool
    ) async {
        if markRefreshing {
            refreshing = true
            problem = nil
        }

        let fullCores = Set(Hub.shared.devices.filter { $0.access == .full }.map(\.core))
        var successes = 0
        var firstError: String?

        await withTaskGroup(of: (String, Result<[AccountUsage], Error>).self) { group in
            for (core, connection) in targets {
                let useLive = liveRefresh && fullCores.contains(core)
                group.addTask {
                    if useLive {
                        if let live = try? await connection.call(PhoneCall.ReadAgentUsages.self, NoParams()) {
                            return (core, .success(live))
                        }
                    }
                    do {
                        let cached = try await connection.call(PhoneCall.AgentUsages.self, NoParams())
                        return (core, .success(cached))
                    } catch {
                        return (core, .failure(error))
                    }
                }
            }

            for await (core, result) in group {
                switch result {
                case .success(let list):
                    byHost[core] = list
                    readAtByHost[core] = now
                    successes += 1
                case .failure(let error):
                    if firstError == nil {
                        firstError = "Couldn't read limits."
                    }
                    print("sikemux: could not read the plan limits of \(core.prefix(8)): \(error)")
                }
            }
        }

        if markRefreshing {
            refreshing = false
            problem = successes == 0 ? firstError : nil
        }
        if successes > 0 {
            Glances.usagesUpdated()
        }
    }
}

extension UsageResetAt {
    var date: Date? {
        switch self {
        case .unix(let seconds): Date(timeIntervalSince1970: Double(seconds))
        case .iso(let text): Format.date(iso: text)
        }
    }
}
