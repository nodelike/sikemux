import Foundation
import SwiftUI

/// The host's words for its projects and what runs in them, as every device screen names them.
extension DeviceView {
    func project(at place: String) -> ProjectInfo? {
        workspace.projects.first { $0.id == place || $0.path == place }
    }

    func project(id: String?) -> ProjectInfo? {
        workspace.projects.first { $0.id == id }
    }

    /// The name of the project with this id or folder, else the last folder of `path`.
    func projectName(_ place: String, path: String? = nil) -> String {
        project(at: place)?.name ?? folderName(path ?? place)
    }

    /// The id of the project the host says the agent is in; none for one outside every project.
    func projectOf(agent agentId: String) -> String? {
        inbox.agents.first { $0.agentId == agentId }?.project
    }
}

func folderName(_ path: String) -> String {
    path.split(separator: "/").last.map(String.init) ?? path
}

/// Whether something on the host is in the project and for the agent the screen shows; a nil provider shows all.
func listed(_ scope: ProjectInfo?, _ provider: String?, project: String?, type: String?) -> Bool {
    (scope == nil || project == scope?.id) && (provider == nil || type == provider)
}

/// The agent list's groups folded shut, by key, as the Mac's rail keeps its own.
@MainActor @Observable
final class Folded {
    enum Group: String {
        case snoozed
        case snoozedAsks
    }

    static let shared = Folded()
    private static let key = "sikemux.folded-agent-groups"

    private(set) var shut: Set<Group> =
        UserDefaults.standard.stringArray(forKey: key).map {
            Set($0.compactMap(Group.init))
        } ?? []

    func toggle(_ group: Group) {
        if shut.contains(group) { shut.remove(group) } else { shut.insert(group) }
        UserDefaults.standard.set(shut.map(\.rawValue), forKey: Self.key)
    }

    /// The agents whose teams are expanded open, by id; any unseen team starts folded shut.
    private(set) var openTeams = Set(UserDefaults.standard.stringArray(forKey: openTeamsKey) ?? [])
    private static let openTeamsKey = "sikemux.open-agent-teams"

    func isTeamOpen(_ agentId: String) -> Bool {
        openTeams.contains(agentId)
    }

    func toggleTeam(_ agentId: String) {
        if openTeams.contains(agentId) { openTeams.remove(agentId) } else { openTeams.insert(agentId) }
        UserDefaults.standard.set(Array(openTeams), forKey: Self.openTeamsKey)
    }

    func unfoldTeam(_ agentId: String) {
        guard openTeams.insert(agentId).inserted else { return }
        UserDefaults.standard.set(Array(openTeams), forKey: Self.openTeamsKey)
    }
}

extension HostKind {
    var icon: IconDef {
        switch self {
        case .server: Icons.server
        case .laptop, .unknown: Icons.laptop
        }
    }
}

func resolveHostKind(
    viewKind: HostKind? = nil,
    infoKind: HostKind? = nil,
    savedKind: HostKind? = nil
) -> HostKind {
    if let viewKind, viewKind != .unknown { return viewKind }
    if let infoKind, infoKind != .unknown { return infoKind }
    if let savedKind, savedKind != .unknown { return savedKind }
    return .laptop
}

extension WireDevice {
    var hostKind: HostKind { .laptop }
}
