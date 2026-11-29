import Foundation
import Observation
import SikemuxCore

struct ArtifactShare: Codable, Equatable, Sendable {
    let url: String
    let expiresAt: Int
    let anyone: Bool
    let problem: String?
}

enum ArtifactLife: Equatable, Sendable {
    case kept
    case withCall
    case goes(at: Int)

    var isKept: Bool { self == .kept }
}

struct ArtifactItem: Identifiable, Equatable, Sendable, Decodable {
    let id: String
    let title: String
    let project: String?
    let agent: String?
    let shownAt: Int
    let versions: Int
    var life: ArtifactLife
    var shared: ArtifactShare?

    private enum CodingKeys: String, CodingKey {
        case id, title, project, agent, shownAt, versions, life, at, shared
    }

    init(
        id: String, title: String, project: String?, agent: String?, shownAt: Int, versions: Int = 1,
        life: ArtifactLife, shared: ArtifactShare? = nil
    ) {
        self.id = id
        self.title = title
        self.project = project?.isEmpty == false ? project : nil
        self.agent = agent?.isEmpty == false ? agent : nil
        self.shownAt = shownAt
        self.versions = versions
        self.life = life
        self.shared = shared
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(String.self, forKey: .id)
        title = try container.decode(String.self, forKey: .title)
        let rawProject = try container.decodeIfPresent(String.self, forKey: .project)
        project = rawProject?.isEmpty == false ? rawProject : nil
        let rawAgent = try container.decodeIfPresent(String.self, forKey: .agent)
        agent = rawAgent?.isEmpty == false ? rawAgent : nil
        shownAt = try container.decode(Int.self, forKey: .shownAt)
        versions = try container.decodeIfPresent(Int.self, forKey: .versions) ?? 1
        shared = try container.decodeIfPresent(ArtifactShare.self, forKey: .shared)
        let rawLife = try container.decodeIfPresent(String.self, forKey: .life)
        switch rawLife {
        case "kept":
            life = .kept
        case "withCall":
            life = .withCall
        case "goes":
            let at = try container.decodeIfPresent(Int.self, forKey: .at) ?? 0
            life = .goes(at: at)
        default:
            life = shared != nil ? .kept : .withCall
        }
    }
}

struct ArtifactDocument: Decodable, Sendable {
    let html: String
    let path: String?
    let picture: String?
    let media: String?
    let writtenIn: String?
    let desk: String?
    let page: ArtifactItem?
}

enum ArtifactAPI {
    private struct ListParams: Encodable, Sendable {
        let project: String?
        let words: String?
    }

    private struct ReadParams: Encodable, Sendable {
        let id: String
        let standalone: Bool
        let skipPicture: Bool
    }

    private struct KeepParams: Encodable, Sendable {
        let id: String
        let keep: Bool
    }

    private struct ShareParams: Encodable, Sendable {
        let id: String
        let lifetimeMs: Int
        let anyone: Bool
        let told: Bool
    }

    private struct StopShareParams: Encodable, Sendable {
        let id: String
    }

    static func list(_ connection: Connection, project: String?, words: String?) async throws -> [ArtifactItem] {
        let trimmed = words?.trimmingCharacters(in: .whitespacesAndNewlines)
        let params = ListParams(
            project: project?.isEmpty == false ? project : nil,
            words: trimmed?.isEmpty == false ? trimmed : nil
        )
        return try await request(connection, method: "pages", params: params)
    }

    static func read(_ connection: Connection, id: String) async throws -> ArtifactDocument {
        let params = ReadParams(id: id, standalone: true, skipPicture: true)
        return try await request(connection, method: "page", params: params)
    }

    static func keep(_ connection: Connection, id: String, keep: Bool) async throws {
        let params = KeepParams(id: id, keep: keep)
        _ = try await send(connection, method: "keepPage", params: params)
    }

    static func share(
        _ connection: Connection, id: String, lifetimeMs: Int, anyone: Bool
    ) async throws -> ArtifactShare {
        let params = ShareParams(id: id, lifetimeMs: lifetimeMs, anyone: anyone, told: true)
        return try await request(connection, method: "sharePage", params: params)
    }

    static func stopShare(_ connection: Connection, id: String) async throws {
        let params = StopShareParams(id: id)
        _ = try await send(connection, method: "stopPageShare", params: params)
    }

    private static func send<P: Encodable>(
        _ connection: Connection, method: String, params: P
    ) async throws -> String {
        let sent = String(decoding: try JSONEncoder().encode(params), as: UTF8.self)
        return try await connection.call(method: method, paramsJson: sent)
    }

    private static func request<P: Encodable, A: Decodable>(
        _ connection: Connection, method: String, params: P
    ) async throws -> A {
        let answer = try await send(connection, method: method, params: params)
        return try JSONDecoder().decode(A.self, from: Data(answer.utf8))
    }
}

@MainActor @Observable
final class HostArtifacts {
    private static var kept: [String: HostArtifacts] = [:]

    static func of(_ core: String) -> HostArtifacts {
        if let found = kept[core] { return found }
        let made = HostArtifacts(core: core)
        kept[core] = made
        return made
    }

    let core: String
    private(set) var items: [ArtifactItem] = []
    private(set) var byId: [String: ArtifactItem] = [:]
    private(set) var loading = false
    private(set) var hasLoaded = false
    private(set) var problem: String?

    @ObservationIgnored private var loadSeq = 0
    @ObservationIgnored private var lastProject: String?
    @ObservationIgnored private var lastWords = ""

    private init(core: String) {
        self.core = core
    }

    func item(_ id: String) -> ArtifactItem? {
        byId[id] ?? items.first { $0.id == id }
    }

    func record(_ item: ArtifactItem) {
        byId[item.id] = item
        if let index = items.firstIndex(where: { $0.id == item.id }) {
            items[index] = item
        }
    }

    func load(project: String?, words: String, silent: Bool = false) async {
        lastProject = project
        lastWords = words
        guard let connection = Hub.shared.live(core).connection else {
            if !hasLoaded { loading = false }
            return
        }
        loadSeq += 1
        let seq = loadSeq
        if !silent { loading = true }
        do {
            let fetched = try await ArtifactAPI.list(connection, project: project, words: words)
            guard !Task.isCancelled, seq == loadSeq else { return }
            items = fetched
            for entry in fetched { byId[entry.id] = entry }
            hasLoaded = true
            problem = nil
            loading = false
        } catch {
            guard !Task.isCancelled, seq == loadSeq else { return }
            problem = Sikemux.problem(error)
            loading = false
        }
    }

    func refresh() async {
        await load(project: lastProject, words: lastWords, silent: hasLoaded)
    }

    func keep(_ id: String, keep: Bool) async throws {
        guard let connection = Hub.shared.live(core).connection else { throw ChatProblem.notConnected }
        try await ArtifactAPI.keep(connection, id: id, keep: keep)
        if var existing = item(id), keep {
            existing.life = .kept
            record(existing)
        }
        await refresh()
    }

    func share(_ id: String, lifetimeMs: Int, anyone: Bool) async throws -> ArtifactShare {
        guard let connection = Hub.shared.live(core).connection else { throw ChatProblem.notConnected }
        let shared = try await ArtifactAPI.share(connection, id: id, lifetimeMs: lifetimeMs, anyone: anyone)
        if var existing = item(id) {
            existing.life = .kept
            existing.shared = shared
            record(existing)
        }
        Task { await refresh() }
        return shared
    }

    func stopShare(_ id: String) async throws {
        guard let connection = Hub.shared.live(core).connection else { throw ChatProblem.notConnected }
        try await ArtifactAPI.stopShare(connection, id: id)
        if var existing = item(id) {
            existing.shared = nil
            record(existing)
        }
        Task { await refresh() }
    }
}

enum ArtifactWords {
    static let artifacts = String(localized: "Artifacts")
    static let loadingArtifact = String(localized: "Loading artifact…")
    static let loadingArtifacts = String(localized: "Loading artifacts…")
    static let keptWhileShared = String(localized: "Kept while it is shared")
    static let withAsk = String(localized: "with ask")

    static func handle(_ agent: String?) -> String? {
        guard let raw = agent?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty else { return nil }
        return raw.hasPrefix("@") ? raw : "@\(raw)"
    }

    static func shortLeft(until millis: Int, now: Date = Date()) -> String {
        let ms = millis - Int(now.timeIntervalSince1970 * 1000)
        return CallWords.countdown(ms)
    }

    static func keepAccessibility(_ item: ArtifactItem?, now: Date = Date()) -> String {
        guard let item else { return String(localized: "Keep artifact") }
        if item.shared != nil { return keptWhileShared }
        switch item.life {
        case .kept:
            return String(localized: "Kept, tap to let it go")
        case .withCall:
            return String(localized: "Keep artifact, expires a day after its ask settles")
        case .goes(let at):
            return String(localized: "Keep artifact, expires in \(shortLeft(until: at, now: now))")
        }
    }
}

enum ArtifactIcons {
    private static let pinHead =
        "M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"

    static let pin = IconDef(
        viewBox: ViewBox(x: 0, y: 0, width: 24, height: 24),
        shapes: [
            IconShape(d: "M12 17v5", style: .stroke, opacity: 1, evenOdd: false, translate: (0, 0), lineWidth: 2),
            IconShape(d: pinHead, style: .stroke, opacity: 1, evenOdd: false, translate: (0, 0), lineWidth: 2),
        ])

    static let pinFilled = IconDef(
        viewBox: ViewBox(x: 0, y: 0, width: 24, height: 24),
        shapes: [
            IconShape(d: "M12 17v5", style: .stroke, opacity: 1, evenOdd: false, translate: (0, 0), lineWidth: 2),
            IconShape(d: pinHead, style: .fill(.current), opacity: 1, evenOdd: false, translate: (0, 0), lineWidth: 2),
            IconShape(d: pinHead, style: .stroke, opacity: 1, evenOdd: false, translate: (0, 0), lineWidth: 2),
        ])
}
