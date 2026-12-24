import SwiftUI
import UIKit

/// Who Settings says is signed in: the Sikemux Cloud account, or the person's name at their company when that is all
/// they have.
@MainActor
struct SignedInAs {
    let name: String?
    let line: String
    var icon: IconDef?
    var company: ServerSummary?
    let identity: Identity

    static var current: SignedInAs {
        let account = Account.shared
        let registry = ServerRegistry.shared
        let companies = registry.listed.filter { !$0.isCloud && $0.isSignedIn }
        guard !account.isSignedIn, let first = companies.first else {
            let provider = account.signedInWith ?? account.user?.providerName
            return SignedInAs(
                name: account.user?.name,
                line: String(localized: "Signed in with \(provider ?? String(localized: "email"))"),
                icon: providerIcon(for: provider), identity: .shared)
        }
        // A company that gives no name gives an address instead, which is not shown.
        let name = companies.compactMap(\.userDisplayName).first { !$0.contains("@") }
        return SignedInAs(
            name: name, line: companies.map(\.displayName).formatted(.list(type: .and)), company: first,
            identity: registry.identity(for: first.id))
    }

    private static func providerIcon(for provider: String?) -> IconDef? {
        switch provider?.lowercased() {
        case "google": BrandMarks.google
        case "github": BrandMarks.github
        case "apple": BrandMarks.apple
        case "microsoft": BrandMarks.microsoft
        default: nil
        }
    }
}

/// Opens the list of servers, saying how many there are, or that one of them needs the person.
struct ServersRow: View {
    @Environment(\.palette) private var palette
    let close: () -> Void

    var body: some View {
        let servers = ServerRegistry.shared.listed
        InsetActionRow(icon: Icons.server, title: "Servers") {
            Haptics.select()
            close()
            Router.shared.push(.servers)
        } end: {
            HStack(spacing: 8) {
                if servers.contains(where: \.needsSomeone) {
                    Circle().fill(palette.warn).frame(width: 7, height: 7).accessibilityLabel("Needs attention")
                } else if servers.count > 1 {
                    Text(verbatim: "\(servers.count)")
                        .font(Theme.ui(13))
                        .monospacedDigit()
                        .foregroundStyle(palette.tertiary)
                }
                IconView(icon: Icons.chevron, size: 14).foregroundStyle(palette.tertiary)
            }
        }
    }
}

/// This phone, with the start of its key; a tap copies the whole key.
struct DeviceChip: View {
    @Environment(\.palette) private var palette
    let identity: Identity
    @State private var copied = false
    @State private var copyReset: Task<Void, Never>?

    var body: some View {
        let id = try? identity.deviceIdentity().id()
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        return Button {
            guard let id else { return }
            UIPasteboard.general.string = id
            Haptics.select()
            copyReset?.cancel()
            copied = true
            copyReset = Task {
                try? await Task.sleep(for: .milliseconds(1500))
                if !Task.isCancelled { copied = false }
            }
        } label: {
            HStack(spacing: 6) {
                IconView(icon: Icons.phone, size: 13).foregroundStyle(palette.secondary)
                Text(UIDevice.current.name)
                    .font(Theme.ui(12, .medium))
                    .foregroundStyle(palette.secondary)
                    .lineLimit(1)
                if let id {
                    Text("·")
                        .font(Theme.ui(12))
                        .foregroundStyle(palette.tertiary)
                    if copied {
                        Text("Copied")
                            .font(Theme.ui(11.5, .medium))
                            .foregroundStyle(palette.live)
                            .lineLimit(1)
                    } else {
                        Text(String(id.prefix(8)))
                            .font(Theme.mono(11))
                            .foregroundStyle(palette.tertiary)
                            .lineLimit(1)
                    }
                    IconView(icon: copied ? Icons.check : Icons.copy, size: 12)
                        .foregroundStyle(copied ? palette.live : palette.inkFaint)
                }
            }
            .padding(.horizontal, 9)
            .padding(.vertical, 5)
            .background(shape.fill(palette.sunken))
            .overlay(shape.strokeBorder(copied ? palette.borderStrong : palette.border, lineWidth: 1))
        }
        .buttonStyle(PressFade())
        .disabled(id == nil)
    }
}
