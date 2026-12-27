import Foundation
import SikemuxCore

/// Inbound request parsed from `sikemux://dictate`, App Intents, ControlWidget, or Shortcuts.
struct DictateRequest: Equatable, Sendable {
    let core: String?
    let project: String?
    let source: String?
    let requestId: UUID

    init(core: String? = nil, project: String? = nil, source: String? = nil, requestId: UUID = UUID()) {
        self.core = core?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty
        self.project = project?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty
        self.source = source?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty
        self.requestId = requestId
    }
}

/// Transcript handed off to a `@Chief` chat composer: appended non-destructively, never auto-sent.
struct PendingDictationDraft: Equatable, Sendable {
    let core: String
    let agentId: String
    let project: String?
    let text: String
}

struct PinnedDictationProject: Codable, Equatable, Sendable {
    let core: String
    let projectId: String
    let projectName: String?
}

enum DictationTargetSource: String, Equatable, Sendable {
    case explicit
    case pinnedDefault
    case lastOpenProject
    case mostRecentChief
    case fallbackProject
}

struct ResolvedDictationTarget: Equatable, Sendable {
    let core: String
    let hostName: String
    let projectId: String
    let projectName: String
    let chiefAgentId: String?
    let spaceId: String?
    let isSpaceHome: Bool
    let source: DictationTargetSource

    func toDictationTarget() -> DictationTarget {
        DictationTarget.quick(core: core, project: projectId, agentId: chiefAgentId)
    }
}

/// Lightweight persistence for the optional user-pinned default dictation project.
enum DictationTargetPrefs {
    private static let key = "sikemux.dictation.pinned-project"

    static func pinnedProject(_ defaults: UserDefaults = .standard) -> PinnedDictationProject? {
        guard let data = defaults.data(forKey: key) else { return nil }
        return try? JSONDecoder().decode(PinnedDictationProject.self, from: data)
    }

    static func setPinnedProject(_ project: PinnedDictationProject?, _ defaults: UserDefaults = .standard) {
        if let project, let data = try? JSONEncoder().encode(project) {
            defaults.set(data, forKey: key)
        } else {
            defaults.removeObject(forKey: key)
        }
    }
}

/// Org-agnostic dictation target candidate built from a host's live view (zero org/repo assumptions).
struct DictationHostCandidate: Equatable, Sendable, Identifiable {
    let core: String
    let hostName: String
    let projectId: String
    let projectName: String
    let chiefAgentId: String?
    let spaceId: String?
    let isSpaceHome: Bool
    let activeAt: Int

    var id: String { "\(core):\(projectId)" }

    var hasChief: Bool { !(chiefAgentId ?? "").isEmpty }

    func matchesProject(_ key: String) -> Bool {
        projectId == key || projectName.caseInsensitiveCompare(key) == .orderedSame
    }

    /// Projects with a Chief first, then the most recently active.
    static func ranked(_ a: Self, _ b: Self) -> Bool {
        if a.hasChief != b.hasChief { return a.hasChief }
        if a.activeAt != b.activeAt { return a.activeAt > b.activeAt }
        return a.projectName.localizedCaseInsensitiveCompare(b.projectName) == .orderedAscending
    }

    func resolved(as source: DictationTargetSource) -> ResolvedDictationTarget {
        ResolvedDictationTarget(
            core: core,
            hostName: hostName,
            projectId: projectId,
            projectName: projectName,
            chiefAgentId: chiefAgentId,
            spaceId: spaceId,
            isSpaceHome: isSpaceHome,
            source: source
        )
    }
}

/// Pure org-agnostic target resolver:
/// (1) explicit param -> (2) persisted pinned default -> (3) lastOpenProject ->
/// (4) most recently active full-access project `@Chief` (falling back to any full-access project).
func resolveDictationTarget(
    request: DictateRequest?,
    candidates unsorted: [DictationHostCandidate],
    pinned: PinnedDictationProject?,
    lastOpen: (core: String, project: String)?
) -> ResolvedDictationTarget? {
    let candidates = unsorted.sorted(by: DictationHostCandidate.ranked)
    guard !candidates.isEmpty else { return nil }

    if let explicit = resolveExplicitCandidate(
        request: request, candidates: candidates, pinned: pinned, lastOpen: lastOpen)
    {
        return explicit
    }
    if let pinned, let hit = matchCandidate(candidates, core: pinned.core, projectKey: pinned.projectId) {
        return hit.resolved(as: .pinnedDefault)
    }
    if let lastOpen, let hit = matchCandidate(candidates, core: lastOpen.core, projectKey: lastOpen.project) {
        return hit.resolved(as: .lastOpenProject)
    }
    let best = candidates[0]
    return best.resolved(as: best.hasChief ? .mostRecentChief : .fallbackProject)
}

private func resolveExplicitCandidate(
    request: DictateRequest?,
    candidates: [DictationHostCandidate],
    pinned: PinnedDictationProject?,
    lastOpen: (core: String, project: String)?
) -> ResolvedDictationTarget? {
    let explicitCore = request?.core
    let explicitProject = request?.project
    guard explicitCore != nil || explicitProject != nil else { return nil }

    if let explicitCore, let explicitProject {
        return matchCandidate(candidates, core: explicitCore, projectKey: explicitProject)?.resolved(as: .explicit)
    }
    if let explicitProject {
        let matching = candidates.filter { $0.matchesProject(explicitProject) }
        let chosen =
            matching.first { $0.core == pinned?.core }
            ?? matching.first { $0.core == lastOpen?.core }
            ?? matching.first
        return chosen?.resolved(as: .explicit)
    }
    guard let explicitCore else { return nil }
    let onCore = candidates.filter { $0.core == explicitCore }
    guard !onCore.isEmpty else { return nil }
    let chosen =
        pinned.flatMap { pin in
            pin.core == explicitCore ? onCore.first { $0.matchesProject(pin.projectId) } : nil
        }
        ?? lastOpen.flatMap { last in
            last.core == explicitCore ? onCore.first { $0.matchesProject(last.project) } : nil
        }
        ?? onCore.first
    return chosen?.resolved(as: .explicit)
}

private func matchCandidate(
    _ candidates: [DictationHostCandidate],
    core: String,
    projectKey: String
) -> DictationHostCandidate? {
    candidates.first { $0.core == core && $0.matchesProject(projectKey) }
}

/// Live-Hub target resolution + `@Chief` creation + non-destructive composer draft handoff for PR 3.
@MainActor
enum DictationPlumbing {
    static func resolveTarget(request: DictateRequest? = nil) -> ResolvedDictationTarget? {
        let candidates = collectFullAccessCandidates()
        return resolveDictationTarget(
            request: request,
            candidates: candidates,
            pinned: DictationTargetPrefs.pinnedProject(),
            lastOpen: ShareExtension.currentLastOpenProject()
        )
    }

    /// Every project this phone may dictate to, likeliest first.
    static func projects() -> [DictationHostCandidate] {
        collectFullAccessCandidates().sorted(by: DictationHostCandidate.ranked)
    }

    /// Resolves an existing `@Chief` agent id or creates one via `openChief` / `openSpaceChief`.
    static func ensureChiefAgentId(for target: ResolvedDictationTarget) async throws -> String {
        if let existing = target.chiefAgentId, !existing.isEmpty { return existing }
        guard let connection = Hub.shared.live(target.core).connection, connection.isOpen() else {
            throw ChatProblem(String(localized: "Host is offline."))
        }
        return try await openOrCreateChiefChat(target: target, connection: connection)
    }

    static func openOrCreateChiefChat(
        target: ResolvedDictationTarget,
        connection: Connection
    ) async throws -> String {
        if let existing = target.chiefAgentId, !existing.isEmpty { return existing }
        if target.isSpaceHome, let spaceId = target.spaceId, !spaceId.isEmpty {
            let paramsData = try JSONEncoder().encode(["space": spaceId])
            let paramsJson = String(decoding: paramsData, as: UTF8.self)
            let raw = try await connection.call(method: "openSpaceChief", paramsJson: paramsJson)
            struct OpenedSpaceChief: Decodable { let agentId: String }
            let opened = try JSONDecoder().decode(OpenedSpaceChief.self, from: Data(raw.utf8))
            guard !opened.agentId.isEmpty else {
                throw ChatProblem(String(localized: "Host returned an empty space @Chief chat."))
            }
            return opened.agentId
        }
        let opened = try await connection.call(PhoneCall.OpenChief.self, OpenChiefParams(project: target.projectId))
        return opened.agentId
    }

    /// Appends a handed-off quick-dictation transcript non-destructively into `draft`, syncs `SetDraft`,
    /// and focuses the composer with caret at the end — NEVER auto-sends.
    static func applyPendingDraftIfNeeded(
        core: String,
        agentId: String,
        draft: ComposerDraft,
        focus: ComposerFocus
    ) {
        guard let pending = Router.shared.takeDictationDraft(core: core, agentId: agentId) else { return }
        let merged = joinVoiceTranscript(before: draft.text, spoken: pending.text)
        draft.write(merged)
        draft.keep()
        Task { @MainActor in
            await draft.save()
            focus.requestAtEnd()
        }
    }

    private static func collectFullAccessCandidates() -> [DictationHostCandidate] {
        var result: [DictationHostCandidate] = []
        for device in Hub.shared.devices where device.access == .full {
            guard let view = Hub.shared.live(device.core).view else { continue }
            var seen = Set<String>()
            for project in view.workspace.projects {
                seen.insert(project.id)
                let chiefId =
                    project.chief?.nilIfEmpty
                    ?? view.inbox.agents.first { $0.chief == true && $0.project == project.id }?.agentId
                let shown = chiefId.flatMap { id in
                    view.inbox.agents.first { $0.agentId == id } ?? view.inbox.kept?.first { $0.agentId == id }
                }
                let chat = chiefId.flatMap { id in view.chats.first { $0.agentId == id } }
                let recent = view.recent.first {
                    (chiefId != nil && $0.agentId == chiefId)
                        || ($0.project == project.id && $0.title == "Chief of staff")
                }
                let activeAt = shown?.activeAt ?? chat?.activeAt ?? recent?.activeAt ?? 0
                result.append(
                    DictationHostCandidate(
                        core: device.core,
                        hostName: device.displayName,
                        projectId: project.id,
                        projectName: project.name.isEmpty ? project.id : project.name,
                        chiefAgentId: chiefId,
                        spaceId: project.space,
                        isSpaceHome: project.spaceHome == true,
                        activeAt: activeAt
                    ))
            }
            for shown in view.inbox.agents where shown.chief == true {
                guard let projectId = shown.project, !seen.contains(projectId) else { continue }
                seen.insert(projectId)
                let projectName = view.project(id: projectId)?.name ?? shown.projectName ?? projectId
                result.append(
                    DictationHostCandidate(
                        core: device.core,
                        hostName: device.displayName,
                        projectId: projectId,
                        projectName: projectName,
                        chiefAgentId: shown.agentId,
                        spaceId: nil,
                        isSpaceHome: false,
                        activeAt: shown.activeAt ?? 0
                    ))
            }
        }
        return result
    }
}
