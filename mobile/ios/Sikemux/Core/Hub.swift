import Foundation
import Network
import OSLog
import Observation
import SikemuxCore
import UIKit

/// What changed in a chat, as the host numbered it: a list of the core's `ChatChange` as JSON.
struct ChatDelivery: Sendable {
    let agentId: String
    let seq: UInt64
    let changesJson: String
}

/// Which side needs a newer Sikemux before the two can talk.
enum Outdated: Equatable {
    case host, phone
}

/// One paired host as the phone holds it: its connection while one is open, and everything it last sent.
@MainActor @Observable
final class HostLive {
    enum Status: Equatable {
        /// `problem` is why the last try failed, while the phone tries again.
        case connecting(problem: String?)
        case open
        case closed(problem: String, blocked: Blocked? = nil)
    }

    /// Why a closed host stays closed until someone acts.
    enum Blocked: Equatable {
        /// The host no longer knows this phone; only forgetting it and joining again helps.
        case unpaired
        case outdated(Outdated)
    }

    let core: String
    fileprivate(set) var status: Status = .connecting(problem: nil)
    /// True during a brief silent reconnect before the UI should surface reconnecting banners or dimming.
    fileprivate(set) var quietReconnect = false
    /// Everything the phone shows of the host, as it last sent it; kept after the connection ends.
    fileprivate(set) var view: DeviceView?
    /// Latest real view received from the host before optimistic overlays.
    @ObservationIgnored fileprivate var rawView: DeviceView?
    @ObservationIgnored fileprivate var overlays: [ViewOverlay] = []
    /// The agents the host can run, which every screen names and draws agents from.
    fileprivate(set) var catalog: [CatalogAgent] = []
    fileprivate(set) var host: HostInfo?
    @ObservationIgnored fileprivate(set) var connection: Connection?

    @ObservationIgnored fileprivate var watchers = 0
    /// Failed tries in a row, which sets how long the next one waits.
    @ObservationIgnored fileprivate var attempt = 0
    @ObservationIgnored fileprivate var openedAt: Date?
    /// Last time the host was confirmed alive on the open connection.
    @ObservationIgnored fileprivate var lastActivityAt: Date?
    /// When the current stretch of trying to reach this host began.
    @ObservationIgnored fileprivate var tryingSince: Date?
    /// True while a liveness probe is in flight on this host's open connection.
    @ObservationIgnored fileprivate var probing = false
    @ObservationIgnored fileprivate var failure: String?
    @ObservationIgnored fileprivate var current: ListenerBox?
    @ObservationIgnored fileprivate var retrying: Task<Void, Never>?
    @ObservationIgnored fileprivate var lingering: Task<Void, Never>?
    @ObservationIgnored fileprivate var quietTimer: Task<Void, Never>?
    @ObservationIgnored fileprivate var chats: [UUID: @MainActor ([ChatDelivery]) -> Void] = [:]
    /// No view has come on this connection yet; its first may settle cards that arrived while the phone was away.
    @ObservationIgnored fileprivate var awaitingView = true

    init(core: String) { self.core = core }

    var isOpen: Bool { status == .open }

    /// The host no longer knows this phone, or speaks another version; it stays so until someone acts.
    var settled: Bool {
        if case .closed(_, let blocked) = status { return blocked != nil }
        return false
    }
}

struct ViewOverlay {
    let id: Int
    let transform: (DeviceView) -> DeviceView
    var settled: Bool = false
}

struct HostOverlayHandle {
    let settle: @MainActor () -> Void
    let rollback: @MainActor () -> Void
}

/// Resolves per-server device identity and relay directory planes for `Hub` without coupling Core to Account.
@MainActor
protocol ServerDeviceResolver: AnyObject {
    func identity(for serverId: ServerId) -> Identity
    func network(for serverId: ServerId) -> Network
    var allIdentities: [Identity] { get }
    var allNetworks: [Network] { get }
}

/// The paired hosts and a live connection to each one a screen is watching. The core pushes its `DeviceView`
/// whenever it changes; nothing here polls.
@MainActor @Observable
final class Hub {
    static let shared = Hub()

    private static let log = Logger(subsystem: "com.nodelike.sikemux", category: "hub")
    /// A host nobody is looking at keeps its connection this long, for a quick return.
    private static let linger: Duration = .seconds(30)
    private static let retryWaits: [Double] = [0.25, 0.75, 1.5, 3, 6, 12]
    /// A connection that lasted this long dropped by chance; one that drops sooner counts as another failed try.
    private static let steady: TimeInterval = 20
    /// How long a host reads as connecting or reconnecting before showing as unreachable.
    private static let reachGrace: TimeInterval = 15
    /// A host that does not answer the unpair in this time is forgotten on the phone anyway.
    private static let unpairWait: Duration = .seconds(3)
    /// Glancing at another app keeps the connections; staying away longer lets them go.
    private static let awayAfter: TimeInterval = 120
    /// Back in front or after a network change, a connection that cannot answer in this time is replaced.
    private static let probeWait: Duration = .seconds(5)
    /// Brief silent reconnects stay invisible in the UI until this grace window passes.
    private static let reconnectUiGrace: TimeInterval = 1.8
    /// A try that has not ended by now is given up and tried again; sits above the core's 6+15s redial.
    private static let attemptWait: Duration = .seconds(25)
    private static let damagedProblem =
        String(
            localized: "The list of paired hosts couldn't be read, so it was started again. Connect your hosts again.")

    private(set) var devices: [PairedDevice] = []
    private(set) var loaded = false
    private(set) var problem: String?
    /// Multi-server device & relay resolver; nil falls back to Cloud (`Identity.shared` / `Network.shared`).
    @ObservationIgnored var deviceResolver: (any ServerDeviceResolver)?

    private func serverId(for core: String) -> ServerId {
        device(core)?.owningServerId ?? .cloud
    }

    private func identity(for core: String) -> Identity {
        let id = serverId(for: core)
        return deviceResolver?.identity(for: id) ?? Identity.shared
    }

    private var allIdentities: [Identity] {
        deviceResolver?.allIdentities ?? [Identity.shared]
    }

    private var allNetworks: [Network] {
        deviceResolver?.allNetworks ?? [Network.shared]
    }

    private var hosts: [String: HostLive] = [:]
    private var nextOverlayId = 0
    /// Hosts left for good; a screen still open on one must not reconnect to it.
    private var forgotten: Set<String> = []
    private var away = false
    private var backgrounded = false
    private var leftAt = Date.distantPast
    private var leaving: Task<Void, Never>?
    private let path = NWPathMonitor()
    private var lastPath: String?

    private init() {
        let center = NotificationCenter.default
        center.addObserver(forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: .main) { _ in
            MainActor.assumeIsolated { Hub.shared.wentAway() }
        }
        center.addObserver(forName: UIApplication.didBecomeActiveNotification, object: nil, queue: .main) { _ in
            MainActor.assumeIsolated { Hub.shared.cameBack() }
        }
        path.pathUpdateHandler = { update in
            let status = update.status
            let interfaces = update.availableInterfaces.map(\.name).sorted().joined(separator: ",")
            let key = "\(status):\(interfaces)"
            Task { @MainActor in Hub.shared.networkChanged(status, key: key) }
        }
        path.start(queue: .global(qos: .utility))
    }

    // MARK: Paired hosts

    func reloadDevices() async {
        let store = PairedStore.shared
        devices = await store.all()
        #if DEBUG
            if let showcase = Showcase.current { devices = showcase.paired }
        #endif
        problem = await store.damaged ? Self.damagedProblem : nil
        loaded = true
        for device in devices { ChatSession.resumePending(for: device.core) }
        HostJoins.shared.joinNew()
    }

    /// Reads the list of paired hosts from disk again, clearing the problem it showed if it now reads cleanly.
    func readDevicesAgain() async {
        await PairedStore.shared.readAgain()
        await reloadDevices()
    }

    func device(_ core: String) -> PairedDevice? {
        devices.first { $0.core == core }
    }

    func remember(_ device: PairedDevice) async {
        await PairedStore.shared.remember(device)
        await reloadDevices()
    }

    func update(_ core: String, _ edit: @Sendable (inout PairedDevice) -> Void) async {
        devices = devices.map { device in
            guard device.core == core else { return device }
            var changed = device
            edit(&changed)
            return changed
        }
        await PairedStore.shared.update(core, edit)
        await reloadDevices()
    }

    /// Updates a paired host field synchronously in memory and persists asynchronously.
    func updateOptimistic(_ core: String, _ edit: @escaping @Sendable (inout PairedDevice) -> Void) {
        devices = devices.map { device in
            guard device.core == core else { return device }
            var changed = device
            edit(&changed)
            return changed
        }
        #if DEBUG
            if Showcase.current != nil { return }
        #endif
        Task {
            await PairedStore.shared.update(core, edit)
            await reloadDevices()
        }
    }

    private func projectView(_ found: HostLive) -> DeviceView? {
        guard var current = found.rawView else { return nil }
        for overlay in found.overlays { current = overlay.transform(current) }
        return current
    }

    /// Applies an optimistic transform to a host's view immediately; settles on next real view or rolls back on failure.
    func applyOverlay(core: String, transform: @escaping (DeviceView) -> DeviceView) -> HostOverlayHandle {
        let found = live(core)
        nextOverlayId += 1
        let id = nextOverlayId
        found.overlays.append(ViewOverlay(id: id, transform: transform))
        if let projected = projectView(found), projected != found.view {
            found.view = projected
        }
        var done = false
        return HostOverlayHandle(
            settle: { [weak found] in
                guard !done, let found else { return }
                done = true
                if let index = found.overlays.firstIndex(where: { $0.id == id }) {
                    found.overlays[index].settled = true
                }
            },
            rollback: { [weak self, weak found] in
                guard !done, let self, let found else { return }
                done = true
                found.overlays.removeAll { $0.id == id }
                let next = self.projectView(found)
                if next != found.view { found.view = next }
            }
        )
    }

    // MARK: Live hosts

    /// One host's live state, made on first use. A forgotten host's is never kept, so nothing brings it back.
    func live(_ core: String) -> HostLive {
        if let found = hosts[core] { return found }
        let made = HostLive(core: core)
        if forgotten.contains(core) {
            setStatus(made, .closed(problem: String(localized: "Forgotten.")))
        } else {
            made.quietReconnect = true
            hosts[core] = made
            Task { [weak self, weak made] in
                let loaded = await KeptView.shared.loadAsync(core)
                guard let self, let made, !self.forgotten.contains(core), self.hosts[core] === made,
                    made.rawView == nil, made.view == nil, let loaded
                else { return }
                made.rawView = loaded
                made.view = self.projectView(made)
            }
        }
        return made
    }

    private func setStatus(_ found: HostLive, _ status: HostLive.Status) {
        found.status = status
        if case .connecting(let problem) = status, problem == nil {
            let elapsed = found.tryingSince.map { Date().timeIntervalSince($0) } ?? 0
            let remaining = Self.reconnectUiGrace - elapsed
            if remaining > 0 {
                found.quietReconnect = true
                if found.quietTimer == nil {
                    found.quietTimer = Task { [weak found] in
                        try? await Task.sleep(for: .seconds(remaining))
                        guard let found, !Task.isCancelled else { return }
                        found.quietTimer = nil
                        found.quietReconnect = false
                    }
                }
                return
            }
        }
        found.quietTimer?.cancel()
        found.quietTimer = nil
        found.quietReconnect = false
    }

    /// The hosts this phone holds a connection to now.
    var openConnections: [(core: String, connection: Connection)] {
        hosts.compactMap { core, live in live.connection.map { (core, $0) } }
    }

    /// Keeps a host connected until the returned watch is ended; screens hold one while they show.
    func watch(_ core: String) -> HostWatch {
        let found = live(core)
        found.watchers += 1
        found.lingering?.cancel()
        if found.status != .open && !found.settled {
            if found.tryingSince == nil { found.tryingSince = Date() }
            open(core)
        }
        return HostWatch { [weak self, weak found] in
            guard let found else { return }
            self?.unwatch(found)
        }
    }

    private func unwatch(_ found: HostLive) {
        guard found.watchers > 0 else { return }
        found.watchers -= 1
        guard found.watchers == 0, hosts[found.core] === found else { return }
        found.lingering = Task { [weak self, weak found] in
            try? await Task.sleep(for: Self.linger)
            guard let self, let found, !Task.isCancelled, found.watchers == 0, self.hosts[found.core] === found else {
                return
            }
            self.close(found, reason: String(localized: "Not in use."))
        }
    }

    /// The server's endpoint may only be torn down when no host on that same server plane is live or probing.
    private func canRefreshEndpoint(for serverId: ServerId, excluding: Set<String> = []) -> Bool {
        !hosts.values.contains {
            !excluding.contains($0.core)
                && self.serverId(for: $0.core) == serverId
                && ($0.status == .open || $0.probing)
        }
    }

    /// Gives up any try under way and starts a fresh one now.
    func retry(_ core: String) {
        let found = live(core)
        found.retrying?.cancel()
        found.attempt = 0
        found.tryingSince = Date()
        let owner = serverId(for: core)
        let ownerIdentity = identity(for: core)
        if canRefreshEndpoint(for: owner, excluding: [core]) {
            ownerIdentity.refreshDevice()
        } else {
            ownerIdentity.notifyNetworkChange()
        }
        open(core, again: true)
    }

    /// A host this phone just joined again: forgotten no longer, and worth trying however it last turned it away.
    func rejoined(_ core: String) {
        forgotten.remove(core)
        let found = live(core)
        guard found.status != .open else { return }
        found.attempt = 0
        found.tryingSince = Date()
        if found.watchers > 0 { open(core) } else { setStatus(found, .connecting(problem: nil)) }
    }

    /// Leaves a host for good: tells it to unpair this phone while it can, then drops the connection and the host.
    /// `beforeUnpair` runs first with the open connection, so the phone can withdraw what it gave the host.
    func forget(_ core: String, beforeUnpair: (@Sendable (Connection) async -> Void)? = nil) async {
        forgotten.insert(core)
        let found = hosts[core]
        if let connection = found?.connection {
            _ = await raceTimeout(for: Self.unpairWait) {
                await Notify.shared.withdrawKey(core, connection)
                await beforeUnpair?(connection)
                try? await connection.unpair()
            }
        }
        if let found {
            release(found)
            setStatus(found, .closed(problem: String(localized: "Forgotten.")))
        }
        hosts[core] = nil
        KeptView.shared.forget(core)
        HostArtifacts.forget(core)
        ChatSession.forgetHost(core)
        Keys().remove(host: core)
        Cards.dismiss(host: core)
        await PairedStore.shared.forget(core)
        await reloadDevices()
    }

    /// A chat's events from this host, in the batches they arrived in, until the returned watch is ended.
    func onChatEvents(_ core: String, _ listen: @escaping @MainActor ([ChatDelivery]) -> Void) -> HostWatch {
        let found = live(core)
        let id = UUID()
        found.chats[id] = listen
        return HostWatch { found.chats[id] = nil }
    }

    // MARK: Connecting

    private func inGrace(_ found: HostLive) -> Bool {
        guard let since = found.tryingSince else { return false }
        return Date().timeIntervalSince(since) < Self.reachGrace
    }

    /// Starts a try unless one is under way; `again` gives up the one under way first.
    private func open(_ core: String, again: Bool = false) {
        let found = live(core)
        guard !forgotten.contains(core), !away, !backgrounded, found.status != .open, found.current == nil || again
        else { return }
        found.retrying?.cancel()
        if found.tryingSince == nil { found.tryingSince = Date() }
        setStatus(found, .connecting(problem: inGrace(found) ? nil : found.failure))
        let box = ListenerBox(core: found.core)
        found.current = box
        Task { [weak self] in
            try? await Task.sleep(for: Self.attemptWait)
            guard let self, found.current === box, found.connection == nil else { return }
            Self.log.info("host \(String(found.core.prefix(8)), privacy: .public) dial stalled")
            drop(found, reason: String(localized: "The host did not answer in time."))
            let owner = serverId(for: found.core)
            if canRefreshEndpoint(for: owner, excluding: [found.core]) {
                identity(for: found.core).refreshDevice()
            }
        }
        Task { [weak self] in await self?.connect(found, box) }
    }

    private func connect(_ found: HostLive, _ box: ListenerBox) async {
        let connection: Connection
        do {
            #if DEBUG
                if let showcase = Showcase.current {
                    connection = ShowcaseConnection(showcase, listener: box)
                } else {
                    connection = try await identity(for: found.core).device().connect(core: found.core, listener: box)
                }
            #else
                connection = try await identity(for: found.core).device().connect(core: found.core, listener: box)
            #endif
        } catch {
            if found.current === box { drop(found, reason: Sikemux.problem(error), error: error) }
            return
        }
        guard found.current === box, found.watchers > 0, !forgotten.contains(found.core), !away, !backgrounded else {
            connection.close()
            if found.current === box {
                found.current = nil
                setStatus(found, .closed(problem: String(localized: "Not in use.")))
            }
            return
        }
        let now = Date()
        found.openedAt = now
        found.lastActivityAt = now
        found.tryingSince = nil
        found.failure = nil
        found.connection = connection
        setStatus(found, .open)
        found.awaitingView = true
        if found.view != nil { Glances.changed() }
        ChatSession.hostOpened(core: found.core, connection: connection)
        Task { await Notify.shared.shareKey(found.core, connection) }
        if UIApplication.shared.applicationState != .active {
            Task { try? await connection.setForeground(foreground: false) }
        }
        readCatalog(found, connection)
        HostArtifacts.of(found.core).prefetch()
        Task { await readHost(found, connection) }
    }

    /// Takes the agents the host can run. A transient failure is retried up to 5 times with backoff.
    private func readCatalog(_ found: HostLive, _ connection: Connection) {
        Task {
            var wait: Duration = .seconds(1)
            for attempt in 0...5 {
                do {
                    found.catalog = try await connection.call(PhoneCall.AgentCatalog.self, NoParams())
                    return
                } catch MobileError.Refused, MobileError.Unpaired {
                    return
                } catch {
                    print("sikemux: could not read the host's agents: \(error)")
                }
                if attempt == 5 { return }
                try? await Task.sleep(for: wait)
                guard found.connection === connection else { return }
                wait = min(wait * 2, .seconds(30))
            }
        }
    }

    private func readHost(_ found: HostLive, _ connection: Connection) async {
        ChatDetailStore.shared.sync(from: connection)
        VoiceStore.shared.sync(from: connection)
        guard let json = try? await connection.host(),
            let host = try? JSONDecoder().decode(HostInfo.self, from: Data(json.utf8))
        else { return }
        found.host = host
        let known = device(found.core)
        let access = host.access ?? known?.access
        let hostKind = host.kind.flatMap { $0 == .unknown ? nil : $0 } ?? known?.hostKind
        guard
            known?.model != host.model || known?.channel != host.channel || known?.version != host.version
                || known?.access != access || known?.hostKind != hostKind
        else { return }
        await update(found.core) {
            if let access { $0.access = access }
            $0.model = host.model
            $0.hostKind = hostKind
            $0.channel = host.channel
            $0.version = host.version
        }
    }

    fileprivate func deliver(_ box: ListenerBox, chats: [ChatDelivery], view: DeviceView?, viewFailed: Bool = false) {
        guard let found = hosts[box.core], found.current === box else { return }
        found.lastActivityAt = Date()
        if !chats.isEmpty {
            for listen in found.chats.values { listen(chats) }
        }
        if viewFailed {
            drop(
                found,
                reason: String(localized: "Update this app to connect."),
                error: MobileError.Outdated(macIsOlder: false)
            )
            return
        }
        guard let view else { return }
        Cards.reconcile(host: found.core, view: view, fresh: found.awaitingView)
        found.awaitingView = false
        ShareExtension.changed()
        Glances.changed()
        let rawChanged = found.rawView != view
        let hadSettled = found.overlays.contains { $0.settled }
        if hadSettled { found.overlays.removeAll { $0.settled } }
        found.rawView = view
        let projected = projectView(found)
        if projected != found.view { found.view = projected }
        if rawChanged { KeptView.shared.save(found.core, view: view) }
        if let viewKind = view.hostKind, viewKind != .unknown, device(found.core)?.hostKind != viewKind {
            let core = found.core
            Task { await update(core) { $0.hostKind = viewKind } }
        }
    }

    fileprivate func closed(_ box: ListenerBox) {
        guard let found = hosts[box.core], found.current === box, found.status == .open else { return }
        Self.log.info("host \(String(found.core.prefix(8)), privacy: .public) connection closed")
        drop(found, reason: String(localized: "The connection closed."))
    }

    private func release(_ found: HostLive) {
        found.retrying?.cancel()
        found.lingering?.cancel()
        found.quietTimer?.cancel()
        found.quietTimer = nil
        found.current = nil
        found.probing = false
        if let connection = found.connection {
            connection.close()
            found.connection = nil
            if !forgotten.contains(found.core), let seen = found.lastActivityAt ?? found.openedAt {
                let seenMs = seen.timeIntervalSince1970 * 1000
                Task { await update(found.core) { $0.lastSeen = seenMs } }
            }
        }
        if let openedAt = found.openedAt, Date().timeIntervalSince(openedAt) >= Self.steady { found.attempt = 0 }
        found.openedAt = nil
        found.lastActivityAt = nil
    }

    private func drop(_ found: HostLive, reason: String, error: Error? = nil) {
        let wasOpen = found.status == .open
        release(found)
        if wasOpen { found.tryingSince = Date() }
        let blocked: HostLive.Blocked? =
            switch error as? MobileError {
            case .Unpaired: .unpaired
            case .Outdated(let macIsOlder): .outdated(macIsOlder ? .host : .phone)
            default: nil
            }
        if blocked == .unpaired {
            KeptView.shared.forget(found.core)
            HostArtifacts.forget(found.core)
            ChatSession.forgetHost(found.core)
            LimitsStore.shared.forgetHost(found.core)
            found.rawView = nil
            found.overlays.removeAll()
            found.view = nil
        } else if case .outdated = blocked {
            found.rawView = nil
            found.overlays.removeAll()
            found.view = nil
        }
        found.failure = reason
        let holding = blocked == nil && found.watchers > 0 && !away && !backgrounded && inGrace(found)
        setStatus(found, holding ? .connecting(problem: nil) : .closed(problem: reason, blocked: blocked))
        if !found.settled { scheduleRetry(found) }
    }

    private func scheduleRetry(_ found: HostLive) {
        guard found.watchers > 0, !away, !backgrounded else { return }
        let wait = Self.retryWaits[min(found.attempt, Self.retryWaits.count - 1)] * Double.random(in: 0.8...1.2)
        found.attempt += 1
        found.retrying = Task { [weak self] in
            try? await Task.sleep(for: .seconds(wait))
            guard !Task.isCancelled else { return }
            self?.open(found.core)
        }
    }

    private func close(_ found: HostLive, reason: String) {
        release(found)
        found.failure = nil
        found.tryingSince = nil
        setStatus(found, .closed(problem: reason))
    }

    /// Drops a connection that may be dead and makes a new one now, as on a fresh start.
    private func reconnect(_ found: HostLive, reason: String) {
        close(found, reason: reason)
        let owner = serverId(for: found.core)
        if canRefreshEndpoint(for: owner, excluding: [found.core]) {
            identity(for: found.core).refreshDevice()
        }
        found.attempt = 0
        found.tryingSince = Date()
        open(found.core, again: true)
    }

    // MARK: The app coming and going

    private func tellForeground(_ foreground: Bool) {
        for (_, connection) in openConnections {
            Task { try? await connection.setForeground(foreground: foreground) }
        }
    }

    private func wentAway() {
        tellForeground(false)
        KeptView.shared.flush()
        backgrounded = true
        leftAt = Date()
        for found in hosts.values { found.retrying?.cancel() }
        leaving?.cancel()
        leaving = Task { [weak self] in
            try? await Task.sleep(for: .seconds(Self.awayAfter))
            guard let self, !Task.isCancelled else { return }
            away = true
            for found in hosts.values {
                close(found, reason: String(localized: "Paused while the app is away."))
            }
            for id in allIdentities { id.goOffline() }
        }
    }

    private func cameBack() {
        guard backgrounded else { return }
        backgrounded = false
        leaving?.cancel()
        let elapsed = Date().timeIntervalSince(leftAt)
        let wasAway = away || elapsed > Self.awayAfter
        away = false
        Self.log.info("resume after \(Int(elapsed * 1000))ms (away=\(wasAway))")
        for net in allNetworks { net.askAgain() }
        if wasAway {
            for found in hosts.values where found.connection != nil {
                close(found, reason: String(localized: "Reconnecting."))
            }
            for id in allIdentities { id.refreshDevice() }
            for found in hosts.values {
                guard found.watchers > 0 else { continue }
                if case .closed(_, .unpaired) = found.status { continue }
                found.attempt = 0
                found.tryingSince = Date()
                open(found.core, again: true)
            }
            return
        }
        tellForeground(true)
        for id in allIdentities { id.notifyNetworkChange() }
        var toOpen: [HostLive] = []
        for found in hosts.values {
            if let connection = found.connection {
                check(found, connection, wait: Self.probeWait)
                continue
            }
            guard found.watchers > 0 else { continue }
            if case .closed(_, .unpaired) = found.status { continue }
            toOpen.append(found)
        }
        let excluded = Set(toOpen.map(\.core))
        for server in Set(toOpen.filter { $0.current != nil }.map { serverId(for: $0.core) }) {
            if canRefreshEndpoint(for: server, excluding: excluded) {
                (deviceResolver?.identity(for: server) ?? Identity.shared).refreshDevice()
            }
        }
        for found in toOpen {
            found.attempt = 0
            found.tryingSince = Date()
            open(found.core, again: true)
        }
    }

    private func networkChanged(_ status: NWPath.Status, key: String) {
        defer { lastPath = key }
        guard lastPath != nil, key != lastPath, status == .satisfied, !away, !backgrounded else { return }
        Self.log.info("network changed (\(key, privacy: .public))")
        for id in allIdentities { id.notifyNetworkChange() }
        var toOpen: [HostLive] = []
        for found in hosts.values {
            if let connection = found.connection {
                check(found, connection, wait: Self.probeWait)
            } else if found.watchers > 0, !found.settled {
                toOpen.append(found)
            }
        }
        let excluded = Set(toOpen.map(\.core))
        for server in Set(toOpen.map { serverId(for: $0.core) }) {
            if canRefreshEndpoint(for: server, excluding: excluded) {
                (deviceResolver?.identity(for: server) ?? Identity.shared).refreshDevice()
            }
        }
        for found in toOpen {
            found.attempt = 0
            open(found.core, again: true)
        }
    }

    /// Asks a connection to answer after resume or network change, and replaces it when it cannot.
    private func check(_ found: HostLive, _ connection: Connection, wait: Duration = Hub.probeWait) {
        guard connection.isOpen() else {
            reconnect(found, reason: String(localized: "The network changed."))
            return
        }
        guard !found.probing else { return }
        found.probing = true
        let startedAt = Date()
        Task {
            let answered = await raceTimeout(for: wait) { (try? await connection.host()) != nil } ?? false
            guard found.connection === connection else { return }
            found.probing = false
            if answered {
                found.lastActivityAt = Date()
            } else if let activity = found.lastActivityAt, activity >= startedAt {
                return
            } else {
                let prefix = String(found.core.prefix(8))
                Self.log.info("host \(prefix, privacy: .public) probe failed")
                reconnect(found, reason: String(localized: "The network changed."))
            }
        }
    }
}

/// Ends a watch when it is ended by hand or let go.
final class HostWatch {
    private var end: (@MainActor () -> Void)?

    init(_ end: @escaping @MainActor () -> Void) { self.end = end }

    @MainActor func cancel() {
        end?()
        end = nil
    }

    deinit {
        guard let end else { return }
        Task { @MainActor in end() }
    }
}

/// Hears one connection's events on the bridge's own thread, reads the views there, and hands them to the hub.
final class ListenerBox: CoreListener {
    let core: String

    init(core: String) { self.core = core }

    func events(events: [CoreEvent]) throws {
        var chats: [ChatDelivery] = []
        var viewJson: String?
        for event in events {
            switch event {
            case .chat(let agentId, let seq, let changesJson):
                chats.append(ChatDelivery(agentId: agentId, seq: seq, changesJson: changesJson))
            case .view(let json):
                viewJson = json
            }
        }
        var view: DeviceView?
        var viewFailed = false
        if let viewJson {
            do {
                view = try JSONDecoder().decode(DeviceView.self, from: Data(viewJson.utf8))
            } catch {
                viewFailed = true
                print("sikemux: could not read the host's view: \(error)")
            }
        }
        guard !chats.isEmpty || view != nil || viewFailed else { return }
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                Hub.shared.deliver(self, chats: chats, view: view, viewFailed: viewFailed)
            }
        }
    }

    func closed() throws {
        DispatchQueue.main.async {
            MainActor.assumeIsolated { Hub.shared.closed(self) }
        }
    }
}
