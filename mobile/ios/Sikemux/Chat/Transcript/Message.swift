import SwiftUI

/// What a strip under a message shows: when it was sent or its turn finished, how long that took, how fast it was
/// written, and what Copy gives.
struct Strip: Equatable {
    var at: Int?
    var took: Int?
    var rate: Double?
    var text: String

    /// The message a strip sits under: a prompt itself; an answer, which the agent splits into a message per tool
    /// call, the last of its turn, once that turn has finished.
    static func owner(_ messages: [ChatMessage], _ id: String) -> String? {
        guard var at = messages.firstIndex(where: { $0.id == id }) else { return nil }
        if messages[at].role == .user { return id }
        let start = at
        while at < messages.count, messages[at].role == .assistant {
            if at > start, messages[at].opensTurn != nil { return nil }
            if messages[at].meta != nil { return messages[at].id }
            at += 1
        }
        return nil
    }

    static func of(_ messages: [ChatMessage], _ id: String) -> Strip? {
        guard let index = messages.firstIndex(where: { $0.id == id }) else { return nil }
        let message = messages[index]
        let text = copyText(messages, index)
        if message.role == .user { return Strip(at: message.sentAt, text: text) }
        guard let meta = message.meta else { return nil }
        return Strip(at: meta.at, took: meta.took, rate: meta.rate, text: text)
    }

    /// What a reader means by "copy this message": the prose, the agent's reasoning where it showed it, and the files
    /// a turn was sent with.
    private static func messageText(_ message: ChatMessage) -> String {
        var blocks: [String] = message.parts.compactMap { part in
            switch part {
            case .text(let text): text.text.trimmingCharacters(in: .whitespacesAndNewlines)
            case .thought(let thought): thought.text.trimmingCharacters(in: .whitespacesAndNewlines)
            default: nil
            }
        }.filter { !$0.isEmpty }
        blocks += message.attachments ?? []
        return blocks.joined(separator: "\n\n")
    }

    private static func copyText(_ messages: [ChatMessage], _ index: Int) -> String {
        let message = messages[index]
        if message.role == .user { return messageText(message) }
        guard let meta = message.meta else { return "" }
        let from = messages.firstIndex { $0.id == meta.from } ?? index
        return messages[min(from, index)...index].map(messageText).filter { !$0.isEmpty }.joined(separator: "\n\n")
    }
}

/// One row of the transcript: what goes above it, then the person's message or the agent's reply.
struct TranscriptRow: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let entry: RowEntry

    var body: some View {
        let look = entry.look
        VStack(alignment: .leading, spacing: 0) {
            if let line = look.team, let id = look.teamId {
                TeamFoldLine(
                    line: line, open: look.teamOpen, all: look.teamAll, onToggle: { context.actions.toggleRun(id) },
                    onAll: { context.actions.showRunEarlier(id) })
            }
            if let fold = look.summary {
                WorkSummary(took: fold.took, calls: fold.calls, thought: fold.thought, open: look.workOpen) {
                    context.actions.toggleWork(fold.id)
                }
            }
            if !look.hidden { TranscriptMessage(message: entry.message, look: look) }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

struct TranscriptMessage: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    @Environment(\.crew) private var crew
    let message: ChatMessage
    var look = RowLook()

    var body: some View {
        if let letters = message.letters, !letters.isEmpty {
            Letters(
                message: message, letters: letters, strip: look.strip, followsTeamLetter: look.followsTeamLetter
            )
            .environment(\.crew, crew?.naming(message.named ?? []))
            .contentShape(Rectangle())
            .onTapGesture { tap() }
        } else if message.role == .user {
            UserMessage(message: message, look: look, tap: tap)
        } else {
            VStack(alignment: .leading, spacing: 0) {
                Parts(
                    id: message.id, parts: shownParts, apart: apart, live: look.live,
                    restored: context.leftOut[message.id]
                )
                .environment(\.whyChips, WhyLink.chips(message.chips ?? [], here: context.agentId))
                .environment(\.crew, crew?.naming(message.named ?? []))
                if !look.live { LeftOutLine(message: message) }
                if let strip = look.strip { StripView(strip: strip, mine: false) }
            }
            .contentShape(Rectangle())
            .onTapGesture { tap() }
            .accessibilityHint("Tap for copy and how long it took")
        }
    }

    private var shownParts: [ChatPart] {
        guard let kept = look.kept else { return message.parts }
        return message.parts.enumerated().filter { kept.contains($0.offset) }.map(\.element)
    }

    /// The parts a closed turn's reply draws apart from its calls, as the messages it sent are.
    private var apart: Set<String> {
        guard message.team == nil, let fold = message.fold else { return [] }
        return Set(message.parts.enumerated().filter { fold.shown.contains($0.offset) }.map(\.element.id))
    }

    private func tap() {
        Haptics.select()
        context.actions.tap(message)
    }
}

private struct UserMessage: View {
    @Environment(\.palette) private var palette
    @Environment(\.crew) private var crew
    @Environment(\.displayScale) private var scale
    @Environment(TranscriptContext.self) private var context
    @State private var thumbs: [String: UIImage] = [:]
    let message: ChatMessage
    let look: RowLook
    let tap: () -> Void

    var body: some View {
        let failed = look.unsent?.state == .failed
        let typed = message.parts.compactMap { part -> ChatPart.Text? in
            if case .text(let text) = part { return text }
            return nil
        }
        let text = typed.map(\.text).joined(separator: "\n\n")
        let spans = message.spans ?? []
        let imagePaths = spans.compactMap { span -> String? in
            guard span.chip?.kind == .image, let path = span.chip?.carried, !path.isEmpty else { return nil }
            return path
        }
        let context = (message.context ?? []).filter { item in !spans.contains { $0.chip?.carried == item.uri } }
        let attachments = message.attachments ?? []
        VStack(alignment: .trailing, spacing: 0) {
            if !attachments.isEmpty { SentAttachments(paths: attachments) }
            if !context.isEmpty { ContextChips(items: context) }
            if look.editing {
                MessageEditor(rowId: message.id, text: text)
            } else if !text.isEmpty || (attachments.isEmpty && context.isEmpty) {
                FileGlyph.text(words(text: text, spans: spans, typed: typed), ink: palette.inkDim, scale: scale)
                    .sentWords(palette)
                    .pillRenderer(palette: palette)
                    .textSelection(.enabled)
                    .mineBubble(palette, failed: failed)
                    .opacity(look.unsent?.state == .sending ? 0.7 : 1)
                    .fixedSize(horizontal: false, vertical: true)
                    .sentWidth()
                    .onTapGesture { tap() }
                    .accessibilityHint("Tap for copy and the time it was sent")
            }
            if failed {
                Button {
                    self.context.actions.retry(message.id)
                } label: {
                    HStack(spacing: 5) {
                        IconView(icon: Icons.warning, size: 12).foregroundStyle(palette.danger)
                        Text("Not sent").foregroundStyle(palette.danger)
                        Text("·").foregroundStyle(palette.inkFaint)
                        Text("Retry").foregroundStyle(palette.ink)
                    }
                    .font(Theme.ui(12, .medium))
                    .padding(.top, 5)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(
                    look.unsent?.problem.map { String(localized: "Not sent: \($0). Retry") }
                        ?? String(localized: "Not sent. Retry"))
            } else if look.unsent?.state == .sending {
                Text("Sending…").font(Theme.ui(11)).foregroundStyle(palette.inkFaint).padding(.top, 4)
            } else if let strip = look.strip, !look.editing {
                StripView(
                    strip: strip, mine: true, onEdit: look.editable ? { self.context.actions.edit(message) } : nil)
            } else if !look.followedByOwn, !look.editing, let sentAt = message.sentAt {
                Text(ChatWords.clock(sentAt)).font(Theme.ui(11)).monospacedDigit().foregroundStyle(palette.inkFaint)
                    .frame(height: 24)
            }
        }
        .frame(maxWidth: .infinity, alignment: .trailing)
        .padding(.top, look.followsOwn ? 4 : 20)
        .padding(.bottom, look.followedByOwn ? 0 : 10)
        .task(id: imagePaths) {
            guard let core = self.context.core else { return }
            for path in imagePaths where thumbs[path] == nil {
                guard let file = await HostFiles.shared.read(core: core, path: path) else { continue }
                if let image = await Task.detached(operation: { UIImage.thumbnail(of: file, pixels: 96) }).value {
                    thumbs[path] = image
                }
            }
        }
    }

    @MainActor
    private func words(text: String, spans: [SentSpan], typed: [ChatPart.Text]) -> AttributedString {
        if let finding = context.finding { return finding.marked(typed, palette: palette) }
        guard !spans.isEmpty else { return AttributedString(text) }
        var out = AttributedString()
        for span in spans {
            guard let chip = span.chip, chip.kind != .other else {
                out += AttributedString(span.text)
                continue
            }
            let (key, title) = PillWords.words(kind: chip.kind, label: chip.label)
            let mark: AttributedString
            var link: URL?
            switch chip.kind {
            case .image:
                if let path = chip.carried, let thumb = thumbs[path] {
                    mark = FileGlyph.thumbnail(key: "sent:\(path)", image: thumb, size: 14)
                } else {
                    mark = FileGlyph.mark(icon: "IconImage", size: 12, tint: palette.tertiary)
                }
                if let path = chip.carried { link = TranscriptLink.file(path) }
            case .agent:
                let agentId = PillWords.agentId(from: chip.carried)
                if let known = crew?.agent(agentId) {
                    mark = FileGlyph.agent(known, accent: palette.accent, size: 13)
                } else {
                    mark = FileGlyph.mark(icon: "IconAgent", size: 12, tint: palette.tertiary)
                }
                if let agentId { link = AgentChip.url(agentId: agentId) }
            default:
                mark = FileGlyph.mark(icon: PillWords.icon(for: chip.kind), size: 12, tint: palette.tertiary)
            }
            var run = AttributedString("\u{2009}") + mark + AttributedString("\u{2009}\(key)")
            run.font = Theme.ui(12.5, .medium)
            run.foregroundColor = palette.ink
            if let title {
                var secondary = AttributedString(" \(title)")
                secondary.font = Theme.ui(12.5)
                secondary.foregroundColor = palette.secondary
                run += secondary
            }
            run += AttributedString("\u{2009}")
            run.backgroundColor = palette.active
            if let link { run.link = link }
            out += PillSpan.wrap(run)
        }
        return out
    }
}

/// What the Mac shows under a message on hover: Copy, Edit on a message that can be written again, when it was sent
/// or finished and how long it took, and how fast it was written.
private struct StripView: View {
    @Environment(\.palette) private var palette
    let strip: Strip
    let mine: Bool
    var onEdit: (() -> Void)?

    var body: some View {
        HStack(spacing: 8) {
            if mine { Spacer(minLength: 0) }
            CopyButton(
                value: strip.text, label: mine ? String(localized: "message") : String(localized: "reply"), size: 15
            )
            .frame(width: 24, height: 24)
            if let onEdit {
                Button(action: onEdit) {
                    IconView(icon: Icons.pencil, size: 15).foregroundStyle(palette.inkFaint).frame(
                        width: 24, height: 24)
                }
                .buttonStyle(ActiveFill(radius: 7))
                .accessibilityLabel("Edit message")
            }
            if let at = strip.at {
                Text(
                    strip.took.map {
                        String(localized: "\(ChatWords.sent(at)) · took \(ChatWords.duration(ms: Double($0)))")
                    }
                        ?? ChatWords.sent(at)
                )
                .font(Theme.ui(11))
                .monospacedDigit()
                .foregroundStyle(palette.inkDim)
            }
            if let rate = strip.rate {
                Spacer(minLength: 0)
                Text(ChatWords.rate(rate)).font(Theme.mono(11)).italic().foregroundStyle(palette.inkDim)
            }
        }
        .frame(height: 24)
        .padding(.top, 6)
    }
}

/// A message made of messages from other agents and answers.
private struct Letters: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let message: ChatMessage
    let letters: [AgentLetter]
    let strip: Strip?
    let followsTeamLetter: Bool

    var body: some View {
        let grouped = Self.annotatedGroups(letters, followsTeamLetter: followsTeamLetter)
        VStack(alignment: .leading, spacing: 8) {
            ForEach(grouped, id: \.group.at) { item in
                switch item.group.kind {
                case .answers(let answers):
                    let first = answers[0]
                    AnsweredQuestions(
                        agentId: first.agentId ?? "", cli: first.cli,
                        asker: first.agentId == context.agentId ? nil : first.name,
                        answers: answers.enumerated().map { offset, letter in
                            Answered(
                                id: "\(message.id)/letter/\(item.group.at + offset)/question",
                                question: letter.question ?? "", questionTree: letter.questionTree,
                                answer: letter.text,
                                files: letter.attachments ?? [])
                        })
                case .letter(let letter):
                    if let trigger = letter.trigger {
                        FiredTrigger(
                            id: "\(message.id)/letter/\(item.group.at)",
                            fired: trigger,
                            tree: letter.tree,
                            at: message.sentAt)
                    } else {
                        From(at: message.sentAt, separated: item.separated) {
                            SenderPill(agentId: letter.agentId, provider: letter.cli, name: letter.name, size: 12.5)
                        } content: {
                            LongText(
                                id: "\(message.id)/letter/\(item.group.at)", text: letter.text, md: letter.tree,
                                live: false, style: ProseStyle(size: 14, lineHeight: 22, color: palette.ink))
                        }
                    }
                }
            }
            if let strip {
                StripView(
                    strip: Strip(
                        at: strip.at, took: strip.took, rate: strip.rate,
                        text: letters.map(\.text).joined(separator: "\n\n")), mine: false)
            }
        }
        .padding(.top, followsTeamLetter ? 6 : 10)
        .padding(.bottom, 6)
    }

    private struct AnnotatedGroup {
        let group: LetterGroup
        let separated: Bool
    }

    private static func annotatedGroups(_ letters: [AgentLetter], followsTeamLetter: Bool) -> [AnnotatedGroup] {
        var prevWasMessage = followsTeamLetter
        return LetterGroup.of(letters).map { group in
            switch group.kind {
            case .answers:
                prevWasMessage = false
                return AnnotatedGroup(group: group, separated: false)
            case .letter(let letter) where letter.trigger != nil:
                prevWasMessage = false
                return AnnotatedGroup(group: group, separated: false)
            case .letter:
                let separated = prevWasMessage
                prevWasMessage = true
                return AnnotatedGroup(group: group, separated: separated)
            }
        }
    }
}

/// A message's letters, with each run of answers to one agent's questions together as one thread.
private struct LetterGroup {
    enum Kind {
        case answers([AgentLetter])
        case letter(AgentLetter)
    }

    let at: Int
    var kind: Kind

    static func of(_ letters: [AgentLetter]) -> [LetterGroup] {
        var groups: [LetterGroup] = []
        for (at, letter) in letters.enumerated() {
            if letter.kind != .answer {
                groups.append(LetterGroup(at: at, kind: .letter(letter)))
            } else if case .answers(var answers) = groups.last?.kind, answers[0].agentId == letter.agentId {
                answers.append(letter)
                groups[groups.count - 1].kind = .answers(answers)
            } else {
                groups.append(LetterGroup(at: at, kind: .answers([letter])))
            }
        }
        return groups
    }
}

/// The parts of an agent's reply, calls gathered into runs.
struct Parts: View {
    let id: String
    let parts: [ChatPart]
    var apart: Set<String> = []
    let live: Bool
    /// Text parts' trees with what was left out of them back in place, by part, while the reader shows it.
    var restored: [String: PartTree]? = nil

    var body: some View {
        let groups = PartGroup.of(parts, apart: apart).filter { group in
            guard case .part(let part) = group else { return true }
            return part.hasVisibleContent(restored: restored)
        }
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(groups.enumerated()), id: \.element.id) { index, group in
                let last = live && index == groups.count - 1
                switch group {
                case .tools(let first, let tools): ToolGroup(id: "\(id)/\(first)", parts: tools, live: last)
                case .pages(_, let pages): PageCard(pages: pages)
                case .deliverables(let partId, let set): DeliverableCard(partId: partId, set: set)
                case .part(let part):
                    PartView(part: part, last: last, restored: restored)
                        .padding(.top, index > 0 && part.isText ? 10 : 0)
                }
            }
        }
    }
}

extension ChatPart {
    fileprivate var isText: Bool {
        guard case .text(let text) = self else { return false }
        return !text.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    fileprivate func hasVisibleContent(restored: [String: PartTree]?) -> Bool {
        guard case .text(let text) = self else { return true }
        if let tree = restored?[text.id] ?? text.md {
            return !tree.blocks.isEmpty
        }
        return !text.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }
}

private struct PartView: View {
    @Environment(\.palette) private var palette
    let part: ChatPart
    let last: Bool
    let restored: [String: PartTree]?

    var body: some View {
        switch part {
        case .text(let text):
            if part.hasVisibleContent(restored: restored) {
                LongText(
                    id: text.id, text: text.text, md: restored?[text.id] ?? text.md, live: last,
                    style: .reply(palette))
            }
        case .thought(let thought):
            let words = thought.text.trimmingCharacters(in: .whitespacesAndNewlines)
            if !words.isEmpty {
                LongText(id: thought.id, text: words, md: thought.md, live: last, style: .thought(palette))
                    .padding(.vertical, 6)
            }
        case .subagent(let subagent):
            SubagentRow(subagent: subagent.subagent)
        case .notice(let notice):
            TaskNoticeOrCard(id: notice.id, notice: notice.notice)
        case .tasks(let tasks):
            EndedTasksLine(tasks: tasks.tasks)
        case .content(let content):
            ContentView(block: content.content)
        case .agentNotice(let notice):
            AgentNoticeLine(notice: notice.notice)
        case .account(let account):
            AccountLine(move: account.move)
        case .contextHandoff(let handoff):
            ContextHandoffLine(handoff: handoff.handoff)
        case .rotation:
            EmptyView()
        case .tool(let tool):
            if let gif = tool.gif {
                GifView(gif: gif)
            } else if let sent = tool.sent {
                SentLine(id: tool.id, row: tool.tool.row, sent: sent)
            }
        case .unknown:
            EmptyView()
        }
    }
}

/// A message too long to draw at once shows its start and the rest on a tap, unless the person watched it stream in.
struct LongText: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let id: String
    let text: String
    let md: PartTree?
    let live: Bool
    let style: ProseStyle

    private static let limit = 20_000

    var body: some View {
        let blocks = md?.blocks ?? plainBlocks(text)
        let found = context.finding?.marks(id)
        let watched = context.folds.watched(id, live: live)
        let whole = context.folds.isOpen("whole/\(id)", false)
        let cut = whole || found != nil || watched ? nil : Self.cut(blocks)
        let plain = Array(blocks.map { visibleText($0) }.joined().utf16)
        VStack(alignment: .leading, spacing: 0) {
            if live && cut == nil && found == nil {
                let newest = context.reveal.newest(id, text: plain, live: live)
                TimelineView(.explicit([newest.until])) { timeline in
                    MarkdownView(
                        blocks: blocks, style: style, fading: timeline.date < newest.until ? newest.fading : [])
                }
            } else {
                MarkdownView(blocks: cut?.blocks ?? blocks, style: style, marks: found)
            }
            if let cut {
                Button {
                    context.folds.set("whole/\(id)", true)
                } label: {
                    Text("Show the rest · \(Int((Double(cut.hidden) / 1000).rounded()))k more characters")
                        .font(Theme.ui(12.5, .medium))
                        .foregroundStyle(palette.tertiary)
                }
                .buttonStyle(.plain)
                .padding(.top, 6)
                .padding(.bottom, 4)
            }
        }
    }

    /// A long answer's first whole blocks, or the start of its first block when that alone is too long.
    static func cut(_ blocks: [MdElement]) -> (blocks: [MdElement], hidden: Int)? {
        let lengths = blocks.map { visibleText($0).count }
        let total = lengths.reduce(0, +)
        guard total > limit else { return nil }
        var kept = 0
        var count = 0
        while count < blocks.count, kept + lengths[count] <= limit {
            kept += lengths[count]
            count += 1
        }
        let head = count > 0 ? Array(blocks.prefix(count)) : [cutBlock(blocks[0], limit)]
        let hidden = total - (count > 0 ? kept : limit)
        return hidden < limit / 10 ? nil : (head, hidden)
    }

    private static func cutBlock(_ block: MdElement, _ chars: Int) -> MdElement {
        switch block {
        case .pre(var pre):
            pre.v = String(pre.v.prefix(chars))
            return .pre(pre)
        default:
            return .p(.init(c: [.text(String(visibleText(block).prefix(chars)))]))
        }
    }
}

/// A finished answer's work, folded above the reply it closed with, as on the Mac.
struct WorkSummary: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let took: Int?
    let calls: Int
    let thought: Bool
    let open: Bool
    let onToggle: () -> Void

    var body: some View {
        let ink = palette.ink.mixed(with: palette.inkDim, 0.6)
        let worked = ChatWords.worked(took, thought: thought)
        VStack(alignment: .leading, spacing: 0) {
            Button {
                Haptics.select()
                onToggle()
            } label: {
                HStack(spacing: 8) {
                    OwnMark(agentId: context.agentId, provider: context.provider, chief: context.chief, size: 17)
                    Text(worked)
                    if calls > 0 {
                        Text("·").padding(.horizontal, -2)
                        Text(ChatWords.calls(calls))
                    }
                    IconView(icon: Icons.chevron, size: 10).opacity(0.7).rotationEffect(.degrees(open ? 90 : 0))
                }
                .font(Theme.ui(12.5))
                .foregroundStyle(ink)
                .frame(height: 24)
                .padding(.horizontal, 6)
                .contentShape(Rectangle())
            }
            .buttonStyle(ActiveFill(radius: 6))
            .padding(.leading, -6)
            .accessibilityLabel(calls > 0 ? "\(worked), \(ChatWords.calls(calls))" : worked)
            .accessibilityValue(open ? "expanded" : "collapsed")
            Rectangle().fill(palette.ink.opacity(0.14)).frame(height: 1).padding(.top, 4)
        }
        .padding(.top, 8)
        .padding(.bottom, 4)
    }
}

/// A message an agent sent others at the end of its turn, as on the Mac: one line a tap opens onto what it said.
private struct SentLine: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let id: String
    let row: ToolRow
    let sent: PartTree

    var body: some View {
        let open = context.folds.isOpen("sent/\(id)", false)
        VStack(alignment: .leading, spacing: 0) {
            Button {
                Haptics.select()
                withAnimation(.easeOut(duration: 0.16)) {
                    context.folds.set("sent/\(id)", !open)
                }
            } label: {
                HStack(spacing: 6) {
                    FoldChevron(open: open)
                    Text("Sent to").font(Theme.ui(12.5, .semibold)).foregroundStyle(palette.ink).fixedSize()
                    if let agents = row.agents, !agents.isEmpty {
                        AgentPills(row: row, agents: agents)
                    } else {
                        Text(row.target).font(Theme.ui(12.5)).foregroundStyle(palette.ink).lineLimit(1)
                    }
                    Text(row.detail ?? "").font(Theme.ui(12.5)).foregroundStyle(palette.inkDim).lineLimit(1)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .layoutPriority(-1)
                }
                .frame(height: 28)
                .padding(.horizontal, 6)
                .contentShape(Rectangle())
            }
            .buttonStyle(ActiveFill(radius: 6))
            .padding(.horizontal, -6)
            .accessibilityLabel(
                String(localized: "Sent to \(row.target)") + (row.detail.map { ". \($0)" } ?? "")
            )
            .accessibilityValue(open ? "expanded" : "collapsed")
            if open {
                LetterFrame {
                    LongText(
                        id: id, text: "", md: sent, live: false,
                        style: ProseStyle(size: 14, lineHeight: 22, color: palette.ink)
                    )
                }
                .padding(.top, 6)
            }
        }
        .padding(.top, 6)
        .padding(.bottom, 2)
    }
}

private struct FoldChevron: View {
    @Environment(\.palette) private var palette
    let open: Bool

    var body: some View {
        IconView(icon: Icons.chevron, size: 10)
            .foregroundStyle(palette.ink.mixed(with: palette.inkDim, 0.6))
            .opacity(0.7)
            .rotationEffect(.degrees(open ? 90 : 0))
    }
}

/// The one line a run of messages between agents folds to, as on the Mac: a tap opens it where it is.
struct TeamFoldLine: View {
    @Environment(\.palette) private var palette
    @Environment(\.crew) private var crew
    let line: TeamLine
    let open: Bool
    let all: Bool
    let onToggle: () -> Void
    let onAll: () -> Void

    var body: some View {
        let latest = line.latest
        let latestId = latest?.agentId.flatMap { $0.isEmpty ? nil : $0 }
        let alone = latestId != nil && line.agents.count == 1 && line.more == 0
        let said: String =
            if let latest {
                latestId != nil ? latest.text : "@\(latest.name): \(latest.text)"
            } else {
                ""
            }
        let spoken = latest.map { "@\($0.name): \($0.text)" } ?? ""
        let count = line.messages == 1 ? String(localized: "1 message") : String(localized: "\(line.messages) messages")
        VStack(alignment: .leading, spacing: 0) {
            Button {
                Haptics.select()
                onToggle()
            } label: {
                HStack(spacing: 6) {
                    FoldChevron(open: open)
                    if !alone, !line.agents.isEmpty || line.more > 0 {
                        HStack(spacing: 2) {
                            ForEach(Array(line.agents.enumerated()), id: \.offset) { _, agent in
                                let known = crew?.agent(agent.agentId)
                                AgentFaceView(
                                    agentId: agent.agentId, provider: agent.cli, chief: known?.chief == true, size: 15)
                            }
                            if line.more > 0 {
                                Text("+\(line.more)").font(Theme.ui(11)).foregroundStyle(palette.inkDim).padding(
                                    .leading, 2)
                            }
                        }
                    }
                    Text(count).font(Theme.ui(12.5, .semibold)).foregroundStyle(palette.ink).fixedSize()
                    if let latest, let latestId {
                        let cli = line.agents.first { $0.agentId == latestId }?.cli ?? ""
                        SenderPill(agentId: latestId, provider: cli, name: latest.name, size: 12)
                    }
                    Text(said).font(Theme.ui(12.5)).foregroundStyle(palette.inkDim)
                        .lineLimit(1)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if let took = line.took {
                        Text(Self.took(took)).font(Theme.ui(12)).monospacedDigit().foregroundStyle(palette.inkDim)
                    }
                }
                .frame(height: 28)
                .padding(.horizontal, 6)
                .contentShape(Rectangle())
            }
            .buttonStyle(ActiveFill(radius: 6))
            .padding(.horizontal, -6)
            .accessibilityLabel("\(count). \(spoken)")
            .accessibilityValue(open ? "expanded" : "collapsed")
            if open, !all, line.earlier > 0 {
                Button(action: onAll) {
                    Text("Show \(line.earlier) earlier").font(Theme.ui(12)).foregroundStyle(palette.inkDim)
                        .padding(.horizontal, 6).frame(height: 24)
                }
                .buttonStyle(ActiveFill(radius: 6))
                .padding(.top, 4)
                .padding(.leading, 12)
            }
        }
        .padding(.top, 6)
        .padding(.bottom, 2)
    }

    /// How long a run lasted, to the minute once it passes one: `41m`, `2h 6m`.
    static func took(_ ms: Int) -> String {
        if ms < 60_000 { return ChatWords.duration(ms: Double(ms)) }
        let minutes = Int((Double(ms) / 60_000).rounded())
        return minutes < 60 ? String(localized: "\(minutes)m") : String(localized: "\(minutes / 60)h \(minutes % 60)m")
    }
}
