import Foundation

extension StashItem: Identifiable {
    var carriesFile: Bool { kind == .image || kind == .video || kind == .file }
}

/// A file on this phone to stash.
struct StashFile {
    let url: URL
    let name: String
    let mime: String
}

/// The account's stash on the owning accounts server (defaults to the active server plane).
@MainActor
enum StashAPI {
    private static func client(serverId: ServerId? = nil, hostKey: String? = nil) -> AccountAPIClient {
        if let serverId {
            return ServerRegistry.shared.plane(forServerId: serverId).api
        }
        if let hostKey {
            return ServerRegistry.shared.plane(forHost: hostKey).api
        }
        return ServerRegistry.shared.activePlane.api
    }

    static func list(cursor: String?, serverId: ServerId? = nil) async throws -> StashList {
        var path = "/v1/stash?taken=false"
        if let cursor {
            path += "&cursor=\(cursor.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) ?? cursor)"
        }
        return try await client(serverId: serverId).send("GET", path)
    }

    static func take(_ id: String, serverId: ServerId? = nil) async throws {
        let safeId = try safePathSegment(id)
        _ = try await client(serverId: serverId).send(
            "PATCH", "/v1/stash/\(safeId)", body: StashUpdate(taken: true), as: StashItem.self)
    }

    static func delete(_ id: String, serverId: ServerId? = nil) async throws {
        let safeId = try safePathSegment(id)
        try await client(serverId: serverId).send("DELETE", "/v1/stash/\(safeId)")
    }

    static func seen(at: String, serverId: ServerId? = nil) async throws -> String {
        try await client(serverId: serverId).send(
            "PUT", "/v1/stash/seen", body: StashSeen(at: at), as: StashSeen.self
        ).at
    }

    /// Stashes a whole prompt as one item: its text, then each file under it. The server shows it only once every
    /// file is in; one that could not finish is taken back.
    static func stashPrompt(
        text: String, files: [StashFile], serverId: ServerId? = nil, hostKey: String? = nil
    ) async throws -> StashItem {
        let api = client(serverId: serverId, hostKey: hostKey)
        let add = StashAdd.prompt(StashAddPrompt(text: text, attachmentCount: files.count))
        let item = try await api.send("POST", "/v1/stash", body: add, as: StashItem.self)
        do {
            for file in files { _ = try await upload(file, prompt: item.id, serverId: serverId, hostKey: hostKey) }
        } catch {
            do { try await api.send("DELETE", "/v1/stash/\(try safePathSegment(item.id))") } catch {
                print("sikemux: could not take back a half-stashed prompt: \(error)")
            }
            throw error
        }
        return item
    }

    /// Stashes a file as its bytes, read from disk as it goes.
    static func upload(
        _ file: StashFile, prompt: String? = nil, serverId: ServerId? = nil, hostKey: String? = nil
    ) async throws -> StashItem {
        try await client(serverId: serverId, hostKey: hostKey).upload(
            "/v1/stash", file: file.url, headers: StashRules.headers(mime: file.mime, name: file.name, prompt: prompt))
    }

    /// Brings a stashed file down to this phone, once.
    static func download(_ item: StashItem, serverId: ServerId? = nil) async throws -> URL {
        let safeId = try safePathSegment(item.id)
        let safeName = safeFileName(item.name)
        let root = URL.cachesDirectory.appending(path: "stash", directoryHint: .isDirectory).standardizedFileURL
        let folder = root.appending(component: safeId, directoryHint: .isDirectory).standardizedFileURL
        let destination = folder.appending(component: safeName).standardizedFileURL
        guard folder.path.hasPrefix(root.path + "/"), destination.path.hasPrefix(folder.path + "/") else {
            throw ApiProblem(status: nil, code: nil, message: String(localized: "Invalid stash file path."))
        }
        if FileManager.default.fileExists(atPath: destination.path) { return destination }
        let file = try await client(serverId: serverId).download("/v1/stash/\(safeId)/file")
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            if FileManager.default.fileExists(atPath: destination.path) {
                try? FileManager.default.removeItem(at: file)
                return destination
            }
            try FileManager.default.moveItem(at: file, to: destination)
            return destination
        } catch {
            try? FileManager.default.removeItem(at: file)
            throw error
        }
    }

    private static func safePathSegment(_ raw: String) throws -> String {
        guard !raw.isEmpty, raw != ".", raw != "..",
            !raw.contains("/"), !raw.contains("\\"), !raw.contains("\0")
        else {
            throw ApiProblem(status: nil, code: nil, message: String(localized: "Invalid stash item."))
        }
        return raw.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? raw
    }

    private static func safeFileName(_ raw: String?) -> String {
        let base =
            (raw ?? "")
            .split(whereSeparator: { $0 == "/" || $0 == "\\" })
            .last
            .map(String.init)?
            .replacingOccurrences(of: "\0", with: "")
            .trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if base.isEmpty || base == "." || base == ".." { return "file" }
        return base
    }
}
