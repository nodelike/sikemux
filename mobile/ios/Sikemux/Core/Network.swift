import Foundation
import Observation
import SikemuxCore
import StoreKit

/// The relays hosts listen on, from the accounts server's `GET /v1/network`, and whether this app is too old for
/// it. Relays rarely change, so a saved copy is used at once while the server is asked behind it.
/// Non-Cloud servers NEVER fall back to `relay.sikemux.com` (zero-egress guarantee).
@MainActor @Observable
final class Network {
    static let shared = Network()

    /// Where Cloud hosts listen when nothing better is known. Never used for self-hosted servers.
    static let defaultRelays = [Relay(url: "https://relay.sikemux.com/", region: "default", quicPort: 7842)]
    private static let freshFor: TimeInterval = 5 * 60
    private static let unreachedFor: TimeInterval = 30

    let serverId: ServerId
    let apiUrl: URL
    let allowCloudFallback: Bool

    private(set) var updateRequired: UpdateRequired?
    private var askedAt: Date?
    private var lastFresh = false
    private var reading: Task<[Relay], Never>?
    private var seededRelays: [Relay]
    private let session: URLSession
    private let saved: URL

    init(
        serverId: ServerId = .cloud,
        apiUrl: URL = Config.apiUrl,
        storageFile: URL? = nil,
        allowCloudFallback: Bool? = nil,
        seedRelays: [Relay] = [],
        session: URLSession = .shared
    ) {
        self.serverId = serverId
        self.apiUrl = apiUrl
        self.allowCloudFallback = allowCloudFallback ?? serverId.isCloud
        self.seededRelays = Self.validRelays(seedRelays)
        self.session = session
        if let storageFile {
            self.saved = storageFile
        } else {
            let fileName = serverId.isCloud ? "network.json" : "network-\(serverId.rawValue).json"
            self.saved = URL.documentsDirectory.appending(path: fileName)
        }
    }

    /// Seeds relays advertised inside `GET /v1/auth/config` before `/v1/network` is fetched.
    func seedFromAuthConfig(_ network: AuthNetworkConfig?) {
        guard let network else { return }
        let mapped = network.relays.map { Relay(url: $0.url, region: $0.region, quicPort: $0.quicPort) }
        let valid = Self.validRelays(mapped)
        guard !valid.isEmpty else { return }
        seededRelays = valid
        let zero = ChannelVersions(nightly: "0.0.0", stable: "0.0.0")
        let wire = WireNetwork(
            relays: valid,
            minimumVersions: MinimumVersions(macos: zero, linux: zero, windows: zero, ios: zero, android: zero),
            flags: nil
        )
        if let encoded = try? JSONEncoder().encode(wire) {
            try? encoded.write(to: saved, options: .atomic)
        }
    }

    /// Clears cached relays for this server plane (used when removing a custom server).
    func clearCache() {
        reading?.cancel()
        reading = nil
        askedAt = nil
        lastFresh = false
        seededRelays = []
        try? FileManager.default.removeItem(at: saved)
    }

    /// The relays to dial through, best first.
    func relays() async -> [Relay] {
        if let copy = savedRelays(), !copy.isEmpty {
            if needsAsking { _ = ask() }
            return copy
        }
        return await (needsAsking || reading == nil ? ask() : reading!).value
    }

    func relaySettings() async -> [RelaySetting] {
        await relays().map { RelaySetting(url: $0.url, quicPort: $0.quicPort.flatMap(UInt16.init(exactly:))) }
    }

    /// Asks the server again on the next connection, unless its last answer came through.
    func askAgain() {
        if !lastFresh { askedAt = nil }
    }

    private var needsAsking: Bool {
        guard let askedAt else { return true }
        return Date().timeIntervalSince(askedAt) > (lastFresh ? Self.freshFor : Self.unreachedFor)
    }

    private func ask() -> Task<[Relay], Never> {
        askedAt = Date()
        let task = Task { await read() }
        reading = task
        return task
    }

    private func read() async -> [Relay] {
        var request = URLRequest(url: apiUrl.appending(path: "v1/network"))
        request.timeoutInterval = 3
        if let (data, response) = try? await session.data(for: request),
            (response as? HTTPURLResponse)?.statusCode == 200,
            let answer = try? JSONDecoder().decode(WireNetwork.self, from: data)
        {
            await check(answer.minimumVersions.ios)
            let relays = Self.validRelays(answer.relays)
            if !relays.isEmpty {
                try? data.write(to: saved, options: .atomic)
                lastFresh = true
                return relays
            }
        }
        lastFresh = false
        if let cached = savedRelays(), !cached.isEmpty { return cached }
        if !seededRelays.isEmpty { return seededRelays }
        return allowCloudFallback ? Self.defaultRelays : []
    }

    private func savedRelays() -> [Relay]? {
        guard let data = try? Data(contentsOf: saved) else { return nil }
        guard let decoded = try? JSONDecoder().decode(WireNetwork.self, from: data) else { return nil }
        return Self.validRelays(decoded.relays)
    }

    private static func validRelays(_ relays: [Relay]) -> [Relay] {
        relays.filter { $0.url.hasPrefix("http://") || $0.url.hasPrefix("https://") }
    }

    /// Only an answer from the server decides this app is too old; failing to reach it never does. Development
    /// builds are never too old.
    private func check(_ minimum: ChannelVersions) async {
        guard !Config.isDev, let built = Versions.fromBuild(Config.build) else { return }
        // A stable release is a nightly's build promoted to the App Store, so there it counts as that stable.
        let fromAppStore = (try? await AppTransaction.shared)?.unsafePayloadValue.environment == .production
        let installed = fromAppStore ? Versions.base(built) : built
        let oldest = installed.contains("-") ? minimum.nightly : minimum.stable
        guard oldest != "0.0.0", let order = Versions.compare(installed, oldest), order < 0 else {
            updateRequired = nil
            return
        }
        updateRequired = UpdateRequired(current: installed, minimum: oldest)
    }
}

enum Versions {
    /// The installed app's version from its build number, which release builds set to the store's version code:
    /// 0.5.0-nightly.3 is 500003, and 0.5.0 itself is 500999.
    static func fromBuild(_ build: String) -> String? {
        guard let code = Int(build), code >= 1000 else { return nil }
        let base = "\(code / 10_000_000).\(code / 100_000 % 100).\(code / 1000 % 100)"
        let nightly = code % 1000
        return nightly == 999 ? base : "\(base)-nightly.\(nightly)"
    }

    static func base(_ version: String) -> String {
        String(version.prefix { $0 != "-" })
    }

    /// Semantic version order: negative when `a` is older.
    static func compare(_ a: String, _ b: String) -> Int? {
        guard let left = parse(a), let right = parse(b) else { return nil }
        for index in 0..<3 where left.core[index] != right.core[index] { return left.core[index] - right.core[index] }
        if left.pre.isEmpty || right.pre.isEmpty { return right.pre.count - left.pre.count }
        for (x, y) in zip(left.pre, right.pre) {
            let order: Int
            switch (Int(x), Int(y)) {
            case (.some(let m), .some(let n)): order = m - n
            case (.some, .none): order = -1
            case (.none, .some): order = 1
            default: order = x < y ? -1 : x > y ? 1 : 0
            }
            if order != 0 { return order }
        }
        return left.pre.count - right.pre.count
    }

    private static func parse(_ version: String) -> (core: [Int], pre: [String])? {
        let parts = version.split(separator: "-", maxSplits: 1, omittingEmptySubsequences: false)
        guard let first = parts.first else { return nil }
        let core = first.split(separator: ".").compactMap { Int($0) }
        guard core.count == 3 else { return nil }
        return (core, parts.count > 1 ? parts[1].split(separator: ".").map(String.init) : [])
    }
}
