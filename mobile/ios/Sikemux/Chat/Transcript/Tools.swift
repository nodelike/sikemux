import SwiftUI

typealias ToolPart = ChatPart.Tool

/// What a message draws, in order: a call is a row of its own, and pages the agent showed one after another share a card.
/// A page, a GIF or a message in `apart` draws in its call's place and is part of the reply.
enum PartGroup: Identifiable {
    case call(ToolPart)
    case pages(String, [PageRef])
    case deliverables(String, DeliverableSet)
    case part(ChatPart)

    var id: String {
        switch self {
        case .call(let part): part.id
        case .pages(let id, _), .deliverables(let id, _): id
        case .part(let part): part.id
        }
    }

    /// Whether it is a line of the work's trace: a thought, a call, a subagent, or anything folded among them.
    func traced(beside: Set<String>) -> Bool {
        switch self {
        case .call, .part(.thought), .part(.subagent): true
        case .part(let part): beside.contains(part.id)
        case .pages, .deliverables: false
        }
    }

    static func of(_ parts: [ChatPart], apart: Set<String>) -> [PartGroup] {
        var groups: [PartGroup] = []
        for part in parts {
            if case .tool(let tool) = part, let page = tool.page {
                if case .pages(let id, let pages) = groups.last {
                    groups[groups.count - 1] = .pages(id, pages + [page])
                } else {
                    groups.append(.pages(tool.id, [page]))
                }
            } else if case .tool(let tool) = part, let set = tool.deliverables, !set.items.isEmpty {
                groups.append(.deliverables(tool.id, set))
            } else if case .tool(let tool) = part, tool.gif == nil, tool.sent == nil || !apart.contains(tool.id) {
                groups.append(.call(tool))
            } else {
                groups.append(.part(part))
            }
        }
        return groups
    }
}

private let toolIcons: [String: String] = [
    "activity": "IconActivity", "agent": "IconAgent", "agents": "IconAgents", "aws": "IconAws",
    "bell": "IconBell", "bitbucket": "IconBitbucket", "board": "IconBoard", "bolt": "IconBolt", "book": "IconBook",
    "briefcase": "IconBriefcase",
    "camera": "IconCamera", "check": "IconCheck", "click": "IconClick", "clock": "IconClock", "close": "IconClose",
    "code": "IconCode", "command": "IconCommand", "commit": "IconCommit", "cube": "IconCube",
    "dashboard": "IconDashboard", "download": "IconDownload", "eye": "IconEye", "file": "IconFile",
    "file-plus": "IconFilePlus", "flask": "IconFlask", "folder": "IconFolder",
    "forgejo": "IconForgejo", "git": "IconGit", "gitea": "IconGitea", "github": "IconGithub",
    "gitlab": "IconGitlab", "globe": "IconGlobe", "highlighter": "IconHighlighter",
    "home-button": "IconHomeButton", "hourglass": "IconHourglass", "image": "IconImage", "issue": "IconIssue",
    "jira": "IconJira", "keyboard": "IconKeyboard", "linear": "IconLinear", "link": "IconLink",
    "log-lines": "IconLogLines", "logo": "Logo", "message": "IconMessage", "mouse": "IconMouse", "move": "IconMove",
    "network": "IconNetwork", "panel": "IconPanel", "pencil": "IconPencil", "phone": "IconPhone",
    "pinch": "IconPinch", "plug": "IconPlug", "pointer": "IconPointer", "presentation": "IconPresentation",
    "pull-request": "IconPullRequest", "push": "IconPush", "puzzle": "IconPuzzle",
    "record": "IconRecord", "refresh": "IconRefresh", "resize": "IconResize",
    "rocket": "IconRocket", "rotate": "IconRotate", "run": "IconRun", "rundeck": "IconRundeck",
    "search": "IconSearch", "server": "IconServer", "share": "IconShare", "slack": "IconSlack",
    "square-plus": "IconSquarePlus", "status": "IconStatus", "steps": "IconSteps", "stop": "IconStop",
    "swipe": "IconSwipe", "tabs": "IconTabs", "tap": "IconTap", "terminal": "IconTerminal", "text": "IconText",
    "timer": "IconTimer", "touch-path": "IconTouchPath", "trash": "IconTrash", "unlink": "IconUnlink",
    "upload": "IconUpload", "user": "IconUser", "vercel": "IconVercel", "warning": "IconWarning",
    "waterfall": "IconWaterfall", "window": "IconWindow", "workflow": "IconWorkflow", "wrench": "IconWrench",
]

private let actionIcons: [ToolAction: String] = [
    .mcp: "plug", .read: "file", .search: "search", .edit: "pencil", .move: "move", .delete: "trash",
    .execute: "command", .fetch: "globe",
]

/// The marks of the plugins whose tools the phone's icon set already draws; the rest keep the call's own icon.
private let pluginMarks: [String: String] = ["sikemux.aws": "IconAws", "sikemux.rundeck": "IconRundeck"]

/// The icon and colour of a call, as the Mac's tool rows draw them.
func toolLook(_ tool: ToolCall, _ palette: Palette) -> (IconDef, Color) {
    let failed = tool.status == .failed
    let name = failed ? "warning" : tool.row.icon ?? actionIcons[tool.row.action] ?? "agent"
    let plugin = failed ? nil : tool.row.plugin.flatMap { pluginMarks[$0] }
    let icon = Icons.named(plugin ?? toolIcons[name] ?? "IconAgent") ?? Icons.agentLine
    if failed { return (icon, palette.danger) }
    let color: Color =
        switch tool.row.action {
        case .read, .search, .fetch: palette.toolRead
        case .edit, .move: palette.toolEdit
        case .delete: palette.toolDelete
        case .execute: palette.toolRun
        case .mcp: palette.toolMcp
        default: palette.inkDim
        }
    return (icon, color)
}

/// Counts up in whole seconds, so the tick redraws this label and nothing around it.
struct LiveSeconds: View {
    let since: Date
    let font: Font
    let color: Color

    var body: some View {
        TimelineView(.periodic(from: since, by: 1)) { context in
            Text(ChatWords.elapsed(seconds: max(0, Int(context.date.timeIntervalSince(since)))))
                .font(font)
                .foregroundStyle(color)
                .monospacedDigit()
        }
    }
}

extension ToolPart {
    var startDate: Date? { startedAt.map { Format.date(millis: $0) } }
}

/// What a call was about, on one line as wide as its row leaves it: the agents it reached, or its target with a path
/// or an address that opens, then what else it said.
struct ToolAbout: View {
    @Environment(\.palette) private var palette
    @Environment(\.displayScale) private var scale
    let tool: ToolCall

    var body: some View {
        if let agents = tool.row.agents, !agents.isEmpty {
            AgentTargets(row: tool.row, agents: agents, running: tool.running)
                .frame(maxWidth: .infinity, alignment: .leading)
                .clipped()
        } else if tool.running {
            Shimmer(
                text: tool.row.target + (tool.row.detail.map { " \($0)" } ?? ""), font: Theme.mono(11.5),
                color: palette.inkDim
            )
            .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            target
                .font(Theme.mono(11.5))
                .lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var target: Text {
        let target = tool.row.target
        var words = AttributedString(target)
        words.foregroundColor = palette.ink
        if let path = tool.row.path {
            words = FileGlyph.mark(size: 11) + AttributedString(" ") + words
            words.foregroundColor = palette.ink
            words.link = TranscriptLink.file(path)
        } else if let range = target.range(of: #"https?://[^\s<>"'`]+"#, options: .regularExpression) {
            var raw = String(target[range])
            while let last = raw.last, ".,;:!?)]".contains(last) { raw.removeLast() }
            if let url = TranscriptLink.openable(raw), let found = words.range(of: raw) {
                words[found].link = url
                words[found].foregroundColor = palette.accent
            }
        }
        var text = FileGlyph.text(words, ink: palette.inkDim, scale: scale)
        if let detail = tool.row.detail { text = Text("\(text)\(Text(" \(detail)").foregroundStyle(palette.inkDim))") }
        return text
    }
}

/// The agents a call reached, each as its pill.
struct AgentPills: View {
    @Environment(\.crew) private var crew
    @Environment(TranscriptContext.self) private var context
    let row: ToolRow
    let agents: [String]

    var body: some View {
        let names = row.target.components(separatedBy: ", ").map { name in name.drop(while: { $0 == "@" }) }
        HStack(spacing: 4) {
            ForEach(Array(agents.enumerated()), id: \.offset) { at, id in
                let bare = at < names.count ? String(names[at]) : ""
                AgentPill(
                    agent: crew?.agent(id)
                        ?? Crew.Named(
                            id: id, written: "@\(bare)", chief: bare == "Chief",
                            provider: context.provider, face: nil, project: nil),
                    size: 11
                )
                .fixedSize()
            }
        }
    }
}

/// The agents a call reached, then what it said of them: for an agent it started, the task in full ink and the model it
/// runs on.
private struct AgentTargets: View {
    @Environment(\.palette) private var palette
    let row: ToolRow
    let agents: [String]
    let running: Bool

    var body: some View {
        let started = row.intent == .start
        let font = started ? Theme.ui(12.5) : Theme.mono(11.5)
        HStack(spacing: 4) {
            AgentPills(row: row, agents: agents)
            if let detail = row.detail {
                Group {
                    if started && running {
                        Shimmer(text: detail, font: font, color: palette.inkDim)
                    } else {
                        Text(detail).font(font).foregroundStyle(started ? palette.ink : palette.inkDim).lineLimit(1)
                    }
                }
                .padding(.leading, 4)
                .layoutPriority(-1)
            }
            if started, let model = row.model {
                Text(verbatim: "· \(modelName(model))").font(font).foregroundStyle(palette.inkDim).lineLimit(1)
                    .fixedSize()
            }
        }
    }
}

/// `claude-opus-5-5` reads as Opus 5.5 and `gpt-5.6-sol` as GPT-5.6 Sol, as the Mac names them; anything else keeps its
/// id.
func modelName(_ model: String) -> String {
    let bare = String((model.split(separator: "/").last.map { String($0) } ?? model).split(separator: "[").first ?? "")
    let capital = { (word: Substring) -> String in word.prefix(1).uppercased() + word.dropFirst() }
    let digits = { (part: Substring) -> Bool in
        !part.isEmpty && part.allSatisfy { $0.isASCII && $0.isNumber }
    }
    if bare.hasPrefix("claude-") {
        var parts = bare.dropFirst("claude-".count).split(separator: "-", omittingEmptySubsequences: false)
        if let last = parts.last, last.count == 8, digits(last) { parts.removeLast() }
        let family = parts.first ?? ""
        if !family.isEmpty, family.allSatisfy({ $0.isASCII && $0.isLowercase }), parts.count >= 2, digits(parts[1]) {
            if parts.count == 2 { return "\(capital(family)) \(parts[1])" }
            if parts.count == 3, digits(parts[2]), parts[2].count <= 2 {
                return "\(capital(family)) \(parts[1]).\(parts[2])"
            }
        }
    }
    if bare.hasPrefix("gpt-") {
        let rest = bare.dropFirst("gpt-".count)
        let cut = rest.firstIndex(of: "-")
        let version = cut.map { rest[..<$0] } ?? rest
        let variant = cut.map { rest[rest.index(after: $0)...].split(separator: "-").map(capital) } ?? []
        if !version.isEmpty, version.allSatisfy({ $0.isASCII && ($0.isNumber || $0 == ".") }) {
            return variant.isEmpty ? "GPT-\(version)" : "GPT-\(version) \(variant.joined(separator: " "))"
        }
    }
    return bare
}
