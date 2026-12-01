import Foundation
import Observation
import SikemuxCore
import UIKit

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

struct ArtifactItem: Identifiable, Equatable, Sendable, Codable {
    let id: String
    let title: String
    let project: String?
    let agent: String?
    let agentId: String?
    let shownAt: Int
    let versions: Int
    var life: ArtifactLife
    var shared: ArtifactShare?

    private enum CodingKeys: String, CodingKey {
        case id, title, project, agent, agentId, shownAt, versions, life, at, shared
    }

    init(
        id: String, title: String, project: String?, agent: String?, agentId: String? = nil, shownAt: Int,
        versions: Int = 1, life: ArtifactLife, shared: ArtifactShare? = nil
    ) {
        self.id = id
        self.title = title
        self.project = project?.isEmpty == false ? project : nil
        self.agent = agent?.isEmpty == false ? agent : nil
        self.agentId = agentId?.isEmpty == false ? agentId : nil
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
        let rawAgentId = try container.decodeIfPresent(String.self, forKey: .agentId)
        agentId = rawAgentId?.isEmpty == false ? rawAgentId : nil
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

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(id, forKey: .id)
        try container.encode(title, forKey: .title)
        try container.encodeIfPresent(project, forKey: .project)
        try container.encodeIfPresent(agent, forKey: .agent)
        try container.encodeIfPresent(agentId, forKey: .agentId)
        try container.encode(shownAt, forKey: .shownAt)
        try container.encode(versions, forKey: .versions)
        try container.encodeIfPresent(shared, forKey: .shared)
        switch life {
        case .kept:
            try container.encode("kept", forKey: .life)
        case .withCall:
            try container.encode("withCall", forKey: .life)
        case .goes(let at):
            try container.encode("goes", forKey: .life)
            try container.encode(at, forKey: .at)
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
    let lazyAssets: Bool?
}

struct ArtifactAssetChunk: Decodable, Sendable {
    let bytesB64: String
    let contentType: String
    let offset: UInt64
    let totalSize: UInt64
    let etag: String
}

struct CachedArtifactHtml: Codable, Equatable, Sendable {
    let html: String
    let versions: Int?
    let page: ArtifactItem?
    let lazyAssets: Bool?
    var desk: String?

    init(
        html: String, versions: Int?, page: ArtifactItem?, lazyAssets: Bool? = nil, desk: String? = nil
    ) {
        self.html = html
        self.versions = versions
        self.page = page
        self.lazyAssets = lazyAssets
        self.desk = desk
    }
}

enum ArtifactAPI {
    private struct ListParams: Encodable, Sendable {
        let project: String?
        let words: String?
    }

    private struct LazyReadParams: Encodable, Sendable {
        let id: String
        let lazyAssets: Bool
        let skipPicture: Bool
    }

    private struct ReadParams: Encodable, Sendable {
        let id: String
        let standalone: Bool
        let skipPicture: Bool
    }

    private struct AssetParams: Encodable, Sendable {
        let id: String
        let asset: String
        let offset: UInt64
        let length: UInt64
    }

    private struct ReadPictureParams: Encodable, Sendable {
        let id: String
        let skipHtml: Bool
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
        let lazyParams = LazyReadParams(id: id, lazyAssets: true, skipPicture: true)
        let doc: ArtifactDocument = try await request(connection, method: "page", params: lazyParams)
        if doc.lazyAssets == true { return doc }
        let standaloneParams = ReadParams(id: id, standalone: true, skipPicture: true)
        return try await request(connection, method: "page", params: standaloneParams)
    }

    static func readAsset(
        _ connection: Connection, id: String, asset: String, offset: UInt64, length: UInt64
    ) async throws -> ArtifactAssetChunk {
        let params = AssetParams(id: id, asset: asset, offset: offset, length: length)
        return try await request(connection, method: "pageAsset", params: params)
    }

    static func readPicture(_ connection: Connection, id: String) async throws -> String? {
        let params = ReadPictureParams(id: id, skipHtml: true, skipPicture: false)
        let doc: ArtifactDocument = try await request(connection, method: "page", params: params)
        return doc.picture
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

private enum ArtifactDiskCache {
    private static let maxBytes = 1_500_000
    private static let queue = DispatchQueue(label: "sikemux.artifact-cache", qos: .utility)
    private static let folder = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
        .appendingPathComponent("artifacts")

    private static func safe(_ raw: String) -> String {
        raw.addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? raw
    }

    private static func hash(_ text: String) -> String {
        var h: UInt32 = 5381
        for byte in text.utf8 { h = ((h &* 33) ^ UInt32(byte)) }
        return String(h, radix: 16)
    }

    private static func listFile(core: String, scope: String) -> URL {
        folder.appendingPathComponent("list-\(safe(core))-\(hash(scope)).json")
    }

    private static func htmlFile(core: String, id: String) -> URL {
        folder.appendingPathComponent("html-\(safe(core))-\(hash(id)).json")
    }

    private static func pictureFile(core: String, id: String) -> URL {
        folder.appendingPathComponent("pic-\(safe(core))-\(hash(id)).jpg")
    }

    static func loadList(core: String, scope: String) async -> [ArtifactItem]? {
        let file = listFile(core: core, scope: scope)
        return await withCheckedContinuation { done in
            queue.async {
                guard let data = try? Data(contentsOf: file),
                    let items = try? JSONDecoder().decode([ArtifactItem].self, from: data)
                else {
                    done.resume(returning: nil)
                    return
                }
                done.resume(returning: items)
            }
        }
    }

    static func saveList(core: String, scope: String, items: [ArtifactItem]) {
        let file = listFile(core: core, scope: scope)
        queue.async {
            guard let data = try? JSONEncoder().encode(items), data.count <= maxBytes else { return }
            try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try? data.write(to: file, options: .atomic)
        }
    }

    static func loadHtml(core: String, id: String) async -> CachedArtifactHtml? {
        let file = htmlFile(core: core, id: id)
        return await withCheckedContinuation { done in
            queue.async {
                guard let data = try? Data(contentsOf: file),
                    let doc = try? JSONDecoder().decode(CachedArtifactHtml.self, from: data)
                else {
                    done.resume(returning: nil)
                    return
                }
                done.resume(returning: doc)
            }
        }
    }

    static func saveHtml(core: String, id: String, doc: CachedArtifactHtml) {
        let file = htmlFile(core: core, id: id)
        queue.async {
            guard let data = try? JSONEncoder().encode(doc), data.count <= maxBytes else { return }
            try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try? data.write(to: file, options: .atomic)
        }
    }

    static func loadPicture(core: String, id: String) async -> Data? {
        let file = pictureFile(core: core, id: id)
        return await withCheckedContinuation { done in
            queue.async {
                done.resume(returning: try? Data(contentsOf: file))
            }
        }
    }

    static func savePicture(core: String, id: String, data: Data) {
        let file = pictureFile(core: core, id: id)
        queue.async {
            guard data.count <= maxBytes else { return }
            try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try? data.write(to: file, options: .atomic)
        }
    }

    static func forget(core: String) {
        let token = safe(core)
        queue.async {
            guard let files = try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)
            else { return }
            for file in files where file.lastPathComponent.contains("-\(token)-") {
                try? FileManager.default.removeItem(at: file)
            }
        }
    }
}

@MainActor @Observable
final class HostArtifacts {
    private static var kept: [String: HostArtifacts] = [:]
    private static let staleWindow: TimeInterval = 15
    private static let maxMemoryHtml = 24
    private static let maxMemoryPictures = 48
    private static let pictureRetryWindow: TimeInterval = 60

    static func of(_ core: String) -> HostArtifacts {
        if let found = kept[core] { return found }
        let made = HostArtifacts(core: core)
        kept[core] = made
        return made
    }

    static func forget(_ core: String) {
        kept.removeValue(forKey: core)
        ArtifactDiskCache.forget(core: core)
        Task { await ArtifactAssetCache.shared.forget(host: core) }
    }

    let core: String
    private(set) var items: [ArtifactItem] = []
    private(set) var byId: [String: ArtifactItem] = [:]
    private(set) var loading = false
    private(set) var hasLoaded = false
    private(set) var problem: String?

    @ObservationIgnored private var itemsByScope: [String: [ArtifactItem]] = [:]
    @ObservationIgnored private var updatedByScope: [String: Date] = [:]
    @ObservationIgnored private var hydratedScopes: Set<String> = []
    @ObservationIgnored private var htmlCache: [String: CachedArtifactHtml] = [:]
    @ObservationIgnored private var htmlOrder: [String] = []
    @ObservationIgnored private var pictureCache: [String: UIImage] = [:]
    @ObservationIgnored private var pictureOrder: [String] = []
    @ObservationIgnored private var noPicture: Set<String> = []
    @ObservationIgnored private var pictureFailedAt: [String: Date] = [:]
    @ObservationIgnored private var pictureInflight: [String: Task<UIImage?, Never>] = [:]
    @ObservationIgnored private var loadSeq = 0
    @ObservationIgnored private var lastProject: String?
    @ObservationIgnored private var lastWords = ""

    private init(core: String) {
        self.core = core
        Task { [weak self] in
            await self?.hydrateScope("")
        }
    }

    private func hydrateScope(_ scopeKey: String) async {
        guard !hydratedScopes.contains(scopeKey) else { return }
        hydratedScopes.insert(scopeKey)
        guard let cached = await ArtifactDiskCache.loadList(core: core, scope: scopeKey) else { return }
        if itemsByScope[scopeKey] == nil {
            itemsByScope[scopeKey] = cached
            for entry in cached where byId[entry.id] == nil { byId[entry.id] = entry }
            if (lastProject ?? "") == scopeKey && items.isEmpty {
                items = cached
                hasLoaded = true
            }
        }
    }

    func item(_ id: String) -> ArtifactItem? {
        byId[id] ?? items.first { $0.id == id }
    }

    func cachedHtml(_ id: String) -> CachedArtifactHtml? {
        htmlCache[id]
    }

    func cachedPicture(_ id: String) -> UIImage? {
        pictureCache[id]
    }

    func picture(_ id: String) async -> UIImage? {
        if let hit = pictureCache[id] { return hit }
        if noPicture.contains(id) { return nil }
        if let task = pictureInflight[id] { return await task.value }
        if let failedAt = pictureFailedAt[id], Date().timeIntervalSince(failedAt) < Self.pictureRetryWindow {
            return nil
        }
        let core = self.core
        let task = Task<UIImage?, Never> { [weak self] in
            if let data = await ArtifactDiskCache.loadPicture(core: core, id: id),
                let image = await Self.decodePicture(data)
            {
                self?.storePicture(id: id, image: image)
                return image
            }
            guard let connection = Hub.shared.live(core).connection else { return nil }
            do {
                guard let encoded = try await ArtifactAPI.readPicture(connection, id: id),
                    !encoded.isEmpty,
                    let data = Data(base64Encoded: encoded, options: .ignoreUnknownCharacters),
                    let image = await Self.decodePicture(data)
                else {
                    self?.noPicture.insert(id)
                    return nil
                }
                ArtifactDiskCache.savePicture(core: core, id: id, data: data)
                self?.storePicture(id: id, image: image)
                return image
            } catch {
                self?.pictureFailedAt[id] = Date()
                return nil
            }
        }
        pictureInflight[id] = task
        let image = await task.value
        pictureInflight.removeValue(forKey: id)
        return image
    }

    private func storePicture(id: String, image: UIImage) {
        pictureCache[id] = image
        pictureFailedAt.removeValue(forKey: id)
        noPicture.remove(id)
        if let idx = pictureOrder.firstIndex(of: id) { pictureOrder.remove(at: idx) }
        pictureOrder.append(id)
        while pictureOrder.count > Self.maxMemoryPictures {
            let evicted = pictureOrder.removeFirst()
            pictureCache.removeValue(forKey: evicted)
        }
    }

    private static func decodePicture(_ data: Data) async -> UIImage? {
        await Task.detached(priority: .userInitiated) { UIImage(data: data) }.value
    }

    func hydrateHtml(_ id: String) async -> CachedArtifactHtml? {
        if let hit = htmlCache[id] { return hit }
        guard let loaded = await ArtifactDiskCache.loadHtml(core: core, id: id) else { return nil }
        storeHtml(id: id, doc: loaded, writeDisk: false)
        return loaded
    }

    func storeHtml(id: String, doc: CachedArtifactHtml, writeDisk: Bool = true) {
        htmlCache[id] = doc
        if let idx = htmlOrder.firstIndex(of: id) { htmlOrder.remove(at: idx) }
        htmlOrder.append(id)
        while htmlOrder.count > Self.maxMemoryHtml {
            let evicted = htmlOrder.removeFirst()
            htmlCache.removeValue(forKey: evicted)
        }
        if let page = doc.page { record(page) }
        if writeDisk { ArtifactDiskCache.saveHtml(core: core, id: id, doc: doc) }
    }

    func record(_ item: ArtifactItem) {
        byId[item.id] = item
        if let index = items.firstIndex(where: { $0.id == item.id }) {
            items[index] = item
        }
        for (scope, list) in itemsByScope {
            if let index = list.firstIndex(where: { $0.id == item.id }) {
                var next = list
                next[index] = item
                itemsByScope[scope] = next
                ArtifactDiskCache.saveList(core: core, scope: scope, items: next)
            }
        }
        if let doc = htmlCache[item.id] {
            let updated = CachedArtifactHtml(
                html: doc.html, versions: item.versions, page: item, lazyAssets: doc.lazyAssets, desk: doc.desk
            )
            htmlCache[item.id] = updated
        }
    }

    func prefetch() {
        Task { await load(project: nil, words: "", silent: true) }
    }

    func load(project: String?, words: String, silent: Bool = false, force: Bool = false) async {
        let scopeKey = project ?? ""
        lastProject = project
        lastWords = words

        if words.isEmpty {
            await hydrateScope(scopeKey)
            if let cached = itemsByScope[scopeKey] {
                items = cached
                hasLoaded = true
                if !force, let updatedAt = updatedByScope[scopeKey],
                    Date().timeIntervalSince(updatedAt) < Self.staleWindow
                {
                    loading = false
                    return
                }
            }
        }

        guard let connection = Hub.shared.live(core).connection else {
            if !hasLoaded { loading = false }
            return
        }
        loadSeq += 1
        let seq = loadSeq
        if !silent && !hasLoaded && items.isEmpty { loading = true }
        do {
            let fetched = try await ArtifactAPI.list(connection, project: project, words: words)
            guard !Task.isCancelled, seq == loadSeq else { return }
            items = fetched
            for entry in fetched { byId[entry.id] = entry }
            if words.isEmpty {
                itemsByScope[scopeKey] = fetched
                updatedByScope[scopeKey] = Date()
                ArtifactDiskCache.saveList(core: core, scope: scopeKey, items: fetched)
            }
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
        await load(project: lastProject, words: lastWords, silent: hasLoaded, force: true)
    }

    func keep(_ id: String, keep: Bool) async throws {
        guard let connection = Hub.shared.live(core).connection else { throw ChatProblem.notConnected }
        let previous = item(id)
        if var optimistic = previous {
            optimistic.life = keep ? .kept : .withCall
            record(optimistic)
        }
        do {
            try await ArtifactAPI.keep(connection, id: id, keep: keep)
            updatedByScope.removeAll()
            Task { await refresh() }
        } catch {
            if let previous { record(previous) }
            throw error
        }
    }

    func share(_ id: String, lifetimeMs: Int, anyone: Bool) async throws -> ArtifactShare {
        guard let connection = Hub.shared.live(core).connection else { throw ChatProblem.notConnected }
        let shared = try await ArtifactAPI.share(connection, id: id, lifetimeMs: lifetimeMs, anyone: anyone)
        if var existing = item(id) {
            existing.life = .kept
            existing.shared = shared
            record(existing)
        }
        updatedByScope.removeAll()
        Task { await refresh() }
        return shared
    }

    func stopShare(_ id: String) async throws {
        guard let connection = Hub.shared.live(core).connection else { throw ChatProblem.notConnected }
        let previous = item(id)
        if var optimistic = previous {
            optimistic.shared = nil
            record(optimistic)
        }
        do {
            try await ArtifactAPI.stopShare(connection, id: id)
            updatedByScope.removeAll()
            Task { await refresh() }
        } catch {
            if let previous { record(previous) }
            throw error
        }
    }
}

enum ArtifactWords {
    static let artifacts = String(localized: "Artifacts")
    static let loadingArtifact = String(localized: "Loading artifact…")
    static let loadingArtifacts = String(localized: "Loading artifacts…")
    static let keptWhileShared = String(localized: "Kept while it is shared")
    static let withAsk = String(localized: "with its ask")

    static func shortLeft(until millis: Int, now: Date = Date()) -> String {
        let leftMs = max(0, Double(millis) - now.timeIntervalSince1970 * 1000)
        let minutes = max(1, Int((leftMs / 60_000).rounded()))
        if minutes < 60 { return String(localized: "\(minutes)m") }
        let hours = Int((Double(minutes) / 60).rounded())
        if hours < 48 { return String(localized: "\(hours)h") }
        let days = Int((Double(hours) / 24).rounded())
        return String(localized: "\(days)d")
    }

    static func lifeCompact(_ item: ArtifactItem, now: Date = Date()) -> String {
        if let share = item.shared {
            return String(localized: "\(shortLeft(until: share.expiresAt, now: now)) left")
        }
        switch item.life {
        case .kept:
            return Format.age(Format.date(millis: item.shownAt), now: now)
        case .withCall:
            return withAsk
        case .goes(let at):
            return String(localized: "\(shortLeft(until: at, now: now)) left")
        }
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
