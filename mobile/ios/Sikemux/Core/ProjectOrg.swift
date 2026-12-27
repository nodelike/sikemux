import Foundation

/// An organization as a host names it.
struct ServerOrg: Identifiable, Hashable {
    let id: String
    let name: String
    let logo: String?
}

/// What the person may do in an org's project, the most allowed first.
enum ProjectAccess: Int, Hashable {
    case open, viewOnly, archived, ended

    var isOver: Bool { self == .archived || self == .ended }

    var word: String? {
        switch self {
        case .open: nil
        case .viewOnly: String(localized: "View only")
        case .archived: String(localized: "Archived")
        case .ended: String(localized: "Not shared any more")
        }
    }
}

/// The org whose catalog holds a project. It stays with the project after the person's access ends.
struct ProjectOrg: Hashable {
    let org: ServerOrg
    let access: ProjectAccess

    /// The same project on two hosts: the one that allows more, as it heard from the org last.
    static func better(_ one: ProjectOrg?, _ other: ProjectOrg?) -> ProjectOrg? {
        guard let one, let other else { return one ?? other }
        return other.access.rawValue < one.access.rawValue ? other : one
    }
}

extension ProjectInfo {
    /// What makes the same project on several hosts one row; nil when it is only on its own host.
    var foldKey: String? {
        if let id = orgProject?.orgProjectId, !id.isEmpty { return "org:\(id)" }
        return identity.flatMap { $0.isEmpty ? nil : "id:\($0)" }
    }

    var hasAgents: Bool { chief != nil || chiefHome != nil || (agents ?? 0) > 0 }

    var access: ProjectAccess {
        guard let link = orgProject else { return .open }
        switch link.orgSyncState {
        case .revoked: return .ended
        case .archived: return .archived
        default: return link.role == .viewer || link.canWrite != true ? .viewOnly : .open
        }
    }
}

extension Workspace {
    /// A Space's home holds its chief and is no project of the person's.
    var shownProjects: [ProjectInfo] { projects.filter { $0.spaceHome != true } }

    func org(of project: ProjectInfo) -> ProjectOrg? {
        guard let link = project.orgProject else { return nil }
        let name = link.orgName ?? spaces?.first { $0.orgId == link.orgId }?.name
        return ProjectOrg(
            org: ServerOrg(
                id: link.orgId, name: name.flatMap { $0.isEmpty ? nil : $0 } ?? String(localized: "Organization"),
                logo: link.orgLogo),
            access: project.access)
    }

    /// The orgs the person is in here: those that share a project, and those with a Space and none yet.
    var orgs: [ServerOrg] {
        let sharing = projects.compactMap(org(of:)).filter { $0.access != .ended }.map(\.org)
        let spaced = (spaces ?? []).compactMap { space in
            space.orgId.map { ServerOrg(id: $0, name: space.name, logo: nil) }
        }
        return sharing + spaced
    }
}
