import CryptoKit
import Foundation

struct ArtifactAssetMeta: Sendable, Equatable {
    let totalSize: UInt64
    let contentType: String
    let etag: String
}

struct ArtifactChunkKey: Sendable, Hashable {
    let host: String
    let pageId: String
    let asset: String
    let etag: String
    let chunkIndex: UInt64
}

enum ArtifactByteRange: Sendable, Equatable {
    case bounded(start: UInt64, endInclusive: UInt64)
    case openEnded(start: UInt64)
    case suffix(count: UInt64)
}

struct ArtifactResolvedRange: Sendable, Equatable {
    let start: UInt64
    let endInclusive: UInt64
    let totalSize: UInt64

    var contentLength: UInt64 { endInclusive - start + 1 }
    var contentRangeHeader: String { "bytes \(start)-\(endInclusive)/\(totalSize)" }
}

enum ArtifactRangeOutcome: Sendable, Equatable {
    case full(totalSize: UInt64)
    case partial(ArtifactResolvedRange)
    case unsatisfiable(totalSize: UInt64)

    var statusCode: Int {
        switch self {
        case .full: 200
        case .partial: 206
        case .unsatisfiable: 416
        }
    }
}

enum ArtifactRange {
    static func parse(_ header: String?) -> ArtifactByteRange? {
        guard let raw = header?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty else {
            return nil
        }
        guard raw.lowercased().hasPrefix("bytes=") else { return nil }
        let spec = raw.dropFirst("bytes=".count).trimmingCharacters(in: .whitespaces)
        guard !spec.isEmpty, !spec.contains(","), let dash = spec.firstIndex(of: "-") else {
            return nil
        }
        let startPart = spec[..<dash].trimmingCharacters(in: .whitespaces)
        let endPart = spec[spec.index(after: dash)...].trimmingCharacters(in: .whitespaces)
        if startPart.isEmpty {
            guard let count = UInt64(endPart), count > 0 else { return nil }
            return .suffix(count: count)
        }
        guard let start = UInt64(startPart) else { return nil }
        if endPart.isEmpty { return .openEnded(start: start) }
        guard let end = UInt64(endPart), end >= start else { return nil }
        return .bounded(start: start, endInclusive: end)
    }

    static func resolve(header: String?, totalSize: UInt64) -> ArtifactRangeOutcome {
        guard let header, !header.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            return .full(totalSize: totalSize)
        }
        guard let parsed = parse(header) else {
            return .full(totalSize: totalSize)
        }
        guard totalSize > 0 else { return .unsatisfiable(totalSize: 0) }
        switch parsed {
        case .bounded(let start, let end):
            guard start < totalSize else { return .unsatisfiable(totalSize: totalSize) }
            let clamped = min(end, totalSize - 1)
            return .partial(ArtifactResolvedRange(start: start, endInclusive: clamped, totalSize: totalSize))
        case .openEnded(let start):
            guard start < totalSize else { return .unsatisfiable(totalSize: totalSize) }
            return .partial(ArtifactResolvedRange(start: start, endInclusive: totalSize - 1, totalSize: totalSize))
        case .suffix(let count):
            let start = count >= totalSize ? 0 : totalSize - count
            return .partial(ArtifactResolvedRange(start: start, endInclusive: totalSize - 1, totalSize: totalSize))
        }
    }

    static func headers(
        for outcome: ArtifactRangeOutcome, contentType: String, etag: String? = nil
    ) -> [String: String] {
        var result: [String: String] = [
            "Accept-Ranges": "bytes",
            "Cache-Control": "no-cache",
            "Content-Type": contentType,
        ]
        if let etag, !etag.isEmpty { result["ETag"] = etag }
        switch outcome {
        case .full(let totalSize):
            result["Content-Length"] = String(totalSize)
        case .partial(let range):
            result["Content-Range"] = range.contentRangeHeader
            result["Content-Length"] = String(range.contentLength)
        case .unsatisfiable(let totalSize):
            result["Content-Range"] = "bytes */\(totalSize)"
            result["Content-Length"] = "0"
        }
        return result
    }
}

actor ArtifactAssetCache {
    static let defaultMaxBytes: Int64 = 256 * 1024 * 1024
    static let chunkSize: UInt64 = 512 * 1024
    static let shared = ArtifactAssetCache()

    private let directory: URL
    private let maxBytes: Int64
    private var initialized = false
    private var entries: [String: Int64] = [:]
    private var order: [String] = []
    private var totalBytes: Int64 = 0
    private var metas: [String: ArtifactAssetMeta] = [:]

    init(
        directory: URL = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("artifact-chunks", isDirectory: true),
        maxBytes: Int64 = ArtifactAssetCache.defaultMaxBytes
    ) {
        self.directory = directory
        self.maxBytes = maxBytes
    }

    /// `shownAt` is the revision of the page asking: an overwrite can reuse an asset's name.
    func meta(host: String, pageId: String, shownAt: Int, asset: String) -> ArtifactAssetMeta? {
        metas[metaKey(host: host, pageId: pageId, shownAt: shownAt, asset: asset)]
    }

    func putMeta(host: String, pageId: String, shownAt: Int, asset: String, meta: ArtifactAssetMeta) {
        metas[metaKey(host: host, pageId: pageId, shownAt: shownAt, asset: asset)] = meta
    }

    func get(_ key: ArtifactChunkKey) -> Data? {
        ensureInitialized()
        let name = fileName(for: key)
        guard entries[name] != nil else { return nil }
        let file = directory.appendingPathComponent(name)
        guard let data = try? Data(contentsOf: file) else {
            removeEntry(named: name)
            return nil
        }
        touch(name)
        try? FileManager.default.setAttributes([.modificationDate: Date()], ofItemAtPath: file.path)
        return data
    }

    func put(_ key: ArtifactChunkKey, data: Data) {
        let size = Int64(data.count)
        guard size <= maxBytes else { return }
        ensureInitialized()
        let fm = FileManager.default
        if !fm.fileExists(atPath: directory.path) {
            try? fm.createDirectory(at: directory, withIntermediateDirectories: true)
        }
        let name = fileName(for: key)
        let target = directory.appendingPathComponent(name)
        do {
            try data.write(to: target, options: .atomic)
            try? fm.setAttributes([.modificationDate: Date()], ofItemAtPath: target.path)
        } catch {
            return
        }
        let previous = entries[name] ?? 0
        entries[name] = size
        totalBytes = max(0, totalBytes - previous + size)
        touch(name)
        evictIfNeeded(protecting: name)
    }

    func forget(host: String) {
        let prefix = "\(host)\u{0000}"
        metas = metas.filter { !$0.key.hasPrefix(prefix) }
    }

    private func ensureInitialized() {
        guard !initialized else { return }
        initialized = true
        let fm = FileManager.default
        guard
            let files = try? fm.contentsOfDirectory(
                at: directory,
                includingPropertiesForKeys: [.contentModificationDateKey, .fileSizeKey, .isRegularFileKey]
            )
        else { return }
        let chunks = files.compactMap { url -> (name: String, size: Int64, modified: Date)? in
            guard url.pathExtension == "chunk",
                let values = try? url.resourceValues(forKeys: [
                    .contentModificationDateKey, .fileSizeKey, .isRegularFileKey,
                ]),
                values.isRegularFile == true
            else { return nil }
            return (
                url.lastPathComponent,
                Int64(values.fileSize ?? 0),
                values.contentModificationDate ?? .distantPast
            )
        }
        .sorted { $0.modified < $1.modified }

        for item in chunks {
            entries[item.name] = item.size
            order.append(item.name)
            totalBytes += item.size
        }
        evictIfNeeded(protecting: nil)
    }

    private func touch(_ name: String) {
        if let idx = order.firstIndex(of: name) { order.remove(at: idx) }
        order.append(name)
    }

    private func removeEntry(named name: String) {
        if let size = entries.removeValue(forKey: name) {
            totalBytes = max(0, totalBytes - size)
        }
        if let idx = order.firstIndex(of: name) { order.remove(at: idx) }
    }

    private func evictIfNeeded(protecting protected: String?) {
        guard totalBytes > maxBytes else { return }
        let fm = FileManager.default
        var index = 0
        while totalBytes > maxBytes, index < order.count {
            let candidate = order[index]
            if candidate == protected {
                index += 1
                continue
            }
            order.remove(at: index)
            if let size = entries.removeValue(forKey: candidate) {
                totalBytes = max(0, totalBytes - size)
            }
            try? fm.removeItem(at: directory.appendingPathComponent(candidate))
        }
    }

    private func metaKey(host: String, pageId: String, shownAt: Int, asset: String) -> String {
        "\(host)\u{0000}\(pageId)\u{0000}\(shownAt)\u{0000}\(asset)"
    }

    private func fileName(for key: ArtifactChunkKey) -> String {
        let raw = "\(key.host)\u{0000}\(key.pageId)\u{0000}\(key.asset)\u{0000}\(key.etag)\u{0000}\(key.chunkIndex)"
        let digest = SHA256.hash(data: Data(raw.utf8))
        let hex = digest.map { String(format: "%02x", $0) }.joined()
        return "\(hex).chunk"
    }
}
