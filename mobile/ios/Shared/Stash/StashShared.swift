import Foundation

/// The project chiefs and where the accounts server is, as the app writes them down for its share extension.
struct ShareSnapshot: Codable, Equatable, Sendable {
    struct Chief: Codable, Equatable, Identifiable, Sendable {
        let host: String
        let hostName: String
        let projectId: String
        let project: String
        let chatId: String
        let provider: String
        let serverId: String?
        let apiUrl: String?
        var id: String { "\(host):\(projectId)" }

        init(
            host: String,
            hostName: String,
            projectId: String,
            project: String,
            chatId: String,
            provider: String,
            serverId: String? = nil,
            apiUrl: String? = nil
        ) {
            self.host = host
            self.hostName = hostName
            self.projectId = projectId
            self.project = project
            self.chatId = chatId
            self.provider = provider
            self.serverId = serverId
            self.apiUrl = apiUrl
        }
    }

    let apiUrl: String
    let chiefs: [Chief]
    let locked: Bool

    init(apiUrl: String, chiefs: [Chief], locked: Bool = false) {
        self.apiUrl = apiUrl
        self.chiefs = chiefs
        self.locked = locked
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        apiUrl = try container.decode(String.self, forKey: .apiUrl)
        chiefs = try container.decode([Chief].self, forKey: .chiefs)
        locked = try container.decodeIfPresent(Bool.self, forKey: .locked) ?? false
    }
}

/// What the app leaves for its share extension: the chats used last and where the accounts server
/// is, in the App Group both can read, and this phone's key, in a Keychain group both can read.
enum StashShared {
    private static let keyAccount = "device-key"
    private static let fileName = "share.json"

    static func appGroup(_ bundle: Bundle = .main) -> String? {
        bundle.object(forInfoDictionaryKey: "SikemuxAppGroup") as? String
    }

    static func keychainGroup(_ bundle: Bundle = .main) -> String? {
        bundle.object(forInfoDictionaryKey: "SikemuxStashKeychainGroup") as? String
    }

    private static func file() -> URL? {
        guard let group = appGroup() else { return nil }
        return FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group)?.appendingPathComponent(
            fileName)
    }

    static func write(_ snapshot: ShareSnapshot?) {
        guard let file = file() else {
            return print("sikemux: this build has no App Group to share with its extension")
        }
        do {
            if let snapshot {
                try JSONEncoder().encode(snapshot).write(
                    to: file, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
            } else if FileManager.default.fileExists(atPath: file.path) {
                try FileManager.default.removeItem(at: file)
            }
        } catch {
            print("sikemux: could not write what the share extension reads: \(error)")
        }
    }

    /// Nil when the app has written nothing, as before it is signed in.
    static func read() -> ShareSnapshot? {
        guard let file = file(), FileManager.default.fileExists(atPath: file.path) else { return nil }
        do {
            return try JSONDecoder().decode(ShareSnapshot.self, from: Data(contentsOf: file))
        } catch {
            print("sikemux: could not read what the app left for the share extension: \(error)")
            return nil
        }
    }

    static func setKey(_ hex: String?, serverId: String? = nil) {
        let account = keyAccountName(for: serverId)
        keychain.delete(account)
        guard let hex else { return }
        do {
            try keychain.write(account, hex)
        } catch {
            print("sikemux: could not give the share extension this phone's key: \(error)")
        }
    }

    static func key(serverId: String? = nil) -> String? {
        let account = keyAccountName(for: serverId)
        do {
            return try keychain.read(account)
        } catch {
            print("sikemux: could not read this phone's key: \(error)")
            return nil
        }
    }

    private static func keyAccountName(for serverId: String?) -> String {
        guard let serverId, !serverId.isEmpty, serverId != "cloud" else { return keyAccount }
        return "\(keyAccount).\(serverId)"
    }

    private static var keychain: Keychain { Keychain(service: "sikemux.stash", group: keychainGroup()) }

}
