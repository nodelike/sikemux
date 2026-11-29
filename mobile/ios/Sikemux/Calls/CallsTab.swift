import SwiftUI

/// Open calls a host puts to the person, in the project in view or in every project: each its question with the
/// project and how long it has waited. Tapping opens the call to answer it.
struct CallsTab: View {
    @Environment(\.palette) private var palette
    let core: String
    let view: DeviceView
    let scope: ProjectInfo?

    var body: some View {
        let open = HostCalls.of(core).open(in: scope)
        TimelineView(.periodic(from: .now, by: 60)) { _ in
            VStack(alignment: .leading, spacing: 0) {
                if open.isEmpty {
                    EmptyState(icon: Icons.message, text: CallWords.noCalls)
                } else {
                    Rows {
                        ForEach(open, id: \.id) { call in
                            Row(
                                title: CallWords.headline(call),
                                onPress: { Router.shared.push(.call(core: core, call: call.id)) },
                                mark: {
                                    AskerMark(
                                        agentId: call.asker.agentId, provider: call.asker.cli,
                                        chief: call.asker.chief == true, asking: true)
                                },
                                end: {
                                    HStack(spacing: 8) {
                                        HStack(spacing: 4) {
                                            IconView(icon: Icons.folder, size: 11).foregroundStyle(palette.live)
                                            Text(projectName(call)).foregroundStyle(palette.tertiary).lineLimit(1)
                                        }
                                        Text(Format.age(Format.date(millis: call.raisedAt)))
                                            .monospacedDigit()
                                            .foregroundStyle(palette.warn)
                                    }
                                    .font(Theme.ui(12.5))
                                    .fixedSize()
                                }
                            )
                        }
                    }
                    .padding(.top, 10)
                }
            }
        }
    }

    private func projectName(_ call: PersonCall) -> String {
        view.workspace.projects.first { $0.path == call.project }?.name ?? folderName(call.project)
    }
}
