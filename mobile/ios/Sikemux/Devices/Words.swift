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

    /// The agents whose teams are folded shut, by id.
    private(set) var teams = Set(UserDefaults.standard.stringArray(forKey: teamsKey) ?? [])
    private static let teamsKey = "sikemux.folded-agent-teams"

    func toggleTeam(_ agentId: String) {
        if teams.contains(agentId) { teams.remove(agentId) } else { teams.insert(agentId) }
        UserDefaults.standard.set(Array(teams), forKey: Self.teamsKey)
    }

    func unfoldTeam(_ agentId: String) {
        guard teams.remove(agentId) != nil else { return }
        UserDefaults.standard.set(Array(teams), forKey: Self.teamsKey)
    }
}

extension HostKind {
    var icon: IconDef {
        switch self {
        case .laptop: Icons.laptop
        case .server, .unknown: Icons.server
        }
    }

    func tint(in palette: Palette) -> Color {
        switch self {
        case .laptop: palette.host
        case .server, .unknown: palette.ssh
        }
    }
}

func resolveHostKind(
    viewKind: HostKind? = nil,
    infoKind: HostKind? = nil,
    savedKind: HostKind? = nil,
    platform: Platform? = nil,
    model: String? = nil
) -> HostKind {
    if let viewKind, viewKind != .unknown { return viewKind }
    if let infoKind, infoKind != .unknown { return infoKind }
    if let savedKind, savedKind != .unknown { return savedKind }
    let hostModel = model.flatMap { $0.isEmpty ? nil : $0 }
    if let platform, platform != .unknown {
        if platform != .macos { return .server }
        if let hostModel, !hostModel.localizedCaseInsensitiveContains("book") { return .server }
        return .laptop
    }
    if let hostModel {
        return hostModel.localizedCaseInsensitiveContains("book") ? .laptop : .server
    }
    return .laptop
}

extension WireDevice {
    var hostKind: HostKind {
        resolveHostKind(platform: platform)
    }
}
