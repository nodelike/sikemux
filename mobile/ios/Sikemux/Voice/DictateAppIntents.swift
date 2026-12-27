import AppIntents
import Foundation

/// Project target exposed to iOS Shortcuts, Back Tap, Siri, and AirPods from the App Group chief snapshot.
struct DictateProjectEntity: AppEntity, Sendable {
    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Project"
    static let defaultQuery = DictateProjectQuery()

    let id: String
    let host: String
    let projectId: String
    let projectName: String
    let hostName: String

    var displayRepresentation: DisplayRepresentation {
        DisplayRepresentation(
            title: LocalizedStringResource(stringLiteral: projectName),
            subtitle: LocalizedStringResource(stringLiteral: hostName)
        )
    }

    init(chief: ShareSnapshot.Chief) {
        id = chief.id
        host = chief.host
        projectId = chief.projectId
        projectName = chief.project
        hostName = chief.hostName
    }
}

struct DictateProjectQuery: EntityQuery, Sendable {
    func entities(for identifiers: [String]) async throws -> [DictateProjectEntity] {
        let wanted = Set(identifiers)
        return allProjects().filter { wanted.contains($0.id) }
    }

    func suggestedEntities() async throws -> [DictateProjectEntity] {
        allProjects()
    }

    func defaultResult() async -> DictateProjectEntity? {
        allProjects().first
    }

    private func allProjects() -> [DictateProjectEntity] {
        guard let snapshot = StashShared.read(), !snapshot.locked else { return [] }
        return snapshot.chiefs.map(DictateProjectEntity.init(chief:))
    }
}

/// Opens Sikemux and routes directly into quick voice dictation for the chosen (or default) project's `@Chief`.
struct DictateToChiefIntent: AppIntent {
    static let title: LocalizedStringResource = "Dictate to Chief"
    static let description = IntentDescription(
        "Open Sikemux and start dictating a draft for your project Chief."
    )
    static let openAppWhenRun: Bool = true

    @Parameter(title: "Project")
    var project: DictateProjectEntity?

    @MainActor
    func perform() async throws -> some IntentResult {
        Router.shared.openDictate(
            core: project?.host,
            project: project?.projectId,
            source: "app_intent"
        )
        return .result()
    }
}

/// Exposes zero-friction Back Tap, Action Button, Siri, and AirPods voice shortcuts.
struct SikemuxAppShortcuts: AppShortcutsProvider {
    static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: DictateToChiefIntent(),
            phrases: [
                "Dictate to \(.applicationName)",
                "Dictate to Chief in \(.applicationName)",
                "Voice note in \(.applicationName)",
            ],
            shortTitle: "Dictate to Chief",
            systemImageName: "mic.fill"
        )
    }
}
