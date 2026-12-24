import SwiftUI

/// The sign-in form again, over the servers already here, none of which it touches.
struct AddServerSheet: View {
    @Binding var shown: Bool
    let onAdded: (ServerId) -> Void
    @State private var found: DiscoveredServer?

    var body: some View {
        EmailFirstForm(
            found: $found,
            autoFocus: true,
            compact: true,
            onCloud: { address, failure in
                if let cloud = ServerRegistry.shared.summary(.cloud), cloud.isSignedIn {
                    throw failure
                        ?? ServerDiscoveryError(String(localized: "You're already signed in to \(cloud.displayName)"))
                }
                shown = false
                Router.shared.push(.signIn(email: address))
            },
            onScanned: { invite in
                shown = false
                ServerRegistry.shared.onInvite(invite)
            },
            onJoined: { server in
                shown = false
                onAdded(server.id)
            },
            header: {
                LogoHeading(
                    title: String(localized: "Add a server"),
                    detail: ServerRegistry.shared.othersStay(besides: nil) ?? ""
                ) { PromptGlyph(icon: Icons.server, small: true) }
            }
        )
        .padding(.bottom, 4)
    }
}
