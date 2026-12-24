import SwiftUI

/// Signing in by email: the address finds the company server it belongs to, or goes on with Sikemux Cloud's own
/// password and code steps.
struct SignInScreen: View {
    @Environment(\.palette) private var palette
    @Environment(\.dismiss) private var dismiss
    @State var email = ""
    @State private var flow = EmailSignIn()
    @State private var step = SignInStep.email
    @State private var found: DiscoveredServer?
    @State private var password = ""
    @State private var code = ""
    @State private var busy = false
    @State private var problem: String?

    var body: some View {
        Screen {
            Nav(back: "Back", onBack: back, title: { EmptyView() }, end: { EmptyView() })
            if step == .email {
                asking
            } else {
                Prompt(icon: Icons.logo, title: title, detail: detail) {
                    if case .code(let purpose) = step {
                        CodeEntry(code: $code, failed: problem != nil && code.isEmpty, disabled: busy)
                            .padding(.top, 24)
                            .onChange(of: code) { _, typed in
                                if typed.count == 6 { submitCode(purpose, typed) }
                            }
                        if let problem { ProblemLine(text: problem, centred: true) }
                    }
                }
                if !isCode { form }
            }
            Spacer(minLength: 0)
        }
    }

    private var asking: some View {
        ScrollView {
            EmailFirstForm(
                found: $found,
                email: email,
                autoFocus: email.isEmpty,
                onCloud: { address, _ in
                    email = address
                    go(try await flow.submitEmail(address))
                },
                onScanned: { ServerRegistry.shared.onInvite($0) },
                onJoined: { _ in Router.shared.root() },
                header: {
                    VStack(spacing: 0) {
                        LogoTile(name: "Sikemux", isSikemux: true, size: 72)
                        FormTitle(text: "Sign in to Sikemux")
                    }
                }
            )
            .padding(.horizontal, 22)
            .padding(.top, 28)
            .padding(.bottom, bottomGap)
        }
        .scrollBounceBehavior(.basedOnSize)
        .scrollDismissesKeyboard(.interactively)
    }

    private var form: some View {
        VStack(spacing: 12) {
            PasswordField(placeholder: "Password", text: $password, autoFocus: true)
                .textContentType(step == .password ? .password : .newPassword)
                .submitLabel(.go)
                .onSubmit(submit)
                .id(stepKey)
            if let problem { ProblemLine(text: problem) }
            ActionButton(buttonTitle, kind: .primary, busy: busy, action: submit)
                .disabled(password.isEmpty)
            if step == .password {
                WordButton(title: "Forgot your password?") {
                    run { try await flow.forgot() }
                }
                .disabled(busy)
            }
        }
        .padding(.horizontal, 24)
        .padding(.top, 24)
    }

    private var isCode: Bool {
        if case .code = step { return true }
        return false
    }

    private var stepKey: String {
        switch step {
        case .password: "password"
        case .create: "create"
        default: "new-password"
        }
    }

    private var title: String {
        switch step {
        case .email: ""
        case .password: "Enter your password"
        case .create: "Choose a password"
        case .code: "Check your email"
        case .newPassword: "Choose a new password"
        }
    }

    private var detail: String? {
        switch step {
        case .code: "Sikemux sent you a 6-digit code."
        case .create: "At least 15 characters."
        default: nil
        }
    }

    private var buttonTitle: String {
        switch step {
        case .password: "Sign in"
        case .create: "Create account"
        default: "Save password"
        }
    }

    private func submit() {
        guard !busy else { return }
        switch step {
        case .password: run { try await flow.submitPassword(password) }
        case .create: run { try await flow.submitNewAccount(email: email, password: password) }
        case .newPassword: run { try await flow.submitNewPassword(password) }
        case .email, .code: break
        }
    }

    private func submitCode(_ purpose: CodePurpose, _ typed: String) {
        run(clearingCode: true) { try await flow.submitCode(purpose, typed) }
    }

    /// Runs one step, moving on to what it says comes next, or showing its problem instead.
    private func run(clearingCode: Bool = false, _ work: @escaping () async throws -> SignInStep?) {
        busy = true
        problem = nil
        Task {
            defer {
                busy = false
                if clearingCode { code = "" }
            }
            do {
                if let next = try await work() { go(next) } else { Router.shared.root() }
            } catch {
                problem = Sikemux.problem(error)
            }
        }
    }

    private func go(_ next: SignInStep) {
        problem = nil
        password = ""
        code = ""
        step = next
    }

    private func back() {
        if step != .email {
            flow.reset()
            go(.email)
        } else if found != nil {
            found = nil
        } else {
            dismiss()
        }
    }
}
