import SwiftUI

struct PlaybookSheet: View {
    @Environment(\.palette) private var palette
    let core: String
    let projectPath: String?
    let onClose: () -> Void

    @State private var state: AttentionStateView?
    @State private var playbook: PlaybookSnapshot?
    @State private var banner: String?
    @State private var problemText: String?
    @State private var unsupported = false

    private var activeProject: String? {
        projectPath ?? Hub.shared.live(core).view?.workspace.projects.first?.path
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Attention and Playbook")
                .font(Theme.ui(18, .semibold))
                .tracking(-0.3)
                .foregroundStyle(palette.ink)
                .padding(.horizontal, 4)
                .padding(.bottom, 6)

            if let banner {
                Text(banner)
                    .font(Theme.meta)
                    .foregroundStyle(palette.live)
                    .padding(.horizontal, 4)
                    .padding(.bottom, 6)
            }
            if let problemText {
                Text(problemText)
                    .font(Theme.meta)
                    .foregroundStyle(palette.danger)
                    .padding(.horizontal, 4)
                    .padding(.bottom, 6)
            }

            if unsupported {
                Text("Update Sikemux on this host to manage Attention and Playbook from mobile.")
                    .font(Theme.ui(14))
                    .foregroundStyle(palette.secondary)
                    .padding(4)
            } else if let current = state {
                content(current)
            } else {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small).tint(palette.accent)
                    Text("Loading attention settings…").font(Theme.meta).foregroundStyle(palette.tertiary)
                }
                .padding(8)
            }
        }
        .task(id: "\(core)|\(activeProject ?? "")") {
            await refreshAll()
        }
    }

    @ViewBuilder
    private func content(_ current: AttentionStateView) -> some View {
        let policy = current.snapshot.policy
        InsetSectionLabel("Attention", first: true)
        InsetCard {
            decisionDecksRow(
                windows: policy.deckWindowsMin ?? [],
                queued: current.snapshot.deckQueued ?? 0
            )
            InsetDivider()
            SwitchRow(
                icon: Icons.clock,
                title: "Quiet hours",
                isOn: Binding(
                    get: { policy.quietHoursEnabled == true },
                    set: { on in
                        updatePolicy(feedback: on ? "Quiet hours on" : "Quiet hours off") {
                            $0.quietHoursEnabled = on
                        }
                    }
                )
            ) {
                let start = Self.formatMinutes(policy.quietHoursStartMin ?? 22 * 60)
                let end = Self.formatMinutes(policy.quietHoursEndMin ?? 8 * 60)
                Text("\(start) to \(end)")
                    .font(Theme.meta)
                    .foregroundStyle(palette.tertiary)
            }
            InsetDivider()
            SwitchRow(
                icon: Icons.eye,
                title: "Seen for me",
                isOn: Binding(
                    get: { policy.autoFoldLook == true },
                    set: { on in
                        updatePolicy(feedback: on ? "Auto-folding Look asks" : "Showing Look asks") {
                            $0.autoFoldLook = on
                        }
                    }
                )
            ) {
                Text("Folds low-stakes Look updates into your digest.")
                    .font(Theme.meta)
                    .foregroundStyle(palette.tertiary)
            }
            InsetDivider()
            dailyCapRow(cap: policy.dailyTasteCap ?? 12, today: current.snapshot.tasteToday ?? 0)
        }

        HStack(spacing: 6) {
            Text("Always rings:").font(Theme.meta).foregroundStyle(palette.tertiary)
            ForEach(["Money", "Access", "Production"], id: \.self) { tag in
                Text(tag)
                    .font(Theme.ui(11.5, .medium))
                    .foregroundStyle(palette.warn)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2)
                    .background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(palette.warn.opacity(0.14)))
            }
        }
        .padding(.horizontal, 4)
        .padding(.top, 10)

        let rules = current.outbound.rules ?? []
        let bundled = current.outbound.bundled ?? []
        if !rules.isEmpty || !bundled.isEmpty {
            InsetSectionLabel("Outbound limits")
            InsetCard {
                ForEach(Array(rules.enumerated()), id: \.element.id) { index, rule in
                    if index > 0 { InsetDivider() }
                    outboundRuleRow(rule)
                }
                ForEach(bundled, id: \.id) { item in
                    InsetDivider()
                    HStack(spacing: 8) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(item.target).font(Theme.ui(14, .medium)).foregroundStyle(palette.ink)
                            Text(item.summary).font(Theme.meta).foregroundStyle(palette.tertiary).lineLimit(1)
                        }
                        Spacer()
                        Button("Release") {
                            releaseBundle(id: item.id, target: item.target)
                        }
                        .font(Theme.ui(13, .semibold))
                        .foregroundStyle(palette.accent)
                        .buttonStyle(PressFade())
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, 10)
                }
            }
        }

        let candidates = playbook?.graduationCandidates ?? []
        if !candidates.isEmpty {
            InsetSectionLabel("Trust graduation")
            InsetCard {
                ForEach(Array(candidates.enumerated()), id: \.element.id) { index, candidate in
                    if index > 0 { InsetDivider() }
                    graduationRow(candidate)
                }
            }
        }
    }

    private func decisionDecksRow(windows: [Int], queued: Int) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("Decision decks").font(Theme.ui(15, .medium)).foregroundStyle(palette.ink)
                Spacer()
                if queued > 0 {
                    Button("Release \(queued) now") { releaseDeckNow() }
                        .font(Theme.ui(12.5, .semibold))
                        .foregroundStyle(palette.ground)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(palette.accent))
                        .buttonStyle(PressFade())
                }
            }
            HStack(spacing: 6) {
                ForEach([9 * 60, 14 * 60, 18 * 60], id: \.self) { min in
                    let active = windows.contains(min)
                    let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
                    Button {
                        updatePolicy(feedback: "Updated deck schedule") { policy in
                            var now = policy.deckWindowsMin ?? []
                            if let idx = now.firstIndex(of: min) {
                                now.remove(at: idx)
                            } else {
                                now.append(min)
                                now.sort()
                            }
                            policy.deckWindowsMin = now
                        }
                    } label: {
                        Text(Self.formatMinutes(min))
                            .font(Theme.mono(12))
                            .foregroundStyle(active ? palette.accent : palette.secondary)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 5)
                            .background(shape.fill(active ? palette.accentSoft : palette.raised))
                            .overlay(shape.strokeBorder(active ? palette.accent : palette.border, lineWidth: 1))
                    }
                    .buttonStyle(PressFade())
                }
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
    }

    private func dailyCapRow(cap: Int, today: Int) -> some View {
        HStack(spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                Text("Daily taste cap").font(Theme.ui(15, .medium)).foregroundStyle(palette.ink)
                Text("\(today) of \(cap) today").font(Theme.meta).foregroundStyle(palette.tertiary)
            }
            Spacer()
            Button("-") {
                guard cap > 2 else { return }
                updatePolicy(feedback: "Daily cap set to \(cap - 2)") { $0.dailyTasteCap = cap - 2 }
            }
            .font(Theme.ui(15, .semibold))
            .frame(width: 30, height: 30)
            .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(palette.raised))
            .buttonStyle(PressFade())
            Text("\(cap)").font(Theme.mono(13.5)).foregroundStyle(palette.ink)
            Button("+") {
                guard cap < 60 else { return }
                updatePolicy(feedback: "Daily cap set to \(cap + 2)") { $0.dailyTasteCap = cap + 2 }
            }
            .font(Theme.ui(15, .semibold))
            .frame(width: 30, height: 30)
            .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(palette.raised))
            .buttonStyle(PressFade())
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private func outboundRuleRow(_ rule: OutboundBudgetRule) -> some View {
        HStack(spacing: 10) {
            IconView(icon: Self.outboundIcon(rule), size: 17).foregroundStyle(palette.secondary)
            VStack(alignment: .leading, spacing: 2) {
                Text(rule.targetPattern)
                    .font(Theme.ui(14.5, .medium))
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                Text("Max \(rule.maxSends) per \(Self.formatWindow(rule.windowSecs))")
                    .font(Theme.meta)
                    .foregroundStyle(palette.tertiary)
            }
            Spacer()
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private func graduationRow(_ candidate: PlaybookGraduationCandidate) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(candidate.proposedRule).font(Theme.ui(14.5, .medium)).foregroundStyle(palette.ink)
            Text("Matched \(candidate.matches) of \(candidate.total) picks (\(candidate.matchPct)%)")
                .font(Theme.meta)
                .foregroundStyle(palette.tertiary)
            HStack(spacing: 8) {
                ActionButton("Approve rule", kind: .primary) { graduate(candidate, approve: true) }
                ActionButton("Dismiss") { graduate(candidate, approve: false) }
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
    }

    private func refreshAll() async {
        guard let connection = Hub.shared.live(core).connection else { return }
        do {
            state = try await connection.call(PhoneCall.AttentionState.self, NoParams())
            problemText = nil
        } catch {
            if isUnsupportedHostCall(error) { unsupported = true } else { problemText = problem(error) }
        }
        if let activeProject {
            playbook = try? await connection.call(PlaybookCalls.Read.self, PlaybookCallParams(project: activeProject))
        }
    }

    private func updatePolicy(feedback: String, mutate: (inout AttentionPolicy) -> Void) {
        guard var current = state, let connection = Hub.shared.live(core).connection else { return }
        let before = current.snapshot.policy
        var next = before
        mutate(&next)
        current.snapshot.policy = next
        state = current
        Haptics.select()
        Task {
            do {
                state = try await connection.call(PhoneCall.SetAttentionPolicy.self, next)
                banner = feedback
                problemText = nil
            } catch {
                var reverted = current
                reverted.snapshot.policy = before
                state = reverted
                problemText = problem(error)
                Haptics.failure()
            }
        }
    }

    private func releaseDeckNow() {
        guard let connection = Hub.shared.live(core).connection else { return }
        Task {
            do {
                let res = try await connection.call(
                    PhoneCall.FlushDecisionDeck.self,
                    FlushDeckParams(project: activeProject, acceptPicks: false)
                )
                banner = "Released \(res.released) asks from deck"
                Haptics.success()
                await refreshAll()
            } catch {
                problemText = problem(error)
                Haptics.failure()
            }
        }
    }

    private func releaseBundle(id: String, target: String) {
        guard let connection = Hub.shared.live(core).connection else { return }
        Task {
            do {
                _ = try await connection.call(
                    PhoneCall.ReleaseOutboundBundle.self,
                    ReleaseBundleParams(id: id, discard: false)
                )
                banner = "Released \(target)"
                await refreshAll()
            } catch {
                problemText = problem(error)
            }
        }
    }

    private func graduate(_ candidate: PlaybookGraduationCandidate, approve: Bool) {
        guard let activeProject, let connection = Hub.shared.live(core).connection else { return }
        Task {
            do {
                if approve {
                    playbook = try await connection.call(
                        PlaybookCalls.Graduate.self,
                        GraduateRuleCallParams(
                            project: activeProject,
                            candidateId: candidate.id,
                            ruleText: candidate.proposedRule
                        )
                    )
                    banner = "Graduated rule to Playbook"
                    Haptics.success()
                } else {
                    playbook = try await connection.call(
                        PlaybookCalls.DismissGraduation.self,
                        DismissGraduationCallParams(project: activeProject, candidateId: candidate.id)
                    )
                    banner = "Dismissed offer"
                }
            } catch {
                problemText = problem(error)
                Haptics.failure()
            }
        }
    }

    private static func outboundIcon(_ rule: OutboundBudgetRule) -> IconDef {
        let lower = rule.targetPattern.lowercased()
        if lower.contains("github") { return Icons.github }
        if lower.contains("slack") { return Icons.slack }
        if lower.contains("linear") { return Icons.linear }
        if lower.contains("jira") { return Icons.jira }
        if rule.scope == .release { return Icons.rocket }
        if rule.scope == .channel { return Icons.message }
        return Icons.inbox
    }

    private static func formatMinutes(_ minutes: Int) -> String {
        let h = min(23, max(0, minutes / 60))
        let m = min(59, max(0, minutes % 60))
        return String(format: "%02d:%02d", h, m)
    }

    private static func formatWindow(_ secs: Int) -> String {
        if secs >= 86400 { return "\(secs / 86400)d" }
        if secs >= 3600 { return "\(secs / 3600)h" }
        return "\(max(1, secs / 60))m"
    }
}
