import CryptoKit
import Foundation
import OSLog
import Observation
import SikemuxCore
import UIKit
import UserNotifications

private let log = Logger(subsystem: "com.nodelike.sikemux", category: "notify")

/// Whether the person wants notifications and whether the system lets the app show them; the account's copy of
/// this phone's push token; and the keys hosts seal cards with.
@MainActor @Observable
final class Notify {
    enum Choice: String {
        case on, off
    }

    static let shared = Notify()

    private static let choiceItem = "sikemux.notifications"
    private static let sentItem = "sikemux.push-token"
    /// What the phone asks every host for until it has its own settings screen.
    private static let prefs = NotifyPrefs(needsYou: true, finished: true, problems: true, when: .away, muted: [])
    /// APNs tokens can go quiet without changing; sending one again now and then keeps the server's copy fresh.
    private static let resend: TimeInterval = 30 * 24 * 60 * 60
    private static let tokenWait: Duration = .seconds(15)

    /// Nil until the person first chooses.
    private(set) var choice: Choice?
    /// Nil until the system has asked the person.
    private(set) var allowed: Bool?
    /// Asked once, after a host first lets a signed-in phone in.
    var offered = false
    /// Why Sikemux does not have this phone's token though notifications are on, so the switch does not read as working.
    private(set) var syncProblem: String?

    @ObservationIgnored private var unread = true
    @ObservationIgnored private var token: (id: UUID, continuation: CheckedContinuation<Data, Error>)?
    @ObservationIgnored private var syncing: Task<Void, Error>?

    private init() {
        recall()
        // A category is not Sendable; this one is only read, by the completion it is handed to.
        nonisolated(unsafe) let answers = Self.answers
        UNUserNotificationCenter.current().getNotificationCategories { held in
            let calls = CallPush.categories(held, adding: nil).filter { $0.identifier != answers.identifier }
            UNUserNotificationCenter.current().setNotificationCategories(calls.union([answers]))
        }
        NotificationCenter.default.addObserver(
            forName: UIApplication.didBecomeActiveNotification, object: nil, queue: .main
        ) { _ in
            Task { await Notify.shared.checkAllowed() }
        }
    }

    var on: Bool { choice == .on && allowed == true }
    /// On, but the system blocks them, so the way to Settings shows.
    var blocked: Bool { choice == .on && allowed == false }

    func checkAllowed() async {
        let status = await UNUserNotificationCenter.current().notificationSettings().authorizationStatus
        allowed = status == .notDetermined ? nil : status == .authorized || status == .provisional
    }

    /// Reads the person's choice until the Keychain gives it up: it refuses while the phone is locked.
    private func recall() {
        guard unread else { return }
        do {
            choice = try Keychain.app.read(Self.choiceItem).flatMap(Choice.init)
            unread = false
        } catch {
            log.error("could not read the notifications choice: \(error, privacy: .public)")
        }
    }

    private func choose(_ next: Choice?) {
        unread = false
        choice = next
        guard let next else { return Keychain.app.delete(Self.choiceItem) }
        do {
            try Keychain.app.write(Self.choiceItem, next.rawValue)
        } catch {
            log.error("could not keep the notifications choice: \(error, privacy: .public)")
        }
    }

    /// Asks once, after a host lets the phone in, whether to turn notifications on; a person who already chose is not asked.
    func offer() {
        recall()
        if choice == nil, !unread { offered = true }
    }

    func declineOffer() {
        offered = false
        choose(.off)
    }

    /// Turns notifications on, asking the system first.
    func turnOn() async {
        offered = false
        choose(.on)
        do {
            allowed = try await UNUserNotificationCenter.current().requestAuthorization(options: [
                .alert, .sound, .badge,
            ])
        } catch {
            print("sikemux: could not ask to notify: \(error)")
            allowed = false
        }
        guard allowed == true else { return }
        do { try await syncPushToken() } catch { print("sikemux: could not register for notifications: \(error)") }
        for (core, connection) in Hub.shared.openConnections { Task { await shareKey(core, connection) } }
    }

    /// Every connected host stops, the cards and keys go, and the server forgets the token.
    func turnOff() async {
        choose(.off)
        syncProblem = nil
        for (core, connection) in Hub.shared.openConnections { await withdrawKey(core, connection) }
        Keys().clear()
        UNUserNotificationCenter.current().removeAllDeliveredNotifications()
        do { try await stopPush(at: ServerRegistry.shared.planes.filter(\.isSignedIn)) } catch {
            print("sikemux: could not take back the notification token: \(error)")
        }
    }

    /// Forgets everything notifications kept on this phone, as signing out does, and drops the system's token, so a
    /// server that never heard of the sign-out has nothing left to send to.
    func forget() async {
        Keys().clear()
        UNUserNotificationCenter.current().removeAllDeliveredNotifications()
        for plane in ServerRegistry.shared.planes {
            Keychain.app.delete(sentItem(for: plane.serverId))
        }
        Keychain.app.delete(Self.sentItem)
        choose(nil)
        UIApplication.shared.unregisterForRemoteNotifications()
    }

    /// Forgets cached push registration state for a single server plane without turning off other servers.
    func forget(serverId: ServerId) async {
        Keychain.app.delete(sentItem(for: serverId))
    }

    // MARK: The push token

    /// What the server last took from this phone, so an unchanged token is not sent again.
    private struct SentToken: Codable {
        var device: String
        var tokenSha256: String
        var app: PushApp
        var apnsEnvironment: ApnsEnvironment
        /// Milliseconds since 1970.
        var at: Double = 0

        func same(as other: SentToken) -> Bool {
            device == other.device && tokenSha256 == other.tokenSha256 && app == other.app
                && apnsEnvironment == other.apnsEnvironment
        }
    }

    private func sentItem(for serverId: ServerId) -> String {
        serverId.isCloud ? Self.sentItem : "\(Self.sentItem).\(serverId.rawValue)"
    }

    /// A copy that cannot be read counts as none, so the token is sent again.
    private func readSent(for serverId: ServerId = .cloud) -> SentToken? {
        do {
            guard let stored = try Keychain.app.read(sentItem(for: serverId)) else { return nil }
            return try JSONDecoder().decode(SentToken.self, from: Data(stored.utf8))
        } catch {
            log.error("could not read the push token the server has: \(error, privacy: .public)")
            return nil
        }
    }

    private func keepSent(_ token: SentToken?, for serverId: ServerId = .cloud) throws {
        let key = sentItem(for: serverId)
        guard let token else { return Keychain.app.delete(key) }
        try Keychain.app.write(key, String(decoding: try JSONEncoder().encode(token), as: UTF8.self))
    }

    /// Makes the server's copy of this phone's token match what the person chose and the system allows: sends it
    /// when it is new, changed or old, and takes it back when notifications are off.
    func syncPushToken() async throws {
        if let syncing { return try await syncing.value }
        let work = Task { try await sync() }
        syncing = work
        defer { syncing = nil }
        do {
            try await work.value
            syncProblem = nil
        } catch {
            syncProblem = String(localized: "Sikemux could not take this phone's address for them: \(problem(error))")
            throw error
        }
    }

    private func sync() async throws {
        recall()
        guard !unread else { return }
        await checkAllowed()
        let planes = ServerRegistry.shared.planes.filter(\.isSignedIn)
        guard choice == .on, allowed == true else {
            return try await stopPush(at: planes.filter { readSent(for: $0.serverId) != nil })
        }
        let pushCapable = planes.filter(\.pushEnabled)
        guard !pushCapable.isEmpty else { return }
        let pushToken = try await deviceToken().hex
        let tokenSha256 = SHA256.hash(data: Data(pushToken.utf8)).hex
        var firstError: Error?
        for plane in pushCapable {
            do {
                try await syncPlane(plane, pushToken: pushToken, tokenSha256: tokenSha256)
            } catch {
                if firstError == nil { firstError = error }
            }
        }
        if let firstError { throw firstError }
    }

    private func syncPlane(_ plane: ServerPlane, pushToken: String, tokenSha256: String) async throws {
        guard plane.pushEnabled else { return }
        let identity = try plane.identity.deviceIdentity()
        if plane.serverId.isCloud { Keys().phone = identity.id() }
        var next = SentToken(
            device: identity.id(), tokenSha256: tokenSha256, app: Config.isDev ? .dev : .production,
            apnsEnvironment: Self.apnsEnvironment)
        if let sent = readSent(for: plane.serverId), sent.same(as: next),
            Date().timeIntervalSince1970 - sent.at / 1000 < Self.resend
        {
            return
        }
        let nonce = try await plane.api.challenge()
        let registration = PushTokenRegistration.apns(
            ApnsTokenRegistration(
                token: pushToken, app: next.app, apnsEnvironment: next.apnsEnvironment, nonce: nonce,
                signature: try identity.signPush(nonce: nonce, tokenSha256: tokenSha256)
            ))
        _ = try await plane.api.send(
            "PUT", "/v1/devices/\(identity.id())/push", body: registration, as: PushTokenState.self)
        next.at = Date().timeIntervalSince1970 * 1000
        try keepSent(next, for: plane.serverId)
    }

    /// The server drops this phone's token when the phone leaves the account, so a token sent before the phone was
    /// last added is not there any more and goes again.
    func phoneAdded(at createdAt: String, serverId: ServerId = .cloud) async {
        if let syncing { _ = try? await syncing.value }
        guard let added = Format.date(iso: createdAt), let sent = readSent(for: serverId),
            sent.at / 1000 < added.timeIntervalSince1970
        else { return }
        Keychain.app.delete(sentItem(for: serverId))
        do { try await syncPushToken() } catch { print("sikemux: could not send the push token again: \(error)") }
    }

    /// Takes this phone's token off the owning server. Throws when the server can't be reached, so signing out can ask.
    func stopPush(for serverId: ServerId = .cloud) async throws {
        let plane = ServerRegistry.shared.plane(forServerId: serverId)
        guard plane.pushEnabled else {
            try keepSent(nil, for: serverId)
            return
        }
        let device = try plane.identity.deviceIdentity().id()
        do {
            try await plane.api.send("DELETE", "/v1/devices/\(device)/push")
        } catch let failure as ApiProblem where failure.status == 404 {}
        try keepSent(nil, for: serverId)
    }

    /// Asks every one of them, so a server that can't be reached doesn't leave the others sending.
    private func stopPush(at planes: [ServerPlane]) async throws {
        var firstError: Error?
        for plane in planes {
            do { try await stopPush(for: plane.serverId) } catch { firstError = firstError ?? error }
        }
        if let firstError { throw firstError }
    }

    private func deviceToken() async throws -> Data {
        let attempt = UUID()
        let timeout = Task { [weak self] in
            try? await Task.sleep(for: Self.tokenWait)
            guard !Task.isCancelled else { return }
            self?.timedOut(attempt)
        }
        defer { timeout.cancel() }
        return try await withCheckedThrowingContinuation { waiting in
            token?.continuation.resume(throwing: CancellationError())
            token = (attempt, waiting)
            UIApplication.shared.registerForRemoteNotifications()
        }
    }

    private func timedOut(_ id: UUID) {
        guard token?.id == id else { return }
        let waiting = token?.continuation
        token = nil
        waiting?.resume(
            throwing: ApiProblem(
                status: nil, code: nil, message: String(localized: "Apple did not return a push token in time.")))
    }

    func registered(_ result: Result<Data, Error>) {
        let waiting = token?.continuation
        token = nil
        waiting?.resume(with: result)
    }

    /// The simulator and builds signed for development get their tokens from Apple's sandbox; App Store and
    /// TestFlight builds carry no profile.
    private static let apnsEnvironment: ApnsEnvironment = {
        #if targetEnvironment(simulator)
            return .sandbox
        #else
            guard let url = Bundle.main.url(forResource: "embedded", withExtension: "mobileprovision") else {
                return .production
            }
            do {
                let signed = try String(contentsOf: url, encoding: .isoLatin1)
                guard let start = signed.range(of: "<?xml"), let end = signed.range(of: "</plist>") else {
                    return .sandbox
                }
                let profile =
                    try PropertyListSerialization.propertyList(
                        from: Data(signed[start.lowerBound..<end.upperBound].utf8), format: nil) as? [String: Any]
                let entitlements = profile?["Entitlements"] as? [String: Any]
                return entitlements?["aps-environment"] as? String == "production" ? .production : .sandbox
            } catch {
                print("sikemux: could not read this build's provisioning profile: \(error)")
                return .sandbox
            }
        #endif
    }()

    // MARK: Host keys

    /// The key this phone gave `host`, or a new one when it has none or the host's last push would not open with it.
    private func hostKey(_ host: String) -> HostKey {
        let keys = Keys()
        if let kept = keys.get(host: host) { return kept }
        let key = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) }
        let keyId = UInt32.random(in: .min ... .max)
        keys.put(host: host, keyId: keyId, key: key)
        return HostKey(host: host, keyId: keyId, key: key)
    }

    /// Gives a host this phone's notification key on each connection, while notifications are on. A host older than
    /// notifications never answers.
    func shareKey(_ host: String, _ connection: Connection) async {
        recall()
        guard choice == .on else { return }
        if allowed == nil { await checkAllowed() }
        guard allowed == true else { return }
        let key = hostKey(host)
        do {
            let prefs = String(decoding: try JSONEncoder().encode(Self.prefs), as: UTF8.self)
            try await connection.setNotifications(keyId: key.keyId, key: key.key, prefsJson: prefs)
        } catch {
            print("sikemux: could not give the host the notification key: \(error)")
        }
    }

    /// Asks a host to stop notifying this phone, and forgets the key it had.
    func withdrawKey(_ host: String, _ connection: Connection?) async {
        Keys().remove(host: host)
        do {
            try await connection?.clearNotifications()
        } catch {
            print("sikemux: could not ask the host to stop notifying: \(error)")
        }
    }

    // MARK: Card buttons

    /// Reject and Allow open the app, which answers over its own connection to the host; iOS gives an app woken in
    /// the background too little time to reach one. Allow asks for the phone's lock first.
    private static let answers = UNNotificationCategory(
        identifier: Card.answerCategory,
        actions: [
            UNNotificationAction(
                identifier: CardAction.reject.rawValue, title: String(localized: "Reject"),
                options: [.foreground, .destructive]),
            UNNotificationAction(
                identifier: CardAction.allow.rawValue, title: String(localized: "Allow"),
                options: [.foreground, .authenticationRequired]),
        ],
        intentIdentifiers: []
    )
}
