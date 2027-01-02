import SwiftUI

/// What a link to a shared chat opens now that chats are no longer shared by link.
struct SharedChatScreen: View {
    var body: some View {
        Screen {
            Nav("Shared chat")
            VStack {
                Spacer()
                EmptyState(icon: Icons.unlink, text: String(localized: "This chat is no longer shared"))
                Spacer()
                Spacer()
            }
            .frame(maxWidth: .infinity)
        }
    }
}
