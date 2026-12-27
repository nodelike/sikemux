import SwiftUI

struct SidebarSearchAgent: Identifiable {
    let core: String
    let agentId: String
    let title: String
    let name: String
    let provider: String
    let chief: Bool
    let projectName: String?
    let turn: TurnState?

    var id: String { "\(core):\(agentId)" }
}

struct SidebarSearchRecent: Identifiable, Hashable {
    let core: String
    let hostName: String
    let fullAccess: Bool
    let chatId: String
    let title: String
    let provider: String
    let projectName: String?
    let activeAt: Int

    var id: String { "\(core):\(chatId)" }
}

struct HomeSidebarSearchView: View {
    @Environment(\.palette) private var palette
    let query: String
    let projects: [SidebarProject]
    let agents: [SidebarSearchAgent]
    let recents: [SidebarSearchRecent]
    let onSelectProject: (String) -> Void
    let onOpenAgent: (String, String) -> Void
    let onDismissDrawer: () -> Void

    @State private var resumingId: String?
    @State private var resumeNote: (text: String, failed: Bool)?

    var body: some View {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        let needle = trimmed.lowercased()

        MinuteClock { now in
            ScrollView(showsIndicators: false) {
                VStack(alignment: .leading, spacing: 0) {
                    if needle.isEmpty {
                        Text("Type a project, an agent or a chat.")
                            .font(Theme.ui(13.5))
                            .foregroundStyle(palette.tertiary)
                            .padding(.horizontal, 18)
                            .padding(.top, 14)
                    } else {
                        let matchedProjects = projects.filter { $0.name.lowercased().contains(needle) }
                        let matchedAgents = agents.filter { agent in
                            agent.title.lowercased().contains(needle)
                                || agent.name.lowercased().contains(needle)
                                || "@\(agent.name)".lowercased().contains(needle)
                                || (agent.projectName?.lowercased().contains(needle) ?? false)
                        }
                        let matchedRecents = recents.filter { chat in
                            chat.title.lowercased().contains(needle)
                                || (chat.projectName?.lowercased().contains(needle) ?? false)
                        }

                        if matchedProjects.isEmpty && matchedAgents.isEmpty && matchedRecents.isEmpty {
                            Text("Nothing matches \"\(trimmed)\".")
                                .font(Theme.ui(13.5))
                                .foregroundStyle(palette.tertiary)
                                .padding(.horizontal, 18)
                                .padding(.top, 14)
                        } else {
                            if !matchedProjects.isEmpty {
                                SidebarSectionLabel("PROJECTS")
                                ForEach(matchedProjects) { project in
                                    projectHitRow(project, needle: needle)
                                }
                            }
                            if !matchedAgents.isEmpty {
                                SidebarSectionLabel("AGENTS", topPadding: matchedProjects.isEmpty ? 6 : 16)
                                ForEach(matchedAgents) { agent in
                                    agentHitRow(agent, needle: needle, now: now)
                                }
                            }
                            if !matchedRecents.isEmpty {
                                SidebarSectionLabel(
                                    "RECENT",
                                    topPadding: matchedProjects.isEmpty && matchedAgents.isEmpty ? 6 : 16)
                                ForEach(matchedRecents) { chat in
                                    recentHitRow(chat, needle: needle, now: now)
                                }
                            }
                        }

                        if let resumeNote {
                            Text(resumeNote.text)
                                .font(Theme.ui(12.5))
                                .foregroundStyle(resumeNote.failed ? palette.danger : palette.tertiary)
                                .padding(.horizontal, 18)
                                .padding(.top, 10)
                        }
                    }
                }
                .padding(.bottom, 16)
            }
            .scrollDismissesKeyboard(.interactively)
        }
    }

    private func projectHitRow(_ project: SidebarProject, needle: String) -> some View {
        Button {
            Haptics.select()
            onSelectProject(project.key)
        } label: {
            HStack(spacing: 12) {
                ProjectGlyph(org: project.org, size: 17)
                highlightedText(project.name, needle: needle, baseColor: palette.secondary, matchColor: palette.ink)
                    .font(Theme.ui(14.5, .medium))
                    .tracking(-0.15)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                SidebarProjectTrailing(project: project)
            }
            .padding(.horizontal, 10)
            .frame(height: HomeSidebarMetrics.rowHeight)
            .contentShape(Rectangle())
        }
        .buttonStyle(RowPressStyle())
        .padding(.horizontal, 8)
    }

    private func agentHitRow(_ agent: SidebarSearchAgent, needle: String, now: Date) -> some View {
        Button {
            Haptics.tap()
            onOpenAgent(agent.core, agent.agentId)
        } label: {
            HStack(spacing: 10) {
                OwnMark(
                    agentId: agent.agentId,
                    provider: agent.provider,
                    chief: agent.chief,
                    turn: agent.turn,
                    size: 20
                )
                HStack(spacing: 6) {
                    highlightedText(agent.title, needle: needle, baseColor: palette.secondary, matchColor: palette.ink)
                        .font(Theme.ui(14.5, .medium))
                        .tracking(-0.15)
                        .lineLimit(1)
                    if !agent.name.isEmpty {
                        highlightedText(
                            "@\(agent.name)", needle: needle, baseColor: palette.tertiary, matchColor: palette.ink
                        )
                        .font(Theme.ui(12.5))
                        .lineLimit(1)
                        .layoutPriority(1)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                TurnMark(turn: agent.turn, now: now)
            }
            .padding(.horizontal, 10)
            .frame(height: HomeSidebarMetrics.rowHeight)
            .contentShape(Rectangle())
        }
        .buttonStyle(RowPressStyle())
        .padding(.horizontal, 8)
    }

    private func recentHitRow(_ chat: SidebarSearchRecent, needle: String, now: Date) -> some View {
        Button {
            resume(chat)
        } label: {
            HStack(spacing: 10) {
                AgentMark(provider: chat.provider, size: 20)
                highlightedText(chat.title, needle: needle, baseColor: palette.secondary, matchColor: palette.ink)
                    .font(Theme.ui(14, .regular))
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if let projectName = chat.projectName, !projectName.isEmpty {
                    Text(projectName)
                        .font(Theme.ui(12.5))
                        .foregroundStyle(palette.tertiary)
                        .lineLimit(1)
                        .frame(maxWidth: 92, alignment: .trailing)
                }
                if resumingId == chat.id {
                    Working()
                } else {
                    Text(Format.age(Format.date(millis: chat.activeAt), now: now))
                        .font(Theme.ui(12.5))
                        .monospacedDigit()
                        .foregroundStyle(palette.tertiary)
                }
            }
            .padding(.horizontal, 10)
            .frame(height: HomeSidebarMetrics.rowHeight)
            .contentShape(Rectangle())
        }
        .buttonStyle(RowPressStyle())
        .padding(.horizontal, 8)
    }

    private func resume(_ chat: SidebarSearchRecent) {
        guard resumingId == nil else { return }
        guard chat.fullAccess else {
            Haptics.warning()
            resumeNote = (String(localized: "This phone can only watch \(chat.hostName)."), false)
            return
        }
        let live = Hub.shared.live(chat.core)
        guard live.isOpen, let connection = live.connection else {
            Haptics.failure()
            resumeNote = (String(localized: "Not connected to the host."), true)
            return
        }
        Haptics.tap()
        resumeNote = nil
        resumingId = chat.id
        Task {
            defer { resumingId = nil }
            do {
                let agentId = try await connection.resumeChat(recent: chat.chatId)
                onDismissDrawer()
                Router.shared.push(.chat(core: chat.core, agent: agentId))
            } catch {
                Haptics.failure()
                resumeNote = (problem(error), true)
            }
        }
    }

    private func highlightedText(
        _ source: String, needle: String, baseColor: Color, matchColor: Color
    ) -> Text {
        guard !needle.isEmpty, let range = source.range(of: needle, options: .caseInsensitive) else {
            return Text(source).foregroundColor(baseColor)
        }
        let prefix = String(source[..<range.lowerBound])
        let match = String(source[range])
        let suffix = String(source[range.upperBound...])
        return Text(prefix).foregroundColor(baseColor)
            + Text(match).foregroundColor(matchColor)
            + Text(suffix).foregroundColor(baseColor)
    }
}
