import Foundation

/// What a project or a Space is marked with, wherever it is named.
enum PlaceMark: Hashable {
    case org(ProjectOrg)
    /// A Space's own icon, by the name the core gives it.
    case icon(String?)
    /// A project that is not in an org's catalog.
    case folder
}

/// Where an agent works, by the name and mark the person knows it by.
struct ProjectPlace: Hashable {
    let name: String
    let mark: PlaceMark
}

extension DeviceView {
    /// The project's own name and mark, or those of the Space whose home it is.
    func place(of project: ProjectInfo) -> ProjectPlace {
        if project.spaceHome == true,
            let space = workspace.spaces?.first(where: { "space-home:\($0.id)" == project.id })
        {
            guard let org = org(of: space) else { return ProjectPlace(name: space.name, mark: .icon(space.icon)) }
            return ProjectPlace(name: org.name, mark: .org(ProjectOrg(org: org, access: .open)))
        }
        return ProjectPlace(name: project.name, mark: workspace.org(of: project).map(PlaceMark.org) ?? .folder)
    }

    /// The place at `path`, as an ask names its project. A project this host has not listed goes by its folder's name.
    func place(at path: String) -> ProjectPlace? {
        guard !path.isEmpty else { return nil }
        if let project = workspace.projects.first(where: { $0.path == path }) { return place(of: project) }
        return ProjectPlace(name: URL(filePath: path).lastPathComponent, mark: .folder)
    }

    /// Every project's place by its id, a Space's home among them.
    var places: [String: ProjectPlace] {
        Dictionary(workspace.projects.map { ($0.id, place(of: $0)) }, uniquingKeysWith: { first, _ in first })
    }

    private func org(of space: SpaceInfo) -> ServerOrg? {
        guard let id = space.orgId else { return nil }
        if let org = account?.orgs?.first(where: { $0.id == id }) {
            return ServerOrg(id: org.id, name: org.name, logo: org.logo)
        }
        return workspace.projects.lazy.compactMap(workspace.org(of:)).first { $0.org.id == id }?.org
    }
}
