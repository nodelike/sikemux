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

    init(chief: ChiefSnapshot.Chief) {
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

    private func allProjects() -> [DictateProjectEntity] {
        guard let snapshot = ChiefSnapshots.read(), !snapshot.locked else { return [] }
        return snapshot.chiefs.map(DictateProjectEntity.init(chief:))
    }
}

/// Where the intent leads once iOS has brought the app forward; the app sets it, the widgets never do.
@MainActor
enum DictateOpening {
    static var open: ((_ core: String?, _ project: String?) -> Void)? {
        didSet {
            guard let open, let early else { return }
            self.early = nil
            open(early.core, early.project)
        }
    }
    /// Asked for before the app had finished starting.
    private static var early: (core: String?, project: String?)?

    static func ask(core: String?, project: String?) {
        if let open { open(core, project) } else { early = (core, project) }
    }
}

/// Opens Sikemux and routes directly into quick voice dictation for the chosen (or default) project's `@Chief`.
struct DictateToChiefIntent: AppIntent {
    static let title: LocalizedStringResource = "Dictate to @Chief"
    static let description = IntentDescription(
        "Open Sikemux and start dictating a draft for a project's @Chief."
    )
    static let openAppWhenRun: Bool = true

    @Parameter(title: "Project")
    var project: DictateProjectEntity?

    @MainActor
    func perform() async throws -> some IntentResult {
        DictateOpening.ask(core: project?.host, project: project?.projectId)
        return .result()
    }
}
