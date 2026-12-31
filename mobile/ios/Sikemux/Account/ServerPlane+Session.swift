import Foundation
import OSLog

extension ServerPlane {
    @discardableResult
    func readHosts() -> Task<Void, Never>? {
        if isCloud {
            AccountHosts.shared.read()
            return nil
        }
        guard currentUserId != nil else { return nil }
        #if DEBUG
            if let servers = ShowcaseServers.current { return servers.answer(self) }
        #endif
        hostsReading += 1
        let current = hostsReading
        return Task {
            do {
                let found = try await api.hosts()
                guard current == hostsReading else { return }
                selfHostedHosts = found
                selfHostedHostsLoaded = true
                selfHostedHostsProblem = nil
                onChange?()
                HostJoins.shared.joinNew()
            } catch {
                guard current == hostsReading else { return }
                selfHostedHostsProblem = Sikemux.problem(error)
                onChange?()
            }
        }
    }

    func retryHosts() {
        if isCloud {
            AccountHosts.shared.retry()
            return
        }
        if !selfHostedHostsLoaded || selfHostedHostsProblem != nil { readHosts() }
    }

    func removeDevice(_ device: WireDevice) {
        if isCloud {
            AccountSession.shared.remove(device)
            return
        }
        Task {
            do {
                try await api.removeDevice(device.key)
                readHosts()
            } catch {
                removeProblem = Sikemux.problem(error)
            }
        }
    }

    /// Takes this phone off the self-hosted server cleanly, then clears local state.
    func signOut() async throws {
        if isCloud {
            try await Leave.signOut()
            return
        }
        try await Notify.shared.stopPush(for: serverId)
        try await api.removePhone(identity: identity)
        await signOutHere(confirmed: true)
    }

    /// Clears local session, paired hosts, live cursor, and credentials for this server plane only.
    func signOutHere(confirmed: Bool) async {
        if isCloud {
            await Leave.signOutHere(confirmed: confirmed)
            return
        }
        let last = isLastAccount
        await forgetAccount()
        if !confirmed { await identity.rotateKey() }
        oidc?.signOut()
        if last { await Leave.forgetPhone() }
        onChange?()
        if last { Router.shared.root() }
    }

    /// Tears down and wipes all persisted credentials, identity keys, cursors, and cached relays for removal.
    func tearDownAndClear() async {
        guard !isCloud else { return }
        let last = isLastAccount
        await forgetAccount()
        oidc?.forget()
        network.clearCache()
        await identity.clearServerIdentity()
        if last { await Leave.forgetPhone() }
        onChange?()
        if last { Router.shared.root() }
    }

    /// Whether leaving here leaves the phone with no account. A first sign-in that was given up is not leaving.
    private var isLastAccount: Bool {
        hasAccount && !ServerRegistry.shared.planes.contains { $0.serverId != serverId && $0.hasAccount }
    }

    /// Forgets this server's hosts and whatever else the phone kept for the person who was signed in.
    func forgetAccount() async {
        endSession()
        follow(nil)
        await Notify.shared.forget(serverId: serverId)
        StashShared.setKey(nil, serverId: serverId.rawValue)
        HostJoins.shared.forgetServer(serverId)
        await withTaskGroup(of: Void.self) { group in
            for device in Hub.shared.devices where device.owningServerId == serverId {
                group.addTask { await Hub.shared.forget(device.core) }
            }
        }
        LiveAccount.forgetCursor(for: serverId)
    }

    func follow(_ nextUserId: String?) {
        guard !isCloud, nextUserId != currentUserId else { return }
        endSession()
        currentUserId = nextUserId
        HostJoins.shared.follow(serverId: serverId, account: nextUserId)
        guard nextUserId != nil else {
            onChange?()
            return
        }
        live = LiveAccount(
            handlers: .init(
                hostsChanged: { [weak self] in self?.readHosts() },
                stashChanged: { StashStore.shared.changed() },
                deviceAdded: { [weak self] key in Task { await self?.askAbout(key) } },
                ready: { [weak self] in self?.retryHosts() },
                lost: { [weak self] in self?.readHosts() },
                gone: { [weak self] _ in
                    Task { await self?.signOutHere(confirmed: true) }
                }
            ),
            serverId: serverId,
            apiUrl: origin,
            identity: identity,
            tokenProvider: { [weak self] in
                guard let self else { throw OidcAuthError.signedOut }
                return try await self.token(fresh: false)
            },
            isSignedInProvider: { [weak self] in self?.isSignedIn ?? false }
        )
        readHosts()
        register()
    }

    func endSession() {
        retrying?.cancel()
        retrying = nil
        live?.stop()
        live = nil
        registered = false
        registering = false
        attempt = 0
        selfHostedStatus = nil
        newDevice = nil
        hostsReading += 1
        selfHostedHosts = []
        selfHostedHostsLoaded = false
        selfHostedHostsProblem = nil
    }

    /// The server stopped taking the session. Its hosts stay listed until the person signs in again or out.
    func expired() {
        retrying?.cancel()
        live?.stop()
        live = nil
        registered = false
        registering = false
        selfHostedStatus = nil
        selfHostedHostsProblem = nil
        hostsReading += 1
        currentUserId = nil
        onChange?()
    }

    @discardableResult
    func register() -> Task<Void, Never>? {
        guard !isCloud, let userId = currentUserId, !registering else { return nil }
        retrying?.cancel()
        registering = true
        if attempt == 0, !summary.isPendingApproval { selfHostedStatus = .registering }
        onChange?()
        #if DEBUG
            if let servers = ShowcaseServers.current { return servers.answer(self) }
        #endif
        return Task {
            do {
                let phone = try await api.registerPhone(userId: userId, identity: identity)
                registering = false
                guard self.currentUserId == userId else { return }
                registered = true
                selfHostedStatus = .registered
                attempt = 0
                if front { live?.start() }
                onChange?()
                if pushEnabled {
                    await Notify.shared.phoneAdded(at: phone.createdAt, serverId: serverId)
                }
            } catch {
                registering = false
                guard self.currentUserId == userId else { return }
                if error is CancellationError { return }
                if let deleting = error as? AccountDeleting {
                    selfHostedStatus = .deleting(deletesAt: deleting.deletesAt)
                    onChange?()
                    return
                }
                let problem = error as? ApiProblem
                if problem?.code == .devicePendingApproval {
                    selfHostedStatus = .pendingApproval(message: problem!.message)
                    onChange?()
                    return
                }
                let retryable = problem == nil || problem!.unreachable || problem!.status == 429
                selfHostedStatus = .failed(problem: Sikemux.problem(error), retrying: retryable)
                onChange?()
                guard retryable, front else { return }
                let wait = AccountSession.backoff(attempt)
                attempt += 1
                retrying = Task {
                    try? await Task.sleep(for: .seconds(wait))
                    if !Task.isCancelled { self.register() }
                }
            }
        }
    }

    private func askAbout(_ key: String) async {
        do {
            newDevice = try await api.device(key)
        } catch {
            serverRegistryLog.error(
                "could not read new device on \(self.serverId.rawValue, privacy: .public): \(error, privacy: .public)")
        }
    }
}
