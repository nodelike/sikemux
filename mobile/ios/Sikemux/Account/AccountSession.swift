import Foundation
import Network
import Observation

/// How far adding this phone to the account has got, so a screen can say why it stopped.
enum AccountStatus: Equatable, Sendable {
    case registering
    case registered
    case pendingApproval(message: String)
    case failed(problem: String, retrying: Bool)
    case deleting(deletesAt: String)
}

/// Why this phone signed out: removed from the account, the account deleted elsewhere, or deleted here.
enum Farewell {
    case removed, deleted, deletedHere
}

/// Puts this phone on the account while signed in, and keeps it connected while the app is in front: registration,
/// then the live connection, which the server only takes from a phone on the account. A failed registration tries
/// again with backoff while the app is in front, and at once when it comes back to the front or the network returns.
@MainActor @Observable
final class AccountSession {
    static let shared = AccountSession()

    /// Nil while signed out.
    private(set) var status: AccountStatus?
    /// Said once on the way out, before Welcome.
    var farewell: Farewell?
    /// A device that just joined the account, for the person to keep or take off (ADR 0018).
    var newDevice: WireDevice?
    /// Why taking that device off failed.
    var removeProblem: String?

    @ObservationIgnored private var userId: String?
    @ObservationIgnored private var live: LiveAccount?
    @ObservationIgnored private var registered = false
    @ObservationIgnored private var registering = false
    @ObservationIgnored private var front = true
    @ObservationIgnored private var attempt = 0
    @ObservationIgnored private var retrying: Task<Void, Never>?
    @ObservationIgnored private let path = NWPathMonitor()
    @ObservationIgnored private var wasOnline = true

    private init() {
        path.pathUpdateHandler = { [weak self] update in
            let online = update.status == .satisfied
            Task { @MainActor in self?.network(online) }
        }
        path.start(queue: .main)
    }

    /// Exponential backoff with half of it random, so clients that lost the server together do not return together.
    nonisolated static func backoff(_ attempt: Int) -> TimeInterval {
        let ceiling = min(60, pow(2, Double(attempt)))
        return ceiling / 2 + ceiling / 2 * Double.random(in: 0..<1)
    }

    /// Follows who is signed in: starts the sequence for a new account, ends it on signing out.
    func follow(_ userId: String?) {
        guard userId != self.userId else { return }
        end()
        self.userId = userId
        HostJoins.shared.follow(userId)
        guard userId != nil else { return Fold.shared.follow(nil) }
        #if DEBUG
            if let cloud = ShowcaseServers.current?.cloud {
                status = AccountStatus(showcase: cloud.state)
                registered = true
                AccountHosts.shared.pretend(Showcase.current?.paired ?? [])
                Fold.shared.follow(userId)
                return Fold.shared.open()
            }
        #endif
        live = LiveAccount(
            handlers: .init(
                hostsChanged: { AccountHosts.shared.read() },
                stashChanged: { StashStore.shared.changed() },
                deviceAdded: { key in Task { await AccountSession.shared.askAbout(key) } },
                ready: { AccountHosts.shared.retry() },
                lost: { AccountHosts.shared.read() },
                gone: { reason in
                    Task { await Leave.signOutHere(farewell: reason.farewell, confirmed: true) }
                }
            ))
        AccountHosts.shared.read()
        Fold.shared.follow(userId)
    }

    /// Adds this phone to the account once the fold gate lets the account in.
    func admit() {
        guard userId != nil, !registered, !registering else { return }
        register()
    }

    func foreground() {
        front = true
        HostJoins.shared.joinNew()
        if registered { live?.start() } else { retryNow() }
    }

    func background() {
        front = false
        retrying?.cancel()
        live?.stop()
    }

    /// Tries adding this phone to the account again now, as the person asked.
    func retryNow() {
        guard userId != nil, Fold.shared.gate == .open, !registered, !registering else { return }
        attempt = 0
        register()
    }

    private func network(_ online: Bool) {
        defer { wasOnline = online }
        guard online, !wasOnline else { return }
        ServerRegistry.shared.networkBackAll()
        guard userId != nil else { return }
        if !registered { return retryNow() }
        live?.nudge()
        AccountHosts.shared.retry()
    }

    private func end() {
        retrying?.cancel()
        live?.stop()
        live = nil
        registered = false
        registering = false
        attempt = 0
        status = nil
        newDevice = nil
        AccountHosts.shared.clear()
    }

    private func register() {
        guard let userId, Fold.shared.gate == .open, !registering else { return }
        retrying?.cancel()
        registering = true
        if attempt == 0 || status == nil { status = .registering }
        Task {
            do {
                try await Fold.shared.askBeforeJoining(userId)
                let phone = try await AccountCalls.registerPhone(userId: userId)
                registering = false
                guard self.userId == userId else { return }
                registered = true
                status = .registered
                if front { live?.start() }
                await Notify.shared.phoneAdded(at: phone.createdAt)
            } catch {
                registering = false
                guard self.userId == userId else { return }
                if error is Fold.Asking || error is CancellationError {
                    status = nil
                    return
                }
                if let deleting = error as? AccountDeleting {
                    status = .deleting(deletesAt: deleting.deletesAt)
                    return
                }
                let problem = error as? ApiProblem
                if problem?.code == .addressProven { return later { Fold.shared.askAgain() } }
                if problem?.code == .devicePendingApproval {
                    status = .pendingApproval(message: problem!.message)
                    return
                }
                let retryable = problem == nil || problem!.unreachable || problem!.status == 429
                status = .failed(problem: Sikemux.problem(error), retrying: retryable)
                guard retryable else { return }
                later { self.register() }
            }
        }
    }

    /// Runs `step` after the backoff, while the app is in front; coming back to the front tries again at once.
    private func later(_ step: @escaping @MainActor () -> Void) {
        guard front else { return }
        let wait = Self.backoff(attempt)
        attempt += 1
        retrying = Task {
            try? await Task.sleep(for: .seconds(wait))
            if !Task.isCancelled { step() }
        }
    }

    func remove(_ device: WireDevice) {
        Task {
            do {
                try await AccountCalls.removeDevice(device.key)
            } catch {
                removeProblem = Sikemux.problem(error)
            }
        }
    }

    private func askAbout(_ key: String) async {
        do {
            newDevice = try await AccountCalls.device(key)
        } catch {
            print("sikemux: could not read the device new to the account: \(error)")
        }
    }
}

extension RevokeReason {
    /// Signing out on this phone needs no explanation; anything else does.
    var farewell: Farewell? {
        switch self {
        case .removed: .removed
        case .accountDeleted: .deleted
        case .signedOut, .unknown: nil
        }
    }
}

/// The hosts across signed-in accounts, read on signing in and again whenever a live connection hears one change.
@MainActor @Observable
final class AccountHosts {
    static let shared = AccountHosts()

    private(set) var hosts: [WireDevice] = []
    /// Cloud hosts only, before merging additional self-hosted server planes.
    private(set) var cloudHosts: [WireDevice] = []
    /// A server has answered since signing in.
    private(set) var loaded = false
    /// Why the last read failed, while it has.
    var problem: String? { cloudProblem ?? (loaded ? nil : externalProblem) }
    private(set) var cloudProblem: String?
    @ObservationIgnored private var reading = 0
    private(set) var cloudLoaded = false
    private var externalProblem: String?
    @ObservationIgnored private var externalLoaded = false
    @ObservationIgnored private var externalHosts: [WireDevice] = []

    @discardableResult
    func read() -> Task<Void, Never> {
        reading += 1
        let current = reading
        return Task {
            do {
                let found = try await AccountCalls.hosts()
                guard current == reading else { return }
                cloudHosts = found
                cloudLoaded = true
                cloudProblem = nil
                recompute()
                ServerRegistry.shared.syncSnapshot()
                HostJoins.shared.joinNew()
            } catch {
                guard current == reading else { return }
                cloudProblem = Sikemux.problem(error)
            }
        }
    }

    /// Reads the hosts again, unless the last read worked; the live connection keeps a good list current.
    func retry() {
        if !cloudLoaded || cloudProblem != nil { read() }
    }

    #if DEBUG
        func pretend(_ paired: [PairedDevice]) {
            cloudHosts = paired.filter { $0.owningServerId == .cloud }.map {
                WireDevice(
                    key: $0.core, role: .host, name: $0.displayName, platform: .macos,
                    createdAt: "2026-11-01T09:00:00.000Z")
            }
            cloudLoaded = true
            recompute()
            ServerRegistry.shared.syncSnapshot()
        }
    #endif

    /// Merges hosts from additional self-hosted `ServerRegistry` planes so existing screens see every host.
    func setExternalHosts(of planes: [ServerPlane]) {
        externalHosts = planes.flatMap(\.hosts)
        externalLoaded = planes.contains(where: \.hostsLoaded)
        externalProblem = planes.lazy.compactMap(\.hostsProblem).first
        recompute()
    }

    fileprivate func clear() {
        reading += 1
        cloudHosts = []
        cloudLoaded = false
        cloudProblem = nil
        recompute()
        ServerRegistry.shared.syncSnapshot()
    }

    private func recompute() {
        var seen = Set<String>()
        var merged: [WireDevice] = []
        for host in cloudHosts + externalHosts where seen.insert(host.key).inserted {
            merged.append(host)
        }
        hosts = merged
        loaded = cloudLoaded || externalLoaded
    }
}

/// The phone's half of leaving the account.
@MainActor
enum Leave {
    private static var leaving: Task<Void, Never>?

    /// Forgets every paired host, asking each one it can reach to unpair it, then signs out of Clerk. Without
    /// `confirmed`, the server may still have this phone, so it comes back as a new device. Two callers at once share
    /// one run.
    static func signOutHere(farewell: Farewell? = nil, confirmed: Bool) async {
        if let farewell, !(AccountSession.shared.farewell == .deletedHere && farewell == .deleted) {
            AccountSession.shared.farewell = farewell
        }
        if let leaving { return await leaving.value }
        let run = Task {
            AccountSession.shared.follow(nil)
            let others = ServerRegistry.shared.planes.contains { !$0.isCloud && $0.hasAccount }
            if others {
                await Notify.shared.forget(serverId: .cloud)
                StashShared.setKey(nil, serverId: ServerId.cloud.rawValue)
            } else {
                await forgetPhone()
            }
            await withTaskGroup(of: Void.self) { group in
                for device in Hub.shared.devices where device.owningServerId.isCloud {
                    group.addTask { await Hub.shared.forget(device.core) }
                }
            }
            LiveAccount.forgetCursor(for: .cloud)
            if !confirmed { await Identity.shared.rotateKey() }
            await Account.shared.signOut()
            ServerRegistry.shared.syncSnapshot()
            if others {
                ShareExtension.signIn()
            } else {
                Router.shared.root()
            }
        }
        leaving = run
        await run.value
        leaving = nil
    }

    /// Forgets what the phone keeps for whoever uses it, as the last account on it leaves.
    static func forgetPhone() async {
        await Notify.shared.forget()
        ShareExtension.signOut()
        Glances.signOut()
        StashStore.shared.forget()
        await Lock.shared.turnOff()
    }

    /// Takes this phone off the account first, so hosts hear of it, then leaves. Throws when the server could not
    /// confirm, so the person can choose to leave anyway.
    static func signOut() async throws {
        try await Notify.shared.stopPush()
        try await AccountCalls.removePhone()
        await signOutHere(confirmed: true)
    }
}
