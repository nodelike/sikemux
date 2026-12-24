import SwiftUI

/// The rail's projects, under a small heading per org when they span more than one. Someone in one org, or none, sees
/// a plain list. An org whose server does not answer keeps its projects, quieter, as they last were.
struct SidebarOrgs<Row: View>: View {
    let projects: [SidebarProject]
    /// Draws a project's row; under an org's heading it does without the org's logo.
    @ViewBuilder let row: (_ project: SidebarProject, _ underHeading: Bool) -> Row

    var body: some View {
        let groups = SidebarOrgGroup.of(projects)
        if groups.count < 2 {
            ForEach(projects) { row($0, false) }
        } else {
            ForEach(groups) { group in
                SidebarOrgHeading(group: group)
                ForEach(group.projects) { project in
                    row(project, true).environment(\.lastSynced, group.isOffline)
                }
            }
        }
    }
}

extension EnvironmentValues {
    /// What is drawn is the last that was heard of it, so it steps back a little.
    @Entry var lastSynced = false
}

private struct SidebarOrgGroup: Identifiable {
    /// Nil for the person's own projects.
    let org: ServerOrg?
    let projects: [SidebarProject]
    /// The server the org is on, unless that is Sikemux Cloud.
    let server: ServerSummary?

    var id: String { org?.id ?? "" }
    var isOffline: Bool { server?.reach == .unreachable }

    @MainActor
    static func of(_ projects: [SidebarProject]) -> [SidebarOrgGroup] {
        Dictionary(grouping: projects) { $0.shared?.org ?? "" }.values
            .map { projects in
                let org = projects.first?.shared.map { ServerOrg(id: $0.org, name: $0.name, logo: $0.logo) }
                let servers = Set(projects.flatMap(\.pathsByCore.keys).map { Hub.shared.serverId(for: $0) })
                let company = servers.count == 1 ? servers.first.flatMap { $0.isCloud ? nil : $0 } : nil
                return SidebarOrgGroup(
                    org: org, projects: projects, server: company.flatMap(ServerRegistry.shared.summary))
            }
            .sorted {
                guard let one = $0.org, let other = $1.org else { return $0.org == nil && $1.org != nil }
                return one.name.localizedStandardCompare(other.name) == .orderedAscending
            }
    }
}

private struct SidebarOrgHeading: View {
    @Environment(\.palette) private var palette
    let group: SidebarOrgGroup

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                if let org = group.org {
                    OrgTile(org: org, server: group.server, size: 16)
                    Text(verbatim: org.name).lineLimit(1)
                } else {
                    IconView(icon: Icons.home, size: 15).frame(width: 16)
                    Text("Personal")
                }
                Spacer(minLength: 8)
                if group.isOffline {
                    HStack(spacing: 6) {
                        Text("offline")
                        Circle().strokeBorder(palette.inkFaint, lineWidth: 1.5).frame(width: 8, height: 8)
                    }
                }
            }
            .font(Theme.ui(12.5, .medium))
            .foregroundStyle(palette.tertiary)
            .frame(minHeight: 30)
            if group.isOffline {
                Text("Needs your VPN. Showing the last sync.")
                    .font(Theme.ui(12.5))
                    .foregroundStyle(palette.inkFaint)
                    .padding(.leading, 26)
                    .padding(.bottom, 4)
            }
        }
        .padding(.horizontal, 18)
        .padding(.top, 8)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }
}

/// An org's logo. Until a host has sent it, the logo of the company server that org alone is on.
struct OrgTile: View {
    let org: ServerOrg
    let server: ServerSummary?
    let size: CGFloat

    var body: some View {
        LogoTile(
            name: org.name, address: onlyOrg ? server?.iconUrl : nil,
            image: org.logo.flatMap { OrgLogos.shared.logos[$0] }, size: size
        )
        .task(id: org.logo) {
            if let logo = org.logo, !logo.isEmpty { OrgLogos.shared.want(logo) }
        }
    }

    private var onlyOrg: Bool { server.map { ServerOrg.of($0.id).count == 1 } ?? false }
}

struct SidebarProjectName: View {
    @Environment(\.palette) private var palette
    @Environment(\.lastSynced) private var lastSynced
    let name: String

    var body: some View {
        Text(verbatim: name)
            .font(Theme.ui(14.5, .medium))
            .tracking(-0.15)
            .foregroundStyle(lastSynced ? palette.secondary : palette.ink)
    }
}
