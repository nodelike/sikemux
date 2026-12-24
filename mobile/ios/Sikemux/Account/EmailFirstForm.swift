import SwiftUI

/// Asks for an email address, finds the company server it belongs to and signs in there. An address no company
/// server answers for goes on with Sikemux Cloud. `header` sits over it until a server is found.
struct EmailFirstForm<Header: View>: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    @Binding var found: DiscoveredServer?
    @State var email = ""
    var autoFocus = false
    /// Puts the server's logo beside its name instead of over it, for a sheet.
    var compact = false
    /// Goes on with an address no company server answered for, and why the lookup failed when there was one.
    let onCloud: (String, (any Error)?) async throws -> Void
    /// A server's QR code was scanned.
    let onScanned: (ServerInvite) -> Void
    let onJoined: (ServerSummary) -> Void
    @ViewBuilder var header: Header

    @State private var address = ""
    @State private var byAddress = false
    @State private var busy = false
    @State private var lookingUp: String?
    @State private var problem: String?
    @State private var scanning = false

    /// Mail anyone can have, so no company answers for it.
    private static var personal: Set<String> {
        [
            "gmail.com", "googlemail.com", "outlook.com", "hotmail.com", "live.com", "msn.com", "icloud.com", "me.com",
            "mac.com", "yahoo.com", "ymail.com", "aol.com", "proton.me", "protonmail.com", "pm.me", "gmx.com",
            "gmx.net", "fastmail.com", "hey.com", "zoho.com", "mail.com", "yandex.com", "qq.com", "163.com",
        ]
    }

    var body: some View {
        VStack(spacing: 0) {
            if let found {
                foundHeader(found)
                VStack(spacing: 12) { foundActions(found) }.padding(.top, compact ? 14 : 22)
            } else {
                header
                VStack(spacing: 12) {
                    if byAddress { addressFields } else { emailFields }
                    addressToggle
                }
                .padding(.top, compact ? 14 : 22)
            }
        }
        .environment(\.roomyControls, true)
        .fullScreenCover(isPresented: $scanning) {
            QRScanScreen { invite in
                scanning = false
                onScanned(invite)
            }
            .environment(\.palette, palette)
        }
    }

    // MARK: - Asking

    @ViewBuilder
    private var emailFields: some View {
        VStack(spacing: 6) {
            Field(placeholder: "Work or personal email", text: $email, icon: Icons.mail, autoFocus: autoFocus)
                .keyboardType(.emailAddress)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .textContentType(.emailAddress)
                .submitLabel(.continue)
                .onSubmit(lookUp)
                .onChange(of: email) { problem = nil }
            if let problem { ProblemLine(text: problem) }
        }
        ActionButton(
            lookingUp.map { String(localized: "Looking up \($0)") } ?? "Continue", kind: .accent, busy: busy,
            action: lookUp
        )
        .disabled(email.trimmed.isEmpty)
    }

    @ViewBuilder
    private var addressFields: some View {
        VStack(alignment: .leading, spacing: 6) {
            Field(
                placeholder: "Server URL", text: $address, icon: Icons.link, autoFocus: true, font: Theme.mono(14)
            )
            .keyboardType(.URL)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .textContentType(.URL)
            .submitLabel(.go)
            .onSubmit(connect)
            .onChange(of: address) { problem = nil }
            if let problem {
                ProblemLine(text: problem)
            } else {
                Text("Paste the link from your company's Sikemux page.")
                    .font(Theme.meta)
                    .foregroundStyle(palette.tertiary)
                    .padding(.top, 4)
                    .padding(.horizontal, 2)
            }
        }
        ActionButton("Connect", kind: .accent, busy: busy, action: connect)
            .disabled(address.trimmed.isEmpty)
        ActionButton("Scan QR code", icon: Icons.qr) {
            Keyboard.dismiss()
            scanning = true
        }
        .disabled(busy)
    }

    private var addressToggle: some View {
        Button {
            Haptics.select()
            withAnimation(still ? nil : .easeOut(duration: 0.18)) {
                byAddress.toggle()
                problem = nil
            }
        } label: {
            HStack(spacing: 6) {
                Text(byAddress ? "Use email instead" : "Use a server URL instead").font(Theme.ui(15, .medium))
                IconView(icon: Icons.chevron, size: 14).rotationEffect(.degrees(byAddress ? -90 : 90))
            }
            .foregroundStyle(palette.secondary)
            .frame(maxWidth: .infinity, minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
        .disabled(busy)
    }

    private func lookUp() {
        guard !busy else { return }
        guard let domain = AuthConfigDiscovery.extractEmailDomain(email) else {
            problem = String(localized: "Enter your full email address")
            return
        }
        work {
            var failure: (any Error)?
            if !Self.personal.contains(domain) {
                lookingUp = domain
                defer { lookingUp = nil }
                do {
                    let server = try await ServerRegistry.shared.discoverServer(email)
                    if !server.serverId.isCloud { return show(server) }
                } catch {
                    failure = error
                }
            }
            try await onCloud(email.trimmed, failure)
        }
    }

    private func connect() {
        guard !busy, !address.trimmed.isEmpty else { return }
        work {
            let server = try await ServerRegistry.shared.discoverServer(address)
            show(server)
        }
    }

    private func show(_ server: DiscoveredServer) {
        if let known = ServerRegistry.shared.summary(server.serverId), known.isSignedIn {
            problem = String(localized: "You're already signed in to \(known.displayName)")
        } else if server.serverId.isCloud {
            byAddress = false
        } else {
            Keyboard.dismiss()
            found = server
        }
    }

    // MARK: - Found

    @ViewBuilder
    private func foundHeader(_ server: DiscoveredServer) -> some View {
        let whose = String(localized: "Your company's Sikemux server")
        if compact {
            LogoHeading(title: server.name, detail: whose) {
                LogoTile(name: server.name, address: server.config.iconUrl, size: 48)
            }
        } else {
            VStack(spacing: 0) {
                LogoTile(name: server.name, address: server.config.iconUrl, size: 72)
                FormTitle(text: server.name)
                Text(verbatim: whose)
                    .font(Theme.body)
                    .foregroundStyle(palette.secondary)
                    .multilineTextAlignment(.center)
                    .padding(.top, 8)
            }
        }
    }

    @ViewBuilder
    private func foundActions(_ server: DiscoveredServer) -> some View {
        VerifiedHost(host: server.host)
        if let provider = server.provider {
            ActionButton(
                title: String(localized: "Continue with \(provider.name)"), kind: .primary, busy: busy,
                action: { join(server) },
                lead: { IconView(icon: provider.mark ?? Icons.key, size: 18) })
        } else {
            Text("This server's sign-in isn't set up. Ask your admin.")
                .font(Theme.ui(14))
                .foregroundStyle(palette.secondary)
                .multilineTextAlignment(.center)
        }
        if let problem { ProblemLine(text: problem, centred: true) }
        WordButton(title: byAddress ? "Use a different server" : "Use a different email") {
            problem = nil
            found = nil
        }
        .disabled(busy)
    }

    private func join(_ server: DiscoveredServer) {
        work { onJoined(try await ServerRegistry.shared.join(server)) }
    }

    /// Runs one step with its button busy, showing the problem when it fails.
    private func work(_ step: @escaping () async throws -> Void) {
        busy = true
        problem = nil
        Task {
            defer { busy = false }
            do {
                try await step()
            } catch is ProviderSignIn.Cancelled {
            } catch {
                problem = Sikemux.problem(error)
            }
        }
    }
}

/// The title under a short form's logo.
struct FormTitle: View {
    @Environment(\.palette) private var palette
    let text: String

    var body: some View {
        Text(phrase: text)
            .font(Theme.ui(22, .semibold))
            .tracking(-0.7)
            .foregroundStyle(palette.ink)
            .multilineTextAlignment(.center)
            .padding(.top, 18)
            .accessibilityAddTraits(.isHeader)
    }
}
