import Foundation
import WebKit

@MainActor
final class ArtifactSchemeHandler: NSObject, WKURLSchemeHandler {
    static let scheme = "sikemux-page"
    static let host = "artifact"

    static func documentURL(pageId: String) -> URL {
        var components = URLComponents()
        components.scheme = scheme
        components.host = host
        components.path = "/\(pageId).html"
        return components.url!
    }

    private var core: String
    private var pageId: String
    private var html: String
    private var shownAt: Int
    private let cache: ArtifactAssetCache
    private var activeTasks: [ObjectIdentifier: Task<Void, Never>] = [:]

    init(core: String, pageId: String, html: String, shownAt: Int, cache: ArtifactAssetCache = .shared) {
        self.core = core
        self.pageId = pageId
        self.html = html
        self.shownAt = shownAt
        self.cache = cache
    }

    func update(core: String, pageId: String, html: String, shownAt: Int) {
        self.core = core
        self.pageId = pageId
        self.html = html
        self.shownAt = shownAt
    }

    func cancelAll() {
        for task in activeTasks.values { task.cancel() }
        activeTasks.removeAll()
    }

    func webView(_ webView: WKWebView, start urlSchemeTask: any WKURLSchemeTask) {
        guard let url = urlSchemeTask.request.url else {
            finishStatus(urlSchemeTask, url: Self.documentURL(pageId: pageId), statusCode: 400)
            return
        }
        let encodedPath = URLComponents(url: url, resolvingAgainstBaseURL: false)?.percentEncodedPath ?? url.path
        if encodedPath == "/\(pageId).html" {
            let data = Data(html.utf8)
            let headers = [
                "Content-Type": "text/html; charset=utf-8",
                "Content-Length": String(data.count),
            ]
            if let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: headers)
            {
                urlSchemeTask.didReceive(response)
                urlSchemeTask.didReceive(data)
                urlSchemeTask.didFinish()
            }
            return
        }

        let prefix = "/\(pageId)/"
        guard encodedPath.hasPrefix(prefix) else {
            finishStatus(urlSchemeTask, url: url, statusCode: 404)
            return
        }
        let asset = String(encodedPath.dropFirst(prefix.count))
        let rangeHeader = urlSchemeTask.request.value(forHTTPHeaderField: "Range")
        let taskId = ObjectIdentifier(urlSchemeTask)
        let core = self.core
        let pageId = self.pageId
        let shownAt = self.shownAt
        let cache = self.cache

        let streamTask = Task { @MainActor [weak self] in
            guard let self else { return }
            defer { self.activeTasks.removeValue(forKey: taskId) }
            await self.streamAsset(
                taskId: taskId,
                schemeTask: urlSchemeTask,
                url: url,
                core: core,
                pageId: pageId,
                shownAt: shownAt,
                asset: asset,
                rangeHeader: rangeHeader,
                cache: cache
            )
        }
        activeTasks[taskId] = streamTask
    }

    func webView(_ webView: WKWebView, stop urlSchemeTask: any WKURLSchemeTask) {
        let taskId = ObjectIdentifier(urlSchemeTask)
        activeTasks.removeValue(forKey: taskId)?.cancel()
    }

    private func streamAsset(
        taskId: ObjectIdentifier,
        schemeTask: any WKURLSchemeTask,
        url: URL,
        core: String,
        pageId: String,
        shownAt: Int,
        asset: String,
        rangeHeader: String?,
        cache: ArtifactAssetCache
    ) async {
        do {
            let meta = try await resolveMeta(
                core: core, pageId: pageId, shownAt: shownAt, asset: asset, cache: cache)
            guard !Task.isCancelled, activeTasks[taskId] != nil else { return }

            let outcome = ArtifactRange.resolve(header: rangeHeader, totalSize: meta.totalSize)
            let headers = ArtifactRange.headers(for: outcome, contentType: meta.contentType, etag: meta.etag)
            guard
                let response = HTTPURLResponse(
                    url: url, statusCode: outcome.statusCode, httpVersion: "HTTP/1.1", headerFields: headers
                )
            else {
                return
            }
            schemeTask.didReceive(response)

            let span: (start: UInt64, endInclusive: UInt64)?
            switch outcome {
            case .unsatisfiable:
                span = nil
            case .full(let totalSize):
                span = totalSize > 0 ? (0, totalSize - 1) : nil
            case .partial(let range):
                span = (range.start, range.endInclusive)
            }
            guard let span else {
                if activeTasks[taskId] != nil { schemeTask.didFinish() }
                return
            }

            let chunkSize = ArtifactAssetCache.chunkSize
            var cursor = span.start
            var activeEtag = meta.etag
            while cursor <= span.endInclusive {
                guard !Task.isCancelled, activeTasks[taskId] != nil else { return }
                let chunkIndex = cursor / chunkSize
                let chunkData = try await loadChunk(
                    core: core,
                    pageId: pageId,
                    shownAt: shownAt,
                    asset: asset,
                    etag: activeEtag,
                    chunkIndex: chunkIndex,
                    chunkSize: chunkSize,
                    cache: cache,
                    onEtagChanged: { activeEtag = $0 }
                )
                guard !Task.isCancelled, activeTasks[taskId] != nil else { return }
                let withinChunk = Int(cursor - chunkIndex * chunkSize)
                guard withinChunk < chunkData.count else { break }
                let remaining = span.endInclusive - cursor + 1
                let count = min(Int(remaining), chunkData.count - withinChunk)
                let slice = chunkData.subdata(in: withinChunk..<(withinChunk + count))
                schemeTask.didReceive(slice)
                cursor += UInt64(count)
            }
            if !Task.isCancelled, activeTasks[taskId] != nil {
                schemeTask.didFinish()
            }
        } catch {
            guard !Task.isCancelled, activeTasks[taskId] != nil else { return }
            schemeTask.didFailWithError(error)
        }
    }

    private func resolveMeta(
        core: String, pageId: String, shownAt: Int, asset: String, cache: ArtifactAssetCache
    ) async throws -> ArtifactAssetMeta {
        if let cached = await cache.meta(host: core, pageId: pageId, shownAt: shownAt, asset: asset) {
            return cached
        }
        guard let connection = Hub.shared.live(core).connection else {
            throw ChatProblem.notConnected
        }
        let first = try await ArtifactAPI.readAsset(
            connection, id: pageId, asset: asset, offset: 0, length: ArtifactAssetCache.chunkSize
        )
        let meta = ArtifactAssetMeta(
            totalSize: first.totalSize, contentType: first.contentType, etag: first.etag
        )
        await cache.putMeta(host: core, pageId: pageId, shownAt: shownAt, asset: asset, meta: meta)
        if !first.bytesB64.isEmpty, let decoded = Data(base64Encoded: first.bytesB64) {
            await cache.put(
                ArtifactChunkKey(host: core, pageId: pageId, asset: asset, etag: first.etag, chunkIndex: 0),
                data: decoded
            )
        }
        return meta
    }

    private func loadChunk(
        core: String,
        pageId: String,
        shownAt: Int,
        asset: String,
        etag: String,
        chunkIndex: UInt64,
        chunkSize: UInt64,
        cache: ArtifactAssetCache,
        onEtagChanged: (String) -> Void
    ) async throws -> Data {
        let key = ArtifactChunkKey(host: core, pageId: pageId, asset: asset, etag: etag, chunkIndex: chunkIndex)
        if let cached = await cache.get(key) { return cached }
        guard let connection = Hub.shared.live(core).connection else {
            throw ChatProblem.notConnected
        }
        let chunk = try await ArtifactAPI.readAsset(
            connection, id: pageId, asset: asset, offset: chunkIndex * chunkSize, length: chunkSize
        )
        let decoded = chunk.bytesB64.isEmpty ? Data() : (Data(base64Encoded: chunk.bytesB64) ?? Data())
        if chunk.etag == etag {
            await cache.put(key, data: decoded)
        } else {
            onEtagChanged(chunk.etag)
            await cache.putMeta(
                host: core,
                pageId: pageId,
                shownAt: shownAt,
                asset: asset,
                meta: ArtifactAssetMeta(totalSize: chunk.totalSize, contentType: chunk.contentType, etag: chunk.etag)
            )
            await cache.put(
                ArtifactChunkKey(host: core, pageId: pageId, asset: asset, etag: chunk.etag, chunkIndex: chunkIndex),
                data: decoded
            )
        }
        return decoded
    }

    private func finishStatus(_ task: any WKURLSchemeTask, url: URL, statusCode: Int) {
        let headers = ["Content-Type": "text/plain; charset=utf-8", "Content-Length": "0"]
        if let response = HTTPURLResponse(
            url: url, statusCode: statusCode, httpVersion: "HTTP/1.1", headerFields: headers
        ) {
            task.didReceive(response)
            task.didFinish()
        }
    }
}
