import Foundation
import Observation
import SikemuxCore
import UIKit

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

    private struct WithoutHtmlParams: Encodable, Sendable {
        let id: String
        let skipHtml: Bool
        let skipPicture: Bool
    }

    private struct PinParams: Encodable, Sendable {
        let id: String
        let pinned: Bool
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

    static func readPicture(_ connection: Connection, id: String) async throws -> ArtifactDocument {
        try await request(
            connection, method: "page", params: WithoutHtmlParams(id: id, skipHtml: true, skipPicture: false))
    }

    /// The page's listing as the host has it now, without its content.
    static func latest(_ connection: Connection, id: String) async throws -> ArtifactItem? {
        let doc: ArtifactDocument = try await request(
            connection, method: "page", params: WithoutHtmlParams(id: id, skipHtml: true, skipPicture: true))
        return doc.page
    }

    static func pin(_ connection: Connection, id: String, pinned: Bool) async throws {
        let params = PinParams(id: id, pinned: pinned)
        _ = try await send(connection, method: "pinPage", params: params)
    }

    static func share(_ connection: Connection, id: String) async throws -> ArtifactShare {
        let params = ShareParams(id: id, lifetimeMs: 0, anyone: true, told: true)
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

    static func request<P: Encodable, A: Decodable>(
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

    private static func pictureFile(core: String, id: String, shownAt: Int) -> URL {
        folder.appendingPathComponent("pic-\(safe(core))-\(hash(id))-\(shownAt).jpg")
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

    static func loadPicture(core: String, id: String, shownAt: Int) async -> Data? {
        let file = pictureFile(core: core, id: id, shownAt: shownAt)
        return await withCheckedContinuation { done in
            queue.async {
                done.resume(returning: try? Data(contentsOf: file))
            }
        }
    }

    static func savePicture(core: String, id: String, shownAt: Int, data: Data) {
        let file = pictureFile(core: core, id: id, shownAt: shownAt)
        queue.async {
            guard data.count <= maxBytes else { return }
            try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            let older = "pic-\(safe(core))-\(hash(id))"
            let files =
                (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? []
            for stale in files where stale.lastPathComponent.hasPrefix(older) && stale != file {
                try? FileManager.default.removeItem(at: stale)
            }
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
    @ObservationIgnored private var pictureCache: [String: (shownAt: Int, image: UIImage)] = [:]
    @ObservationIgnored private var pictureOrder: [String] = []
    @ObservationIgnored private var noPicture: [String: Int] = [:]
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
        guard let hit = pictureCache[id], hit.shownAt == item(id)?.shownAt else { return nil }
        return hit.image
    }

    func picture(_ id: String) async -> UIImage? {
        if let hit = cachedPicture(id) { return hit }
        let known = item(id)?.shownAt
        if let known, noPicture[id] == known { return nil }
        let inflightKey = "\(id)|\(known ?? 0)"
        if let task = pictureInflight[inflightKey] { return await task.value }
        if let failedAt = pictureFailedAt[id], Date().timeIntervalSince(failedAt) < Self.pictureRetryWindow {
            return nil
        }
        let core = self.core
        let task = Task<UIImage?, Never> { [weak self] in
            if let known, let data = await ArtifactDiskCache.loadPicture(core: core, id: id, shownAt: known),
                let image = await Self.decodePicture(data)
            {
                self?.storePicture(id: id, shownAt: known, image: image)
                return image
            }
            guard let connection = Hub.shared.live(core).connection else { return nil }
            do {
                let doc = try await ArtifactAPI.readPicture(connection, id: id)
                let shownAt = doc.page?.shownAt ?? known ?? 0
                guard let encoded = doc.picture, !encoded.isEmpty,
                    let data = Data(base64Encoded: encoded, options: .ignoreUnknownCharacters),
                    let image = await Self.decodePicture(data)
                else {
                    self?.noPicture[id] = shownAt
                    if let page = doc.page { self?.record(page) }
                    return nil
                }
                ArtifactDiskCache.savePicture(core: core, id: id, shownAt: shownAt, data: data)
                self?.storePicture(id: id, shownAt: shownAt, image: image)
                if let page = doc.page { self?.record(page) }
                return image
            } catch {
                self?.pictureFailedAt[id] = Date()
                return nil
            }
        }
        pictureInflight[inflightKey] = task
        let image = await task.value
        pictureInflight.removeValue(forKey: inflightKey)
        return image
    }

    private func storePicture(id: String, shownAt: Int, image: UIImage) {
        pictureCache[id] = (shownAt, image)
        pictureFailedAt.removeValue(forKey: id)
        noPicture.removeValue(forKey: id)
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
        if let hit = htmlCache[id] { return hit }
        storeHtml(id: id, doc: loaded, writeDisk: false)
        if item(id) == nil, let page = loaded.page { record(page) }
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
        if writeDisk { ArtifactDiskCache.saveHtml(core: core, id: id, doc: doc) }
    }

    func record(_ item: ArtifactItem) {
        if byId[item.id] == item { return }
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

    func pin(_ id: String, pinned: Bool) async throws {
        guard let connection = Hub.shared.live(core).connection else { throw ChatProblem.notConnected }
        let previous = item(id)
        if var optimistic = previous {
            optimistic.pinned = pinned
            record(optimistic)
        }
        do {
            try await ArtifactAPI.pin(connection, id: id, pinned: pinned)
            updatedByScope.removeAll()
            Task { await refresh() }
        } catch {
            if let previous { record(previous) }
            throw error
        }
    }

    func share(_ id: String) async throws -> ArtifactShare {
        guard let connection = Hub.shared.live(core).connection else { throw ChatProblem.notConnected }
        let shared = try await ArtifactAPI.share(connection, id: id)
        if var existing = item(id) {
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
    static let artifacts = String(localized: "Library")
    static let loadingArtifact = String(localized: "Loading artifact…")
    static let loadingArtifacts = String(localized: "Loading library…")
    static let withAsk = String(localized: "with its ask")

    static func empty(words: String, project: Bool) -> String {
        if !words.isEmpty { return String(localized: "No item matches “\(words)”.") }
        return project
            ? String(localized: "What your agents make for this project shows up here.")
            : String(localized: "What your agents make shows up here.")
    }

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
        if item.shared != nil {
            return String(localized: "shared")
        }
        switch item.life {
        case .withCall:
            return withAsk
        case .goes(let at):
            return String(localized: "\(shortLeft(until: at, now: now)) left")
        }
    }

    static func pinAccessibility(_ item: ArtifactItem?) -> String {
        item?.pinned == true ? String(localized: "Unpin") : String(localized: "Pin to top")
    }
}
