import SwiftUI
import UIKit

/// Subtle host tag pill shown on unified cross-host rows when 2+ hosts are paired.
struct HostTag: View {
    @Environment(\.palette) private var palette
    let name: String

    var body: some View {
        Text(name)
            .font(Theme.ui(10, .medium))
            .foregroundStyle(palette.secondary)
            .lineLimit(1)
            .frame(maxWidth: 88)
            .padding(.horizontal, 5)
            .padding(.vertical, 1.5)
            .background(RoundedRectangle(cornerRadius: 4, style: .continuous).fill(palette.overlay))
            .overlay(
                RoundedRectangle(cornerRadius: 4, style: .continuous).strokeBorder(palette.border, lineWidth: 1)
            )
            .fixedSize()
    }
}

/// A card dims a little under a finger.
struct CardPress: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.opacity(configuration.isPressed ? 0.85 : 1)
    }
}

/// A host signed in to the same account that this phone has not paired with yet: joining it, or why that stopped.
struct AccountHostCard: View {
    @Environment(\.palette) private var palette
    let host: WireDevice
    @State private var asking = false

    var body: some View {
        let state = HostJoins.shared.states[host.key]
        let failure: JoinFailure? = if case .stopped(let failure) = state { failure } else { nil }
        let since: Date? = if case .joining(let since) = state { since } else { nil }
        let channel = host.channel.flatMap { BuildChannel(rawValue: $0.rawValue) }?.label
        let line =
            failure?.title
            ?? (asking
                ? String(localized: "Waiting for \(host.name) to allow this phone") : String(localized: "Connecting…"))
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 14) {
                IconView(icon: Icons.laptop, size: 26)
                    .foregroundStyle(failure == nil ? palette.ink : palette.tertiary)
                    .frame(width: 34, height: 34)
                    .overlay(alignment: .bottomTrailing) {
                        Circle()
                            .fill(failure == nil ? palette.warn : palette.danger)
                            .overlay(
                                Circle().strokeBorder(failure == nil ? palette.raised : palette.ground, lineWidth: 2.5)
                            )
                            .frame(width: 10, height: 10)
                            .offset(x: 1, y: -3)
                    }
                VStack(alignment: .leading, spacing: 2) {
                    Text(host.name).headingStyle(palette)
                        .foregroundStyle(failure == nil ? palette.ink : palette.tertiary).lineLimit(1)
                    Text(channel.map { "\($0) · \(line)" } ?? line).metaStyle(palette).lineLimit(1)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if failure != nil {
                    Chip(title: "Try again") { HostJoins.shared.retry(host) }
                } else {
                    Working()
                }
            }
            if let failure {
                Text(failure.detail).metaStyle(palette).lineLimit(2).padding(.top, 8).padding(.leading, 48)
            }
        }
        .padding(.vertical, 14)
        .padding(.leading, 16)
        .padding(.trailing, 14)
        .background(
            RoundedRectangle(cornerRadius: 16, style: .continuous).fill(failure == nil ? palette.raised : .clear)
        )
        .overlay(RoundedRectangle(cornerRadius: 16, style: .continuous).strokeBorder(palette.border, lineWidth: 1))
        .task(id: since) {
            asking = false
            guard let since else { return }
            try? await Task.sleep(for: .seconds(max(0, HostJoins.askingAfter + since.timeIntervalSinceNow)))
            if !Task.isCancelled { asking = true }
        }
    }
}

/// Where the next host lands: it turns into a paired host once it signs in to the account.
struct HostSlot: View {
    @Environment(\.palette) private var palette
    var onDismiss: (() -> Void)?

    var body: some View {
        HStack(spacing: 12) {
            IconView(icon: Icons.laptop, size: 22)
                .foregroundStyle(palette.tertiary)
                .frame(width: 40, height: 40)
                .background(RoundedRectangle(cornerRadius: Radius.control, style: .continuous).fill(palette.active))
            VStack(alignment: .leading, spacing: 3) {
                Text("Your host goes here").font(Theme.row).foregroundStyle(palette.secondary)
                HStack(spacing: 7) {
                    Working()
                    Text("Watching the account").font(Theme.ui(12.5)).foregroundStyle(palette.tertiary)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if let onDismiss { IconButton(icon: Icons.close, label: "Stop adding a host", action: onDismiss) }
        }
        .padding(14)
        .overlay(
            RoundedRectangle(cornerRadius: Radius.row, style: .continuous)
                .strokeBorder(palette.borderStrong, style: StrokeStyle(lineWidth: 1.5, dash: [5, 4]))
        )
    }
}

/// Where the list stands while the account's hosts are still being read, or could not be.
struct AccountNote: View {
    @Environment(\.palette) private var palette
    let problem: String?

    var body: some View {
        HStack(spacing: 10) {
            if problem == nil { Working() }
            Text(problem == nil ? "Looking for hosts on your account" : "Couldn't list the hosts on your account.")
                .metaStyle(palette)
                .multilineTextAlignment(.center)
            if problem != nil { Chip(title: "Try again") { AccountHosts.shared.retry() } }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 24)
        .padding(.horizontal, 8)
    }
}

/// How to bring a host in: install Sikemux there and sign in to this account; the phone then connects by itself.
struct BringItIn: View {
    @Environment(\.palette) private var palette
    var onCode: (() -> Void)?
    @State private var copied = false
    private static let download = URL(string: "https://sikemux.com/phone?utm_source=ios-app&utm_medium=share")!

    var body: some View {
        let user = Account.shared.user
        let account = [user?.providerName, user?.email].compactMap { $0 }.joined(separator: " · ")
        VStack(alignment: .leading, spacing: 0) {
            Text("Bring it in").font(Theme.ui(15, .semibold)).foregroundStyle(palette.ink)
            VStack(alignment: .leading, spacing: 9) {
                step(1, Text("Get Sikemux from \(strong("sikemux.com"))"))
                step(2, Text("Sign in with \(strong(account.isEmpty ? String(localized: "this account") : account))"))
                step(3, Text("It shows up here and connects by itself"))
            }
            .padding(.top, 10)
            Wrap {
                ShareLink(item: Self.download) { chip("Send me the link", primary: true) }
                    .buttonStyle(CardPress())
                Button {
                    UIPasteboard.general.url = Self.download
                    copied = true
                    Task {
                        try? await Task.sleep(for: .seconds(2))
                        copied = false
                    }
                } label: {
                    chip(copied ? "Copied" : "Copy link")
                }
                .buttonStyle(CardPress())
                Button {
                    onCode?()
                    Router.shared.push(.hostSignIn)
                } label: {
                    chip("Have a code?")
                }
                .buttonStyle(CardPress())
            }
            .padding(.top, 14)
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: Radius.card, style: .continuous).fill(palette.raised))
        .overlay(
            RoundedRectangle(cornerRadius: Radius.card, style: .continuous).strokeBorder(palette.border, lineWidth: 1)
        )
        .padding(.top, 8)
    }

    private func strong(_ text: String) -> Text {
        Text(text).font(Theme.ui(14, .semibold)).foregroundStyle(palette.ink)
    }

    private func step(_ number: Int, _ text: Text) -> some View {
        HStack(alignment: .top, spacing: 10) {
            Text("\(number)")
                .font(Theme.ui(11.5, .semibold))
                .foregroundStyle(palette.ink)
                .frame(minWidth: 20, minHeight: 20)
                .background(Circle().fill(palette.active))
            text.font(Theme.ui(14)).lineSpacing(3).foregroundStyle(palette.secondary)
        }
    }

    private func chip(_ title: String, primary: Bool = false) -> some View {
        Text(LocalizedStringKey(title))
            .font(Theme.ui(14, .semibold))
            .foregroundStyle(primary ? palette.ground : palette.ink)
            .lineLimit(1)
            .padding(.horizontal, 14)
            .frame(minHeight: 36)
            .background(
                RoundedRectangle(cornerRadius: Radius.control, style: .continuous).fill(primary ? palette.ink : .clear)
            )
            .overlay(
                RoundedRectangle(cornerRadius: Radius.control, style: .continuous).strokeBorder(
                    primary ? palette.ink : palette.borderStrong, lineWidth: 1))
    }
}
