import SwiftUI
import UIKit

/// The signed-in account's picture, or its initials on a neutral circle when it has none.
struct Avatar: View {
    @Environment(\.palette) private var palette
    @Environment(\.displayScale) private var scale
    let size: CGFloat

    var body: some View {
        let user = Account.shared.user
        ZStack {
            Circle().fill(palette.raised)
            Text(initials(user))
                .font(Theme.ui((size * 0.4).rounded(), .semibold))
                .tracking(-0.2)
                .foregroundStyle(palette.secondary)
            if let url = picture(user) {
                AsyncImage(url: url) { image in
                    image.resizable().scaledToFill()
                } placeholder: {
                    Color.clear
                }
            }
        }
        .frame(width: size, height: size)
        .clipShape(Circle())
        .overlay(Circle().strokeBorder(palette.border, lineWidth: 1))
    }

    private func picture(_ user: Clerk.User?) -> URL? {
        guard let url = user?.bestImageUrl(signedInWith: Account.shared.signedInWith) else { return nil }
        if !url.contains("img.clerk.com") { return URL(string: url) }
        let pixels = Int(size * scale)
        return URL(
            string: "\(url)\(url.contains("?") ? "&" : "?")width=\(pixels)&height=\(pixels)&fit=scale-down&quality=100")
    }

    private func initials(_ user: Clerk.User?) -> String {
        let words = (user?.name ?? "").split(whereSeparator: \.isWhitespace)
        let ends = [words.first, words.count > 1 ? words.last : nil].compactMap { $0?.first.map(String.init) }.joined()
        return (ends.isEmpty ? (user?.email?.first.map(String.init) ?? "") : ends).uppercased()
    }
}

/// Settings in one sheet: the account in front, and each page behind it pushed in the same sheet.
struct SettingsPages: View {
    enum Page: Hashable {
        case playbook(core: String)
        case voice
    }

    @Binding var shown: Bool

    var body: some View {
        NavigationStack {
            SettingsPage { AccountSheet(shown: $shown) }
                .navigationDestination(for: Page.self) { page in
                    switch page {
                    case .playbook(let core):
                        SettingsPage(title: "Attention and Playbook") { PlaybookSettings(core: core) }
                    case .voice:
                        SettingsPage(title: "Voice") { VoiceSettings() }
                    }
                }
        }
    }
}

/// One page of Settings: its back bar when it was pushed, then content that scrolls.
private struct SettingsPage<Content: View>: View {
    @Environment(\.palette) private var palette
    var title: String?
    @ViewBuilder var content: Content

    var body: some View {
        VStack(spacing: 0) {
            if let title { Nav(title) }
            ScrollView(showsIndicators: false) {
                content
                    .padding(.horizontal, 16)
                    .padding(.top, title == nil ? 0 : 6)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .background(palette.overlay.ignoresSafeArea())
        .toolbar(.hidden, for: .navigationBar)
    }
}

/// A row of Settings that pushes a page.
struct SettingsPageRow: View {
    @Environment(\.palette) private var palette
    let icon: IconDef
    let title: String
    var value: String?
    let page: SettingsPages.Page

    var body: some View {
        NavigationLink(value: page) {
            InsetRowLabel(icon: icon, title: title) {
                HStack(spacing: 6) {
                    if let value {
                        Text(value).font(Theme.ui(12.5)).foregroundStyle(palette.tertiary).lineLimit(1)
                    }
                    IconView(icon: Icons.chevron, size: 14).foregroundStyle(palette.tertiary)
                }
            }
        }
        .buttonStyle(InsetRowPressStyle())
        .simultaneousGesture(TapGesture().onEnded { Haptics.select() })
    }
}

/// The account: who is signed in, this phone, the lock, signing out and deleting the account.
struct AccountSheet: View {
    @Environment(\.palette) private var palette
    @Binding var shown: Bool
    @State private var leaving = false
    @State private var unconfirmed: String?
    @State private var staff = false
    private let account = Account.shared
    private let session = AccountSession.shared

    private var attentionCore: String? {
        Hub.shared.devices.first { Hub.shared.live($0.core).view?.attention != nil }?.core
    }

    var body: some View {
        VStack(spacing: 0) {
            profileHeader
            InsetSectionLabel("Preferences", first: true)
            InsetCard {
                NotificationsRow()
                if let core = attentionCore {
                    InsetDivider()
                    SettingsPageRow(
                        icon: Icons.settings, title: "Attention and Playbook", page: .playbook(core: core))
                }
                InsetDivider()
                ChatDetailRow()
                InsetDivider()
                VoiceSettingsRow()
                InsetDivider()
                LockRow()
            }
            InsetSectionLabel("Privacy")
            InsetCard {
                SwitchRow(icon: Icons.shield, title: "Send crash reports", isOn: Bindable(CrashReports.shared).on) {
                    Text("What broke and on which phone; never your chats or name.")
                        .font(Theme.ui(12))
                        .foregroundStyle(palette.tertiary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            InsetSectionLabel("Account")
            InsetCard {
                ServersRow { shown = false }
                if account.isSignedIn {
                    InsetDivider()
                    signOutSection
                    InsetDivider()
                    InsetActionRow(
                        icon: Icons.trash,
                        title: "Delete account…",
                        iconColor: palette.tertiary,
                        titleColor: palette.secondary,
                        disabled: leaving
                    ) {
                        Haptics.select()
                        shown = false
                        Router.shared.push(.deleteAccount)
                    } end: {
                        IconView(icon: Icons.chevron, size: 14).foregroundStyle(palette.tertiary)
                    }
                }
            }
            Text(verbatim: footerStamp)
                .font(Theme.mono(10.5))
                .foregroundStyle(palette.inkFaint)
                .multilineTextAlignment(.center)
                .padding(.top, 14)
                .padding(.bottom, 4)
        }
        .task(id: shown) {
            guard shown, let account = try? await AccountCalls.standing() else { return }
            staff = account.staff
        }
        .onChange(of: shown) { _, now in
            if !now {
                unconfirmed = nil
            }
        }
    }

    private var profileHeader: some View {
        let me = SignedInAs.current
        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 12) {
                if let company = me.company { ServerLogo(server: company, size: 44) } else { Avatar(size: 44) }
                VStack(alignment: .leading, spacing: 2) {
                    Text(me.name ?? String(localized: "Your account"))
                        .font(Theme.ui(16, .semibold))
                        .tracking(-0.3)
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)
                    HStack(spacing: 5) {
                        if let icon = me.icon {
                            IconView(icon: icon, size: 12)
                                .foregroundStyle(palette.tertiary)
                        }
                        Text(verbatim: me.line)
                            .font(Theme.ui(12))
                            .foregroundStyle(palette.tertiary)
                            .lineLimit(1)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            DeviceChip(identity: me.identity)
            if case .failed(let problem, _) = session.status {
                HStack(spacing: 8) {
                    Text("Not on your account yet: \(problem)")
                        .font(Theme.ui(12))
                        .foregroundStyle(palette.danger)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Button("Try again") { session.retryNow() }
                        .font(Theme.ui(13, .medium))
                        .foregroundStyle(palette.accent)
                        .buttonStyle(PressFade())
                }
                .padding(.horizontal, 2)
            }
        }
        .padding(.horizontal, 2)
        .padding(.top, 2)
        .padding(.bottom, 12)
    }

    @ViewBuilder
    private var signOutSection: some View {
        let mutedRose = palette.danger.opacity(0.88)
        let alone = ServerRegistry.shared.othersSignedIn(besides: .cloud).isEmpty
        if let unconfirmed {
            VStack(alignment: .leading, spacing: 8) {
                Text(unconfirmed)
                    .font(Theme.ui(12.5, .medium))
                    .foregroundStyle(palette.danger)
                Text("This phone stays on your account until removed at app.sikemux.com.")
                    .font(Theme.ui(12))
                    .foregroundStyle(palette.tertiary)
                    .fixedSize(horizontal: false, vertical: true)
                HStack(spacing: 8) {
                    ActionButton("Try again") { leave() }.disabled(leaving)
                    ActionButton(leaving ? "Signing out…" : "Sign out anyway", kind: .danger, icon: Icons.logOut) {
                        leave(anyway: true)
                    }
                    .disabled(leaving)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 14)
            .padding(.vertical, 12)
        } else {
            InsetActionRow(
                icon: Icons.logOut,
                title: leaving ? "Signing out…" : alone ? "Sign out" : "Sign out of Sikemux Cloud",
                iconColor: mutedRose,
                titleColor: mutedRose,
                disabled: leaving
            ) {
                Haptics.tap()
                leave()
            } end: {
                if leaving {
                    ProgressView().controlSize(.small).tint(mutedRose)
                }
            }
        }
    }

    private var footerStamp: String {
        let installed = Versions.fromBuild(Config.build) ?? Config.version
        let channel = installed.contains("-nightly.") ? nil : "stable"
        let parts = ["Sikemux \(Self.version)", channel, staff ? "staff" : nil].compactMap { $0 }
        return parts.joined(separator: " · ")
    }

    /// Takes the phone off the account first, so hosts hear of it; when that fails, asks before leaving it there.
    private func leave(anyway: Bool = false) {
        leaving = true
        unconfirmed = nil
        Task {
            defer { leaving = false }
            if anyway {
                await Leave.signOutHere(confirmed: false)
            } else {
                do {
                    try await Leave.signOut()
                } catch {
                    let problem = error as? ApiProblem
                    unconfirmed =
                        problem.map { $0.unreachable ? String(localized: "Can't reach Sikemux") : $0.message }
                        ?? String(localized: "Can't reach Sikemux")
                    return
                }
            }
            shown = false
        }
    }

    /// The installed release and the commit it was built from: `0.1.0-nightly.5 · cef3bae`.
    static let version: String = {
        let installed = Versions.fromBuild(Config.build) ?? Config.version
        let commit = Bundle.main.object(forInfoDictionaryKey: "SikemuxCommit") as? String ?? ""
        return commit.isEmpty ? installed : "\(installed) · \(commit)"
    }()
}

/// Says why the phone signed out, before Welcome.
struct FarewellScreen: View {
    let farewell: Farewell

    var body: some View {
        let restore = String(localized: "Sign in again within \(Config.restorableDays) days to restore it.")
        let (icon, title, detail): (IconDef, String, String?) =
            switch farewell {
            case .removed: (Icons.phone, "This phone was removed from your account", nil)
            case .deleted: (Icons.trash, "Your account was deleted", restore)
            case .deletedHere: (Icons.trash, "Your account is deleted", restore)
            }
        PromptScreen(icon: icon, title: title, detail: detail) {
            ActionButton("Continue", kind: .primary) { AccountSession.shared.farewell = nil }
        }
    }
}

/// Signed in to an account that was deleted but can still be restored.
struct RestoreAccountScreen: View {
    @Environment(\.palette) private var palette
    let deletesAt: String
    var onRestored: () -> Void = { AccountSession.shared.retryNow() }
    @State private var busy = false
    @State private var problem: String?

    var body: some View {
        Screen {
            VStack(spacing: 0) {
                PromptGlyph(icon: Icons.hourglass)
                Text("Your account is being deleted")
                    .font(Theme.ui(22, .semibold)).tracking(-0.7).foregroundStyle(palette.ink)
                    .multilineTextAlignment(.center).padding(.top, 20)
                Text("It will be deleted for good on \(Text(day).foregroundStyle(palette.ink)).")
                    .font(Theme.body).lineSpacing(7).foregroundStyle(palette.secondary)
                    .multilineTextAlignment(.center).padding(.top, 8)
                if let problem { ProblemLine(text: problem, centred: true).padding(.top, 8) }
            }
            .padding(.horizontal, 28)
            .padding(.bottom, 120)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            VStack(spacing: 8) {
                ActionButton("Restore account", kind: .primary, busy: busy, action: restore).disabled(busy)
                ActionButton("Sign out", icon: Icons.logOut) { Task { await Leave.signOutHere(confirmed: true) } }
                    .disabled(busy)
            }
            .padding(.horizontal, 16).padding(.top, 12).padding(.bottom, bottomGap)
        }
    }

    private var day: String {
        Format.date(iso: deletesAt)?.formatted(.dateTime.day().month(.wide).year()) ?? deletesAt
    }

    private func restore() {
        busy = true
        problem = nil
        Task {
            do {
                _ = try await Account.shared.token(fresh: true)
                _ = try await AccountCalls.restore()
                onRestored()
            } catch {
                busy = false
                problem = Sikemux.problem(error)
            }
        }
    }
}

/// The only screen while the installed app is older than the accounts server works with.
struct UpdateRequiredScreen: View {
    let required: UpdateRequired

    var body: some View {
        PromptScreen(
            icon: Icons.download, title: "Update Sikemux",
            detail: String(
                localized: "This version, \(required.current), is too old. Install \(required.minimum) or later.")
        ) { ActionButton("Get the update", kind: .primary) { UIApplication.shared.open(Config.updateLink) } }
    }
}
