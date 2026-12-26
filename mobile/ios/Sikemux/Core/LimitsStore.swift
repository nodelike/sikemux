import Foundation
import Observation
import SikemuxCore

/// A reset the person asked for, from the press to the row that says it is done.
struct LimitReset: Equatable, Sendable {
    enum Stage: Equatable, Sendable {
        /// Seconds left to take it back.
        case held(Int)
        case sending, done
        case failed(String)
    }

    let account: String
    let kind: String
    /// The limit it refills; none when it starts every used-up one over.
    let what: String?
    var stage: Stage
}

/// Shared observable store for agent plan usages across connected hosts, reused by Home, LimitsSheet, and widgets.
@MainActor @Observable
final class LimitsStore {
    static let shared = LimitsStore()
    static let refreshInterval: TimeInterval = 5 * 60

    private(set) var byHost: [String: [AccountUsage]] = [:]
    private(set) var readAtByHost: [String: Date] = [:]
    private(set) var refreshing = false
    private(set) var reset: LimitReset?
    private(set) var problem: String?

    @ObservationIgnored private var lastAttempt: [String: Date] = [:]
    @ObservationIgnored private var resetTask: Task<Void, Never>?
    private static let holdSeconds = 5
    private static let doneShows = Duration.seconds(2.8)

    private init() {}

    func accounts(coreFilter: String?) -> [LimitAccount] {
        LimitsFormat.accounts(byHost: byHost, devices: Hub.shared.devices, host: coreFilter)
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

    /// Holds the reset for a few seconds in which it can be taken back, then sends it. It outlives the sheet.
    func hold(_ kind: ResetKind, of account: LimitAccount) {
        guard !resetBusy else { return }
        reset = LimitReset(
            account: account.id, kind: kind.label, what: account.refilled(by: kind), stage: .held(Self.holdSeconds))
        resetTask?.cancel()
        resetTask = Task {
            for left in (0..<Self.holdSeconds).reversed() {
                try? await Task.sleep(for: .seconds(1))
                guard !Task.isCancelled else { return }
                reset?.stage = left > 0 ? .held(left) : .sending
            }
            await send(kind, of: account)
        }
    }

    func undoReset() {
        guard case .held = reset?.stage else { return }
        resetTask?.cancel()
        reset = nil
    }

    var resetBusy: Bool {
        switch reset?.stage {
        case .held, .sending: true
        case .done, .failed, nil: false
        }
    }

    private func send(_ kind: ResetKind, of account: LimitAccount) async {
        let open = Hub.shared.openConnections.first { $0.core == account.core }
        guard let connection = open?.connection else {
            reset?.stage = .failed(String(localized: "The host is offline"))
            return
        }
        do {
            let used = try await connection.call(
                PhoneCall.UseAgentReset.self, UsingReset(launcher: account.usage.launcher, kind: kind.id))
            switch used.outcome {
            case .reset, .unknown:
                reset?.stage = .done
                Haptics.success()
                await refreshNow(coreFilter: account.core)
                try? await Task.sleep(for: Self.doneShows)
                if case .done = reset?.stage { reset = nil }
            case .nothingToReset: reset?.stage = .failed(String(localized: "Nothing to reset yet"))
            case .noReset: reset?.stage = .failed(String(localized: "No resets left"))
            }
        } catch {
            print("sikemux: could not use a reset: \(error)")
            reset?.stage = .failed(String(localized: "Could not use the reset"))
        }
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
        resetTask?.cancel()
        reset = nil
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
