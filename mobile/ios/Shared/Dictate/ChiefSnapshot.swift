import Foundation

/// The project chiefs and where the accounts server is, as the app writes them down for Shortcuts, Siri and the share
/// extension.
struct ChiefSnapshot: Codable, Equatable, Sendable {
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

/// Where that snapshot is kept: a file in the App Group the app and its extensions can all read.
enum ChiefSnapshots {
    private static let fileName = "share.json"

    static func appGroup(_ bundle: Bundle = .main) -> String? {
        bundle.object(forInfoDictionaryKey: "SikemuxAppGroup") as? String
    }

    private static func file() -> URL? {
        guard let group = appGroup() else { return nil }
        return FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group)?.appendingPathComponent(
            fileName)
    }

    static func write(_ snapshot: ChiefSnapshot?) {
        guard let file = file() else {
            return print("sikemux: this build has no App Group to share with its extensions")
        }
        do {
            if let snapshot {
                try JSONEncoder().encode(snapshot).write(
                    to: file, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
            } else if FileManager.default.fileExists(atPath: file.path) {
                try FileManager.default.removeItem(at: file)
            }
        } catch {
            print("sikemux: could not write the project chiefs for its extensions: \(error)")
        }
    }

    /// Nil when the app has written nothing, as before it is signed in.
    static func read() -> ChiefSnapshot? {
        guard let file = file(), FileManager.default.fileExists(atPath: file.path) else { return nil }
        do {
            return try JSONDecoder().decode(ChiefSnapshot.self, from: Data(contentsOf: file))
        } catch {
            print("sikemux: could not read the project chiefs the app left: \(error)")
            return nil
        }
    }
}
