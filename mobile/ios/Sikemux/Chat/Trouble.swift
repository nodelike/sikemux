import SwiftUI

/// What stands at the end of the chat when something went wrong, as on the Mac: that the session dropped, or why the
/// last turn failed, with what can be done about it from here. Signing in happens on the host.
struct Trouble: View {
    @Environment(\.palette) private var palette
    @Environment(\.openURL) private var openURL
    let session: ChatSession
    let provider: String
    let hostName: String
    let canAct: Bool
    @State private var accounts: ChatAccounts?
    @State private var now = Date()

    private var label: String { Catalog.label(provider, core: session.core) }
    private var maker: String? { Catalog.entry(provider, core: session.core)?.maker }

    var body: some View {
        let head = session.rows.head
        let failure = head.failure
        let dropped = head.connection == .error || head.connection == .stopped
        let signedOut = head.ended?.failure == .signIn
        Group {
            if dropped && (!session.rows.messages.isEmpty || signedOut) {
                VStack(alignment: .leading, spacing: 8) {
                    if signedOut {
                        signInNeeded(
                            label, said: head.ended?.message,
                            then: String(
                                localized: "Then reconnect here, or pick another agent from the model menu."))
                    } else {
                        said(
                            Icons.plug,
                            head.ended?.message.map { String(localized: "This session dropped: \($0)") }
                                ?? String(localized: "This session dropped."))
                    }
                    if canAct {
                        actions {
                            action("Reconnect") { session.retry() }
                        }
                    }
                }
                .padding(.top, 10)
            } else if let error = head.error {
                let network = failure?.kind == .network
                let signIn = failure?.kind == .signIn
                let verifyUrl = failure?.verifyAt.flatMap(TranscriptLink.openable)
                let resumes =
                    failure?.kind == .limit
                    && (failure?.resumesAt).map { Double($0) / 1000 > now.timeIntervalSince1970 } == true
                let moves = failure?.kind == .limit ? accounts?.others ?? [] : []
                let carryOn = failure?.kind == .limit ? failure?.carryOnWith : nil
                let shownError: String = {
                    if network {
                        return String(
                            localized:
                                "Lost connection to \(maker ?? String(localized: "the model provider")). Sikemux sends it again when you're back online."
                        )
                    }
                    if verifyUrl != nil {
                        return String(
                            error.split(separator: "\n", omittingEmptySubsequences: false).first ?? Substring(error))
                    }
                    return error
                }()
                let hasTurnActions =
                    canAct && (network || resumes || !moves.isEmpty || carryOn != nil || signIn || verifyUrl != nil)
                VStack(alignment: .leading, spacing: 8) {
                    if signIn && verifyUrl == nil {
                        signInNeeded(
                            accountName, said: error,
                            then: String(localized: "Then retry here, or pick another agent from the model menu."))
                    } else {
                        said(Icons.warning, shownError)
                    }
                    if network, let details = failure?.details { agentWords(details) }
                    if verifyUrl != nil || hasTurnActions {
                        actions {
                            if network && canAct {
                                action("Retry now") { session.failedTurn(.retry) }
                                action("Discard") { session.failedTurn(.discard) }
                            }
                            if resumes && canAct { action("Don't resume") { session.failedTurn(.cancelResume) } }
                            if canAct {
                                ForEach(moves, id: \.id) { other in
                                    action(String(localized: "Continue on \(other.label)")) {
                                        session.moveToAccount(other.id)
                                    }
                                }
                                if let carryOn {
                                    action(String(localized: "Hand to \(Catalog.label(carryOn, core: session.core))")) {
                                        session.handOff(to: carryOn)
                                    }
                                }
                            }
                            if let verifyUrl {
                                action("Verify account") { openURL(verifyUrl) }
                            }
                            if canAct && (signIn || verifyUrl != nil) {
                                action("Retry") { session.failedTurn(.retry) }
                            }
                        }
                    }
                }
                .padding(.top, 10)
                .task(id: "\(canAct)|\(failure?.kind.rawValue ?? "")|\(failure?.account ?? "")") {
                    await readAccounts(failure)
                }
                .task(id: failure?.resumesAt) {
                    guard let at = failure?.resumesAt else { return }
                    let wait = Double(at) / 1000 - Date().timeIntervalSince1970
                    if wait > 0 { try? await Task.sleep(for: .seconds(wait)) }
                    now = Date()
                }
            }
        }
    }

    private func readAccounts(_ failure: ChatFailure?) async {
        guard canAct, failure?.kind == .signIn || failure?.kind == .limit else { return }
        do {
            accounts = try await session.openConnection().call(
                PhoneCall.ChatAccounts.self, ChatAccountsParams(agentId: session.agentId))
        } catch {
            print("sikemux: could not read the chat's accounts: \(error)")
        }
    }

    /// The agent and the account to sign in to, named as New chat names them where it has several.
    private var accountName: String {
        guard let account = accounts?.account else { return label }
        let named = "\(label) · \(account.label)"
        let launchers = Hub.shared.live(session.core).view?.workspace.launchers ?? []
        return launchers.contains { $0.label == named } ? named : label
    }

    @ViewBuilder
    private func signInNeeded(_ agent: String, said words: String?, then: String) -> some View {
        HStack(alignment: .top, spacing: 8) {
            IconView(icon: AgentNeed.signIn.icon, size: 14).foregroundStyle(palette.tertiary).frame(height: 19)
            Text(AgentNeed.signIn.title(agent, on: hostName)).font(Theme.ui(13.5, .medium))
                .foregroundStyle(palette.ink).frame(maxWidth: .infinity, alignment: .leading)
        }
        if canAct {
            Text(then).font(Theme.ui(13)).lineSpacing(3).foregroundStyle(palette.tertiary).padding(.leading, 22)
        }
        if let words { agentWords(words) }
    }

    private func agentWords(_ words: String) -> some View {
        Text(words).font(Theme.mono(11.5)).lineSpacing(3).foregroundStyle(palette.tertiary)
            .textSelection(.enabled).padding(.leading, 22)
    }

    private func said(_ icon: IconDef, _ text: String) -> some View {
        HStack(alignment: .top, spacing: 8) {
            IconView(icon: icon, size: 14).foregroundStyle(palette.danger).frame(height: 19)
            Text(text).font(Theme.ui(13.5)).lineSpacing(19 - 13.5 * 1.22).foregroundStyle(palette.secondary)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func actions<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        FlowRow(spacing: 8) { content() }.padding(.leading, 22)
    }

    private func action(_ title: String, _ run: @escaping () -> Void) -> some View {
        Button(action: run) {
            Text(LocalizedStringKey(title)).font(Theme.ui(13, .semibold)).foregroundStyle(palette.ink)
                .padding(.horizontal, 13).frame(height: 32)
                .overlay(Capsule().strokeBorder(palette.border, lineWidth: 1))
                .contentShape(Capsule())
        }
        .buttonStyle(ActiveFill(radius: 16))
    }
}

/// Lays its children out in rows, wrapping to the next when one is full.
struct FlowRow: Layout {
    var spacing: CGFloat = 8

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let rows = rows(proposal.width ?? .infinity, subviews)
        let height = rows.map(\.height).reduce(0, +) + spacing * CGFloat(max(0, rows.count - 1))
        return CGSize(width: proposal.width ?? rows.map(\.width).max() ?? 0, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var y = bounds.minY
        for row in rows(bounds.width, subviews) {
            var x = bounds.minX
            for index in row.items {
                let size = subviews[index].sizeThatFits(.unspecified)
                subviews[index].place(
                    at: CGPoint(x: x, y: y + row.height - size.height), proposal: ProposedViewSize(size))
                x += size.width + spacing
            }
            y += row.height + spacing
        }
    }

    private func rows(_ width: CGFloat, _ subviews: Subviews) -> [(items: [Int], width: CGFloat, height: CGFloat)] {
        var rows: [(items: [Int], width: CGFloat, height: CGFloat)] = []
        var current: (items: [Int], width: CGFloat, height: CGFloat) = ([], 0, 0)
        for index in subviews.indices {
            let size = subviews[index].sizeThatFits(.unspecified)
            let next = current.items.isEmpty ? size.width : current.width + spacing + size.width
            if next > width, !current.items.isEmpty {
                rows.append(current)
                current = ([index], size.width, size.height)
            } else {
                current = (current.items + [index], next, max(current.height, size.height))
            }
        }
        if !current.items.isEmpty { rows.append(current) }
        return rows
    }
}
