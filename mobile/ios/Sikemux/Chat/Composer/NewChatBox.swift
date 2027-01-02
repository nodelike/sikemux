import SwiftUI

/// The composer a new chat's first message is written in, with the agent it starts and how freely that runs.
struct NewChatBox: View {
    @Environment(\.palette) private var palette
    let core: String
    let draft: NewChatDraft
    @ObservedObject var focus: ComposerFocus
    let project: ProjectInfo?
    let launcher: LauncherInfo?
    let mode: PermissionMode?
    /// The model and effort the chat starts on, by name.
    let model: String?
    let effort: String?
    /// The agent has started, so what it runs on is settled.
    let settled: Bool
    let starting: Bool
    let sendable: Bool
    let onMode: (PermissionMode) -> Void
    let onModel: () -> Void
    let onStart: () -> Void

    @State private var adding = false

    private static let idle = String(localized: "Ask about this project, / for commands, $ for skills")

    var body: some View {
        let composer = draft.composer
        VStack(spacing: 0) {
            ComposerBox(
                draft: composer, focus: focus, target: .newChat(core: core, project: project?.id),
                placeholder: Self.idle, onSend: { onStart() }, onAdd: { adding = true },
                onDictated: { draft.keep(core: core) },
                editable: !starting, canAdd: !starting, edge: PermissionChip.edge(mode, palette), promises: true
            ) {
                if let launcher {
                    PermissionChip(
                        core: core, mode: mode, provider: launcher.provider, locked: starting || settled,
                        onPick: onMode)
                    Capped(width: 260) {
                        ModelChip(provider: launcher.provider, model: model, effort: effort, action: onModel)
                            .disabled(settled)
                    }
                }
            } primary: {
                SendButton(
                    label: String(localized: "Start"), busy: starting, dim: !sendable && !starting,
                    enabled: sendable, action: onStart)
            }
        }
        .attachSheet(
            shown: $adding, room: WireLimits.maxAttachments - composer.attachments.count,
            onAttach: { draft.attach($0, at: focus.caret) }, onProblem: { draft.problem = $0 }
        )
    }
}
