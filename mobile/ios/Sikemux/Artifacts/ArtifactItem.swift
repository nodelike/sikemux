import Foundation

struct ArtifactShare: Codable, Equatable, Sendable {
    let url: String
    let expiresAt: Int
    let anyone: Bool
    let problem: String?
}

enum ArtifactLife: Equatable, Sendable {
    case withCall
    case goes(at: Int)
}

struct ArtifactItem: Identifiable, Equatable, Sendable, Codable {
    let id: String
    let title: String
    let project: String?
    let agent: String?
    let agentId: String?
    let shownAt: Int
    let version: Int
    let versions: Int
    let latestId: String?
    var pinned: Bool
    var life: ArtifactLife
    var shared: ArtifactShare?

    private enum CodingKeys: String, CodingKey {
        case id, title, project, agent, agentId, shownAt, version, versions, latestId, pinned, life, at, shared
    }

    init(
        id: String, title: String, project: String?, agent: String?, agentId: String? = nil, shownAt: Int,
        version: Int = 0, versions: Int = 1, latestId: String? = nil, pinned: Bool = false, life: ArtifactLife,
        shared: ArtifactShare? = nil
    ) {
        self.id = id
        self.title = title
        self.project = project?.isEmpty == false ? project : nil
        self.agent = agent?.isEmpty == false ? agent : nil
        self.agentId = agentId?.isEmpty == false ? agentId : nil
        self.shownAt = shownAt
        self.version = version
        self.versions = versions
        self.latestId = latestId?.isEmpty == false ? latestId : nil
        self.pinned = pinned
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
        version = try container.decodeIfPresent(Int.self, forKey: .version) ?? 0
        versions = try container.decodeIfPresent(Int.self, forKey: .versions) ?? 1
        let rawLatestId = try container.decodeIfPresent(String.self, forKey: .latestId)
        latestId = rawLatestId?.isEmpty == false ? rawLatestId : nil
        pinned = try container.decodeIfPresent(Bool.self, forKey: .pinned) ?? false
        shared = try container.decodeIfPresent(ArtifactShare.self, forKey: .shared)
        let rawLife = try container.decodeIfPresent(String.self, forKey: .life)
        switch rawLife {
        case "withCall":
            life = .withCall
        case "goes":
            let at = try container.decodeIfPresent(Int.self, forKey: .at) ?? 0
            life = .goes(at: at)
        default:
            life = .withCall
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
        if version > 0 { try container.encode(version, forKey: .version) }
        try container.encode(versions, forKey: .versions)
        try container.encodeIfPresent(latestId, forKey: .latestId)
        if pinned {
            try container.encode(pinned, forKey: .pinned)
        }
        try container.encodeIfPresent(shared, forKey: .shared)
        switch life {
        case .withCall:
            try container.encode("withCall", forKey: .life)
        case .goes(let at):
            try container.encode("goes", forKey: .life)
            try container.encode(at, forKey: .at)
        }
    }
}

/// A page's HTML as the phone keeps it, with the listing it was read under.
struct CachedArtifactHtml: Codable, Equatable, Sendable {
    let html: String
    let page: ArtifactItem?
    let lazyAssets: Bool?
    let desk: String?

    /// Whether this is still what the host shows. `shownAt` moves on every overwrite.
    func isCurrent(_ latest: ArtifactItem?) -> Bool {
        guard let page, let latest else { return false }
        return page.id == latest.id && page.shownAt == latest.shownAt
    }
}
