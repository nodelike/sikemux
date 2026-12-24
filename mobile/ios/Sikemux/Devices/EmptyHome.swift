import SwiftUI

/// Home before any host is paired: how to bring one in, or who has to let the person in first.
struct EmptyHome: View {
    @Environment(\.palette) private var palette
    let unpaired: [WireDevice]
    let loaded: Bool
    let problem: String?
    @State private var accountShown = false
    @State private var addingAt: Int?
    @State private var signingIn = false

    /// The company standing between the person and their hosts, when no other server could list any.
    private var keptOutBy: ServerSummary? {
        let joined = ServerRegistry.shared.listed.filter { $0.reach != .signedOut }
        guard joined.allSatisfy({ !$0.isCloud && $0.needsSomeone }) else { return nil }
        return joined.first { $0.reach == .authExpired } ?? joined.first
    }

    var body: some View {
        let adding = addingAt == unpaired.count
        let empty = unpaired.isEmpty && loaded

        Screen {
            HStack(spacing: 8) {
                Text("Home")
                    .font(Theme.ui(26, .semibold))
                    .tracking(-0.7)
                    .foregroundStyle(palette.ink)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .accessibilityAddTraits(.isHeader)
                if !unpaired.isEmpty {
                    IconButton(icon: Icons.plus, label: "Pair a host") {
                        Haptics.tap()
                        addingAt = unpaired.count
                    }
                }
                IconButton(icon: Icons.settings, label: "Settings") {
                    Haptics.tap()
                    accountShown = true
                }
            }
            .padding(.leading, 16)
            .padding(.trailing, 8)
            .frame(height: 56)
            .padding(.bottom, 6)

            ScrollViewReader { scroller in
                ScrollView(showsIndicators: false) {
                    VStack(spacing: 10) {
                        ForEach(unpaired, id: \.key) { AccountHostCard(host: $0) }
                        if unpaired.isEmpty, let keptOutBy, keptOutBy.reach == .pendingApproval {
                            Prompt(
                                icon: Icons.hourglass, title: String(localized: "Waiting for an admin to approve you"),
                                detail: String(
                                    localized: "\(keptOutBy.displayName) lets you in once an admin says yes.")
                            )
                            .padding(.top, 60)
                        } else if unpaired.isEmpty, let keptOutBy {
                            Prompt(
                                icon: Icons.lock,
                                title: String(localized: "Your sign-in to \(keptOutBy.displayName) expired"),
                                detail: String(localized: "Sign in again to see its hosts.")
                            ) {
                                ActionButton("Sign in", kind: .primary, busy: signingIn) {
                                    signingIn = true
                                    Task {
                                        await ServerRegistry.shared.signInAgain(keptOutBy.id)
                                        signingIn = false
                                    }
                                }
                                .padding(.top, 24)
                            }
                            .padding(.top, 28)
                        } else if unpaired.isEmpty && !loaded {
                            AccountNote(problem: problem)
                        } else if empty || adding {
                            HostSlot(onDismiss: adding && !unpaired.isEmpty ? { addingAt = nil } : nil)
                            BringItIn().id("bring")
                        }
                        if !unpaired.isEmpty, let problem { AccountNote(problem: problem) }
                    }
                    .padding(.horizontal, 16)
                    .padding(.bottom, bottomGap + 12)
                }
                .refreshable {
                    ServerRegistry.shared.retryAllHosts()
                    await Hub.shared.reloadDevices()
                }
                .onChange(of: adding) { _, now in
                    if now { withAnimation { scroller.scrollTo("bring", anchor: .bottom) } }
                }
            }
        }
        .accountSheet(shown: $accountShown)
    }
}
