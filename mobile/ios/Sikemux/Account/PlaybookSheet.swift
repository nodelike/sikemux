import SwiftUI

/// Attention and Playbook in a sheet of its own, as the asks deck opens it.
struct PlaybookSheet: View {
    @Environment(\.palette) private var palette
    let core: String

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Attention and Playbook")
                .font(Theme.ui(18, .semibold))
                .tracking(-0.3)
                .foregroundStyle(palette.ink)
                .padding(.horizontal, 4)
            PlaybookSettings(core: core)
        }
    }
}

struct PlaybookSettings: View {
    @Environment(\.palette) private var palette
    let core: String

    private static let batchTimes = [9 * 60 + 30, 10 * 60 + 30, 11 * 60 + 30, 16 * 60 + 30, 17 * 60 + 30, 18 * 60 + 30]
    private static let alwaysRings = [
        String(localized: "Access"), String(localized: "Actions"), String(localized: "Money"),
    ]

    @State private var state: AttentionStateView?
    @State private var playbook: PlaybookSnapshot?
    @State private var banner: String?
    @State private var problemText: String?
    @State private var unsupported = false

    private var activeProject: String? {
        Hub.shared.live(core).view?.workspace.projects.first?.path
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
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
            questionBatchesRow(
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
            dailyCapRow(cap: policy.dailyTasteCap ?? 12, today: current.snapshot.tasteToday ?? 0)
        }

        InsetCard {
            VStack(alignment: .leading, spacing: 8) {
                rowTitle("Always ring for", "These never wait for a batch or quiet hours.")
                Wrap(spacing: 6) {
                    ForEach(Self.alwaysRings, id: \.self) { kind in
                        Text(kind)
                            .font(Theme.ui(12.5, .medium))
                            .foregroundStyle(palette.ink)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 5)
                            .background(chipShape.fill(palette.raised))
                            .overlay(chipShape.strokeBorder(palette.border, lineWidth: 1))
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 14)
            .padding(.vertical, 12)
        }
        .padding(.top, 10)

        let candidates = playbook?.graduationCandidates ?? []
        if !candidates.isEmpty {
            InsetSectionLabel("Suggested rules")
            InsetCard {
                ForEach(Array(candidates.enumerated()), id: \.element.id) { index, candidate in
                    if index > 0 { InsetDivider() }
                    graduationRow(candidate)
                }
            }
        }
    }

    private var chipShape: RoundedRectangle { RoundedRectangle(cornerRadius: 8, style: .continuous) }

    private func rowTitle(_ title: LocalizedStringKey, _ detail: LocalizedStringKey) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title).font(Theme.ui(15, .medium)).foregroundStyle(palette.ink)
            Text(detail).font(Theme.meta).foregroundStyle(palette.tertiary)
        }
    }

    private func questionBatchesRow(windows: [Int], queued: Int) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .top) {
                rowTitle("Question batches", "Small choices wait for these times.")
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
            Wrap(spacing: 6) {
                ForEach(Set(Self.batchTimes + windows).sorted(), id: \.self) { min in
                    let active = windows.contains(min)
                    Button {
                        updatePolicy(feedback: String(localized: "Question batches updated")) { policy in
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
                            .background(chipShape.fill(active ? palette.accentSoft : palette.raised))
                            .overlay(chipShape.strokeBorder(active ? palette.accent : palette.border, lineWidth: 1))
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
                Text("Small choices a day").font(Theme.ui(15, .medium)).foregroundStyle(palette.ink)
                Text("\(today) of \(cap) today. The rest roll over.").font(Theme.meta).foregroundStyle(palette.tertiary)
            }
            Spacer()
            Button("-") {
                guard cap > 2 else { return }
                updatePolicy(feedback: String(localized: "\(cap - 2) small choices a day")) {
                    $0.dailyTasteCap = cap - 2
                }
            }
            .font(Theme.ui(15, .semibold))
            .foregroundStyle(palette.ink)
            .frame(width: 30, height: 30)
            .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(palette.raised))
            .buttonStyle(PressFade())
            Text("\(cap)").font(Theme.mono(13.5)).foregroundStyle(palette.ink)
            Button("+") {
                guard cap < 60 else { return }
                updatePolicy(feedback: String(localized: "\(cap + 2) small choices a day")) {
                    $0.dailyTasteCap = cap + 2
                }
            }
            .font(Theme.ui(15, .semibold))
            .foregroundStyle(palette.ink)
            .frame(width: 30, height: 30)
            .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(palette.raised))
            .buttonStyle(PressFade())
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
            do {
                playbook = try await connection.call(
                    PlaybookCalls.Read.self, PlaybookCallParams(project: activeProject))
            } catch {
                if !isUnsupportedHostCall(error) { problemText = problem(error) }
            }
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
                banner =
                    res.released == 1
                    ? String(localized: "Released 1 ask") : String(localized: "Released \(res.released) asks")
                Haptics.success()
                await refreshAll()
            } catch {
                problemText = problem(error)
                Haptics.failure()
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
                    banner = String(localized: "Rule added to Playbook")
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

    private static func formatMinutes(_ minutes: Int) -> String {
        let h = min(23, max(0, minutes / 60))
        let m = min(59, max(0, minutes % 60))
        return String(format: "%02d:%02d", h, m)
    }
}
