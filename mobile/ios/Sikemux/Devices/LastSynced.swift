import SwiftUI

/// A project whose every host is on a company server that can't be reached keeps its row, as it last stood.
@MainActor
enum LastSynced {
    static func mark(_ projects: [SidebarProject]) -> [SidebarProject] {
        let unreachable = Set(ServerRegistry.shared.listed.filter { !$0.isCloud && $0.reach == .unreachable }.map(\.id))
        guard !unreachable.isEmpty else { return projects }
        return projects.map { project in
            var project = project
            project.lastSynced = project.pathsByCore.keys.allSatisfy {
                unreachable.contains(Hub.shared.serverId(for: $0))
            }
            return project
        }
    }
}

struct LastSyncedRing: View {
    @Environment(\.palette) private var palette

    var body: some View {
        Dot(color: palette.inkFaint, size: 8, hollow: true)
            .accessibilityElement()
            .accessibilityLabel("Offline")
    }
}

/// What the ring on a project's row means, said once under the list.
struct LastSyncedNote: View {
    @Environment(\.palette) private var palette

    var body: some View {
        HStack(spacing: 12) {
            LastSyncedRing().frame(width: 17).accessibilityHidden(true)
            Text("Needs your VPN. Showing the last sync.")
                .font(Theme.ui(12.5))
                .foregroundStyle(palette.inkFaint)
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 6)
    }
}
