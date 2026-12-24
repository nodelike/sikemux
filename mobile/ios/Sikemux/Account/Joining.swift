import Foundation
import SikemuxCore
import UIKit

/// Why joining a host stopped, in words for the person. A `held` host is not joined again until the person asks.
struct JoinFailure: Error, Equatable, Codable {
    let title: String
    let detail: String
    var held = false
}

/// Joining a host on the account: a ticket from Sikemux, handed to the host, then waiting while it lets the phone in,
/// at once or once someone there allows it.
@MainActor
enum Joining {
    /// Joins the account's host `core` on `serverId`; an allowed phone keeps the host as paired.
    static func join(
        core: String,
        name: String,
        serverId: ServerId = .cloud,
        onDialing: (@MainActor () -> Void)? = nil
    ) async throws {
        let plane = ServerRegistry.shared.plane(forServerId: serverId)
        let ticket: JoinTicket
        do {
            ticket = try await plane.api.joinTicket(host: core, identity: plane.identity)
        } catch {
            throw ticketFailure(name, error)
        }
        try Task.checkCancellation()
        let asked = Date()
        onDialing?()
        let encoded = String(decoding: try JSONEncoder().encode(ticket), as: UTF8.self)
        let answer: JoinAnswer
        do {
            answer = try await BackgroundTime.run("Joining a host") {
                try await plane.identity.whileJoining { device in
                    try await device.join(core: core, ticket: encoded, name: UIDevice.current.name, platform: "ios")
                }
            }
        } catch {
            throw dialFailure(name, error)
        }
        try Task.checkCancellation()
        switch answer {
        case .denied where Date().timeIntervalSince(asked) >= TimeInterval(WireWaits.approvalTimeoutSeconds):
            throw JoinFailure(
                title: String(localized: "\(name) did not answer"),
                detail: String(
                    localized: "Nobody allowed this phone within \(WireWaits.approvalTimeoutSeconds / 60) minutes."))
        case .denied:
            throw JoinFailure(
                title: String(localized: "\(name) said no"),
                detail: String(localized: "Someone at \(name) turned this phone down."), held: true)
        case .refused(let reason):
            throw refusal(name, reason)
        case .allowed(let access):
            await Hub.shared.remember(
                PairedDevice(
                    core: core, access: DeviceAccess(rawValue: access) ?? .unknown,
                    pairedAt: Date().timeIntervalSince1970 * 1000, name: name, serverId: serverId.rawValue))
            Hub.shared.rejoined(core)
        }
    }

    /// Why the host refused a ticket, in the words sikemux_core::join::Refusal uses.
    private static func refusal(_ host: String, _ reason: String) -> JoinFailure {
        let why = [
            "signed_out": String(localized: "\(host) is not signed in to Sikemux. Sign it in, then try again."),
            "wrong_account": String(
                localized: "\(host) is signed in to a different account. Sign it in to this one, then try again."),
            "revoked": String(localized: "This phone was removed from your account. Sign in again."),
            "expired": String(localized: "Check the clock on \(host) and on this phone, then try again."),
            "not_yet_valid": String(localized: "Check the clock on \(host) and on this phone, then try again."),
            "unknown_key": String(localized: "\(host) does not trust this Sikemux server. Update it, then try again."),
        ]
        return JoinFailure(
            title: String(localized: "\(host) couldn't let this phone in"),
            detail: why[reason] ?? String(localized: "It turned down the invitation (\(reason)). Try again.")
        )
    }

    private static func ticketFailure(_ host: String, _ error: Error) -> JoinFailure {
        guard let problem = error as? ApiProblem else {
            return JoinFailure(
                title: String(localized: "Sikemux couldn't invite this phone"), detail: Sikemux.problem(error))
        }
        if problem.status == 404 {
            return JoinFailure(
                title: String(localized: "\(host) is no longer on your account"),
                detail: String(localized: "Sign it in to this account, then try again."))
        }
        if problem.status == 429 {
            return JoinFailure(
                title: String(localized: "Too many tries"), detail: String(localized: "Wait a minute, then try again."))
        }
        if problem.unreachable {
            return JoinFailure(
                title: String(localized: "Can't reach Sikemux"),
                detail: String(localized: "Check the phone is online, then try again."))
        }
        return JoinFailure(title: String(localized: "Sikemux couldn't invite this phone"), detail: problem.message)
    }

    private static func dialFailure(_ host: String, _ error: Error) -> JoinFailure {
        switch error as? MobileError {
        case .Connection:
            return JoinFailure(
                title: String(localized: "Can't reach \(host)"),
                detail: String(localized: "It may be asleep, offline, or have remote access turned off."))
        case .Invalid(let message):
            return JoinFailure(title: String(localized: "Sikemux's invitation didn't fit"), detail: message)
        default:
            return JoinFailure(title: String(localized: "Connecting stopped"), detail: Sikemux.problem(error))
        }
    }
}

/// Joins every host on the account this phone has not paired with, as soon as the account lists it (ADR 0018). A join
/// that stops waits on its card until the person tries again; one turned down or forgotten here stays stopped across
/// launches.
@MainActor @Observable
final class HostJoins {
    enum State: Equatable {
        case joining(dialingSince: Date?)
        case stopped(JoinFailure)
    }

    private struct Held: Codable {
        var account: String
        var hosts: [String: JoinFailure]
    }

    static let shared = HostJoins()
    /// Past the client's dial timeout, any still-open join reached the host and waits for approval there.
    static let askingAfter: TimeInterval = TimeInterval(WireWaits.stepTimeoutSeconds + 1)

    private(set) var states: [String: State] = [:]
    @ObservationIgnored private var accountsByServer: [ServerId: String] = [:]
    @ObservationIgnored private var hostServers: [String: ServerId] = [:]
    @ObservationIgnored private var running: [String: Task<Void, Never>] = [:]
    @ObservationIgnored private let file = URL.documentsDirectory.appending(path: "held-hosts.json")

    func follow(_ account: String?) {
        follow(serverId: .cloud, account: account)
    }

    func follow(serverId: ServerId, account: String?) {
        let previous = accountsByServer[serverId]
        guard previous != account else { return }
        // Cancel in-flight joins owned by this server only.
        for (core, owner) in hostServers where owner == serverId {
            running.removeValue(forKey: core)?.cancel()
            states.removeValue(forKey: core)
            hostServers.removeValue(forKey: core)
        }
        if let account {
            accountsByServer[serverId] = account
            if let held = readHeld(serverId: serverId, account: account) {
                for (core, failure) in held {
                    states[core] = .stopped(failure)
                    hostServers[core] = serverId
                }
            }
        } else {
            accountsByServer.removeValue(forKey: serverId)
        }
        joinNew()
    }

    func forgetServer(_ serverId: ServerId) {
        follow(serverId: serverId, account: nil)
        try? FileManager.default.removeItem(at: heldFile(for: serverId))
    }

    /// Starts joining each listed host across all signed-in servers that is neither paired nor already joined/stopped.
    func joinNew() {
        guard !accountsByServer.isEmpty, Hub.shared.loaded, UIApplication.shared.applicationState != .background
        else { return }
        let entries = ServerRegistry.shared.allHosts
        if !entries.isEmpty {
            for entry in entries
            where accountsByServer[entry.serverId] != nil
                && states[entry.device.key] == nil && Hub.shared.device(entry.device.key) == nil
            {
                join(entry.device, serverId: entry.serverId)
            }
            return
        }
        let hosts = AccountHosts.shared
        guard accountsByServer[.cloud] != nil, hosts.loaded else { return }
        for host in hosts.hosts where states[host.key] == nil && Hub.shared.device(host.key) == nil {
            join(host, serverId: .cloud)
        }
    }

    func retry(_ host: WireDevice) {
        guard running[host.key] == nil else { return }
        let serverId = ServerRegistry.shared.serverId(forHost: host.key)
        join(host, serverId: serverId)
    }

    /// The person forgot this host here, so it is not joined again by itself.
    func forgot(_ core: String) {
        let serverId = hostServers[core] ?? ServerRegistry.shared.serverId(forHost: core)
        running.removeValue(forKey: core)?.cancel()
        stop(
            core,
            serverId: serverId,
            JoinFailure(
                title: String(localized: "Forgotten on this phone"),
                detail: String(localized: "Try again to use it here."), held: true))
    }

    private func join(_ host: WireDevice, serverId: ServerId) {
        let account = accountsByServer[serverId]
        hostServers[host.key] = serverId
        states[host.key] = .joining(dialingSince: nil)
        saveHeld(for: serverId)
        running[host.key] = Task {
            do {
                try await Joining.join(core: host.key, name: host.name, serverId: serverId) {
                    guard !Task.isCancelled, self.accountsByServer[serverId] == account else { return }
                    self.states[host.key] = .joining(dialingSince: .now)
                }
                guard !Task.isCancelled, self.accountsByServer[serverId] == account else { return }
                running[host.key] = nil
                states[host.key] = nil
                Notify.shared.offer()
            } catch {
                guard !Task.isCancelled, self.accountsByServer[serverId] == account else { return }
                running[host.key] = nil
                stop(
                    host.key,
                    serverId: serverId,
                    error as? JoinFailure
                        ?? JoinFailure(title: String(localized: "Connecting stopped"), detail: Sikemux.problem(error)))
            }
        }
    }

    private func stop(_ core: String, serverId: ServerId, _ failure: JoinFailure) {
        guard accountsByServer[serverId] != nil else { return }
        hostServers[core] = serverId
        states[core] = .stopped(failure)
        if failure.held { saveHeld(for: serverId) }
    }

    private func heldFile(for serverId: ServerId) -> URL {
        serverId.isCloud ? file : URL.documentsDirectory.appending(path: "held-hosts-\(serverId.rawValue).json")
    }

    private func readHeld(serverId: ServerId, account: String) -> [String: JoinFailure]? {
        let target = heldFile(for: serverId)
        guard FileManager.default.fileExists(atPath: target.path) else { return nil }
        do {
            let held = try JSONDecoder().decode(Held.self, from: Data(contentsOf: target))
            return held.account == account ? held.hosts : nil
        } catch {
            print("sikemux: could not read the hosts held back from joining: \(error)")
            return nil
        }
    }

    private func saveHeld(for serverId: ServerId) {
        guard let account = accountsByServer[serverId] else { return }
        var hosts: [String: JoinFailure] = [:]
        for case (let core, .stopped(let failure)) in states where failure.held && hostServers[core] == serverId {
            hosts[core] = failure
        }
        do {
            try JSONEncoder().encode(Held(account: account, hosts: hosts)).write(
                to: heldFile(for: serverId), options: .atomic)
        } catch {
            print("sikemux: could not keep the hosts held back from joining: \(error)")
        }
    }
}
