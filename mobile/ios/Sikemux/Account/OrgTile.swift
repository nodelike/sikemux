import SwiftUI

/// An org's logo. Until a host has sent it, the logo of the company server that org alone is on.
struct OrgTile: View {
    let org: ServerOrg
    let server: ServerSummary?
    let size: CGFloat

    var body: some View {
        LogoTile(
            name: org.name, address: onlyOrg ? server?.iconUrl : nil,
            image: org.logo.flatMap { OrgLogos.shared.logos[$0]?.image }, size: size
        )
        .task(id: org.logo) {
            if let logo = org.logo, !logo.isEmpty { OrgLogos.shared.want(logo) }
        }
    }

    private var onlyOrg: Bool { server.map { ServerOrg.of($0.id).count == 1 } ?? false }
}
