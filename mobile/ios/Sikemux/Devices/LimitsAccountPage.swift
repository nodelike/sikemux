import SwiftUI

/// One account's plan: every limit with when it refills, and the resets it has left.
struct LimitsAccountPage: View {
    @Environment(\.palette) private var palette
    let account: LimitAccount
    let now: Date
    let refresh: LimitsRefreshButton
    let back: () -> Void

    private struct Line: Identifiable {
        let name: String
        let window: UsageWindow
        var id: String { name }
    }

    private var lines: [Line] {
        var found: [Line] = []
        if let session = account.session { found.append(Line(name: String(localized: "Session"), window: session)) }
        if let week = account.week { found.append(Line(name: String(localized: "Week"), window: week)) }
        for scope in account.scopes {
            let both = scope.session != nil && scope.week != nil
            if let session = scope.session {
                found.append(Line(name: "\(scope.name) · 5h", window: session))
            }
            if let week = scope.week {
                let name = both || week.scope != nil ? String(localized: "\(scope.name) · week") : scope.name
                found.append(Line(name: name, window: week))
            }
        }
        return found
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Button(action: back) {
                    HStack(spacing: 6) {
                        IconView(icon: Icons.chevron, size: 14).rotationEffect(.degrees(180))
                        Text("All accounts").font(Theme.ui(14))
                    }
                    .foregroundStyle(palette.secondary)
                    .frame(minHeight: 44)
                    .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
                Spacer()
                refresh
            }
            SheetScrollBody {
                VStack(alignment: .leading, spacing: 0) {
                    identity.padding(.top, 4).padding(.bottom, 18)
                    if account.hasLimits {
                        table
                    } else {
                        Text(account.usage.signedIn ? account.nothing : String(localized: "Signed out"))
                            .font(Theme.ui(14))
                            .foregroundStyle(account.isInactive ? palette.warn : palette.tertiary)
                    }
                    if let problem = account.usage.problem, !problem.isEmpty {
                        Text(problem)
                            .font(Theme.ui(12.5))
                            .foregroundStyle(palette.tertiary)
                            .padding(.top, 8)
                    }
                    if account.resets.isEmpty {
                        Color.clear.frame(height: 20)
                    } else {
                        LimitsResets(account: account, now: now).padding(.top, 16)
                    }
                }
                .padding(.horizontal, 16)
            }
            .padding(.horizontal, -16)
        }
    }

    private var identity: some View {
        HStack(alignment: .top, spacing: 12) {
            AgentMark(provider: account.provider, size: 24).padding(.top, 1)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 8) {
                    Text(account.agent).font(Theme.ui(16, .semibold)).foregroundStyle(palette.ink)
                    if let tier = account.usage.usage?.tier ?? account.usage.usage?.plan, !tier.isEmpty {
                        Text(tier)
                            .font(Theme.ui(11, .medium))
                            .foregroundStyle(palette.secondary)
                            .padding(.horizontal, 6)
                            .frame(height: 18)
                            .background(RoundedRectangle(cornerRadius: 4, style: .continuous).fill(palette.raised))
                            .overlay(
                                RoundedRectangle(cornerRadius: 4, style: .continuous)
                                    .strokeBorder(palette.border, lineWidth: 1))
                    }
                }
                if let signIn = account.signIn {
                    SignInText(signIn: signIn).font(Theme.ui(13)).foregroundStyle(palette.secondary)
                }
                if account.startsHere {
                    HStack(spacing: 6) {
                        Dot(color: palette.accent, size: 6)
                        Text("New chats start here").font(Theme.ui(12.5)).foregroundStyle(palette.secondary)
                    }
                    .padding(.top, 3)
                }
            }
        }
        .lineLimit(1)
        .accessibilityElement(children: .combine)
    }

    private var table: some View {
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                LimitCaps("Limits")
                Spacer(minLength: 8)
                LimitCaps("Used").frame(width: 50, alignment: .trailing)
                LimitCaps("Refills").frame(width: 158, alignment: .trailing)
            }
            .padding(.bottom, 6)
            .accessibilityHidden(true)
            ForEach(lines) { line in
                row(line)
            }
        }
    }

    private func row(_ line: Line) -> some View {
        HStack(spacing: 0) {
            Text(line.name).font(Theme.ui(14)).foregroundStyle(palette.ink)
            Spacer(minLength: 8)
            switch account.reading(line.window, now: now) {
            case .used(let used, let refills):
                LimitPercent(used: used)
                HStack(spacing: 8) {
                    if let refills {
                        if refills.timeIntervalSince(now) < 7 * 86_400 {
                            Text(LimitsFormat.refillsIn(refills, now: now)).foregroundStyle(palette.secondary)
                        }
                        Text(LimitsFormat.refillsAt(refills, now: now))
                            .foregroundStyle(palette.tertiary)
                            .frame(minWidth: 92, alignment: .trailing)
                    }
                }
                .frame(width: 158, alignment: .trailing)
            case .refilling:
                LimitPercent(used: 0)
                Working().frame(width: 158, alignment: .trailing)
            case .old(let age):
                Text(age.isEmpty ? String(localized: "not read yet") : String(localized: "last read \(age)"))
                    .foregroundStyle(palette.tertiary)
            }
        }
        .font(Theme.ui(12.5))
        .monospacedDigit()
        .lineLimit(1)
        .frame(minHeight: 36)
        .accessibilityElement(children: .combine)
    }
}

/// The resets an account has left, on a ground of their own at the foot of its page.
private struct LimitsResets: View {
    @Environment(\.palette) private var palette
    let account: LimitAccount
    let now: Date
    private let store = LimitsStore.shared

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                LimitCaps("Resets")
                Spacer()
                Text("\(account.usage.usage?.resets?.left ?? 0) left")
                    .font(Theme.ui(12))
                    .foregroundStyle(palette.tertiary)
            }
            .padding(.bottom, 4)
            ForEach(account.resets, id: \.label) { kind in
                if let reset = pressed(kind) {
                    ResetStage(reset: reset, undo: store.undoReset)
                } else {
                    row(kind)
                }
            }
            // The kind it spent may be gone from the list by the time it is done.
            if let reset = store.reset, reset.account == account.id, reset.stage == .done,
                !account.resets.contains(where: { $0.label == reset.kind })
            {
                ResetStage(reset: reset, undo: store.undoReset)
            }
        }
        .padding(.top, 14)
        .padding(.bottom, 16)
        .background(palette.sunken.padding(.horizontal, -16).padding(.bottom, -60))
        .overlay(alignment: .top) { Hairline(color: palette.border).padding(.horizontal, -16) }
    }

    private func pressed(_ kind: ResetKind) -> LimitReset? {
        guard let reset = store.reset, reset.account == account.id, reset.kind == kind.label else { return nil }
        if case .failed = reset.stage { return nil }
        return reset
    }

    private func row(_ kind: ResetKind) -> some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text("\(kind.short) reset").font(Theme.ui(14, .medium)).foregroundStyle(palette.ink)
                if let reset = store.reset, reset.account == account.id, reset.kind == kind.label,
                    case .failed(let why) = reset.stage
                {
                    Text(why).font(Theme.ui(12)).foregroundStyle(palette.danger)
                } else {
                    Text(expiry(kind)).font(Theme.ui(12)).foregroundStyle(expiryInk(kind))
                }
            }
            Spacer(minLength: 8)
            if kind.usable == false {
                Text("Not yet").font(Theme.ui(13)).foregroundStyle(palette.tertiary)
            } else if account.canReset {
                Chip(title: "Use", disabled: store.resetBusy) { store.hold(kind, of: account) }
                    .accessibilityLabel("Use a \(kind.short) reset")
            }
        }
        .frame(minHeight: 52)
    }

    private func expiry(_ kind: ResetKind) -> String {
        let left = String(localized: "\(kind.left) left")
        guard let useBy = kind.useBy else { return left }
        return String(localized: "\(left) · until \(LimitsFormat.day(Format.date(millis: useBy)))")
    }

    private func expiryInk(_ kind: ResetKind) -> Color {
        guard let useBy = kind.useBy else { return palette.tertiary }
        let days = Format.date(millis: useBy).timeIntervalSince(now) / 86_400
        return days < 7 ? palette.danger : days < 31 ? palette.warn : palette.tertiary
    }
}

/// A reset under way, in the place of its row.
private struct ResetStage: View {
    @Environment(\.palette) private var palette
    let reset: LimitReset
    let undo: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            switch reset.stage {
            case .held(let left):
                VStack(alignment: .leading, spacing: 2) {
                    Text(reset.what.map { "Resetting \($0) to 0%" } ?? "Resetting every used-up limit")
                        .font(Theme.ui(14, .medium))
                        .foregroundStyle(palette.ink)
                    Text("in \(left)s, then it cannot be taken back")
                        .font(Theme.ui(12))
                        .monospacedDigit()
                        .foregroundStyle(palette.tertiary)
                }
                Spacer(minLength: 8)
                Chip(title: "Undo", action: undo)
            case .sending:
                Working()
                Text("Sending the reset…").font(Theme.ui(14)).foregroundStyle(palette.secondary)
                Spacer(minLength: 0)
            case .done:
                IconView(icon: Icons.check, size: 15).foregroundStyle(palette.live)
                Text(reset.what.map { "\(capitalised($0)) is back to 0%" } ?? "Every used-up limit is back to 0%")
                    .font(Theme.ui(14, .medium))
                    .foregroundStyle(palette.ink)
                Spacer(minLength: 0)
            case .failed:
                EmptyView()
            }
        }
        .frame(minHeight: 52)
        .accessibilityElement(children: .contain)
    }

    private func capitalised(_ what: String) -> String { what.prefix(1).uppercased() + what.dropFirst() }
}
