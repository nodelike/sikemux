import SwiftUI

/// A decision's quiet line in a chat: what became of it with its one action, the decision quoted, then why. The decided
/// line and the Overruled line it turns into share it.
private struct DecisionLineLayout: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    let icon: IconDef
    let head: String
    let action: String?
    let sending: Bool
    let act: () -> Void
    let quote: String?
    let why: String?
    let refused: String?
    @State private var expanded = false

    private var nonEmptyQuote: String? {
        guard let quote, !quote.isEmpty else { return nil }
        return quote
    }

    private var nonEmptyWhy: String? {
        guard let why, !why.isEmpty else { return nil }
        return why
    }

    private var canExpand: Bool {
        nonEmptyQuote != nil || nonEmptyWhy != nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if expanded {
                HStack(spacing: 6) {
                    HStack(spacing: 6) {
                        IconView(icon: icon, size: 12).foregroundStyle(palette.tertiary)
                        Text(head)
                            .foregroundStyle(palette.tertiary)
                            .lineLimit(1)
                    }
                    .contentShape(Rectangle())
                    .onTapGesture(perform: toggle)
                    Spacer(minLength: 12)
                    if let action {
                        actionButton(action)
                    }
                }
                .font(Theme.ui(13))

                VStack(alignment: .leading, spacing: 3) {
                    if let nonEmptyQuote {
                        Text(CallWords.quoted(nonEmptyQuote))
                            .font(Theme.ui(13.5))
                            .foregroundStyle(palette.ink)
                    }
                    if let nonEmptyWhy {
                        Text(nonEmptyWhy)
                            .font(Theme.ui(12.5))
                            .foregroundStyle(palette.tertiary)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
                .onTapGesture(perform: toggle)
            } else {
                HStack(spacing: 6) {
                    HStack(spacing: 6) {
                        IconView(icon: icon, size: 12).foregroundStyle(palette.tertiary)
                        Text(head)
                            .foregroundStyle(palette.tertiary)
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)
                        if let nonEmptyQuote {
                            Text("· \(CallWords.quoted(nonEmptyQuote))")
                                .foregroundStyle(palette.ink)
                                .lineLimit(1)
                                .truncationMode(.tail)
                        } else if let nonEmptyWhy {
                            Text("· \(nonEmptyWhy)")
                                .foregroundStyle(palette.tertiary)
                                .lineLimit(1)
                                .truncationMode(.tail)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(Rectangle())
                    .onTapGesture(perform: toggle)

                    if let action {
                        actionButton(action)
                    }
                }
                .font(Theme.ui(13))
            }

            if let refused {
                Text(refused)
                    .font(Theme.ui(12.5))
                    .foregroundStyle(palette.danger)
            }
        }
        .padding(.vertical, 6)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func actionButton(_ title: String) -> some View {
        Button(title, action: act)
            .buttonStyle(.plain)
            .font(Theme.ui(13, .medium))
            .foregroundStyle(palette.ink)
            .fixedSize()
            .opacity(sending ? 0.5 : 1)
            .disabled(sending)
    }

    private func toggle() {
        guard canExpand else { return }
        if still {
            expanded.toggle()
        } else {
            withAnimation(.easeOut(duration: 0.16)) {
                expanded.toggle()
            }
        }
    }
}

/// The line under an agent's reply that says it recorded a decision itself, as the Mac words it: Decided, with Overrule
/// on a phone with full access, the decision quoted and what it rests on.
struct AgentDecidedLine: View {
    @Environment(TranscriptContext.self) private var context
    let decided: DecidedLine
    @State private var sending = false
    @State private var refused: String?

    var body: some View {
        DecisionLineLayout(
            icon: Icons.check, head: CallWords.decided, action: context.acts ? CallWords.overrule : nil,
            sending: sending, act: overrule, quote: decided.text, why: decided.why, refused: refused)
    }

    private func overrule() {
        guard !sending else { return }
        guard let core = context.core, let connection = Hub.shared.live(core).connection else {
            refused = CallWords.notConnected
            return
        }
        sending = true
        refused = nil
        let params = OverruleParams(project: decided.project, goal: decided.goal, decision: decided.decision)
        Task {
            defer { sending = false }
            do {
                _ = try await connection.call(PhoneCall.OverruleDecision.self, params)
            } catch {
                refused = problem(error)
            }
        }
    }
}

/// The quiet line an Overrule leaves in the chief's chat, as the Mac words it: what was decided, quoted, and Undo until
/// it is undone.
struct OverruledLine: View {
    @Environment(TranscriptContext.self) private var context
    let overruled: OverruledDecision
    @State private var sending = false
    @State private var refused: String?

    private var why: String? {
        if overruled.undone == true { return overruled.stillKept == true ? CallWords.stillKept : CallWords.standsAgain }
        return overruled.rule != nil ? CallWords.fromNowOn : nil
    }

    var body: some View {
        let undoes = context.acts && overruled.undone != true && overruled.stoppedAuto != true
        DecisionLineLayout(
            icon: Icons.reply, head: overruled.undone == true ? CallWords.overruledUndone : CallWords.overruled,
            action: undoes ? CallWords.undo : nil, sending: sending, act: undo, quote: overruled.text, why: why,
            refused: refused)
    }

    private func undo() {
        guard !sending else { return }
        guard let core = context.core, let connection = Hub.shared.live(core).connection else {
            refused = CallWords.notConnected
            return
        }
        sending = true
        refused = nil
        let params = UndoOverruleParams(project: overruled.project, goal: overruled.goal, decision: overruled.decision)
        Task {
            defer { sending = false }
            do {
                _ = try await connection.call(PhoneCall.UndoOverrule.self, params)
            } catch {
                refused = problem(error)
            }
        }
    }
}

/// The line the board leaves in the chief's chat when it closed a card by itself, as the Mac words it: the card, the
/// commit the check passed on, and Undo until the person reopens it.
struct ClosedCardLine: View {
    @Environment(TranscriptContext.self) private var context
    let closed: ClosedCard
    @State private var sending = false
    @State private var refused: String?

    var body: some View {
        let reopened = closed.reopened == true
        DecisionLineLayout(
            icon: Icons.check, head: reopened ? CallWords.closedReopened : CallWords.closedByItself,
            action: context.acts && !reopened ? CallWords.undo : nil, sending: sending, act: reopen,
            quote: "#\(closed.card) \(closed.title)", why: CallWords.checkPassed(on: closed.commit), refused: refused)
    }

    private func reopen() {
        guard !sending else { return }
        guard let core = context.core, let connection = Hub.shared.live(core).connection else {
            refused = CallWords.notConnected
            return
        }
        sending = true
        refused = nil
        let params = BoardUpdateParams(project: closed.project, id: closed.card, status: .progress)
        Task {
            defer { sending = false }
            do {
                _ = try await connection.call(PhoneCall.BoardUpdate.self, params)
            } catch {
                refused = problem(error)
            }
        }
    }
}

/// The chief's count of last week, in its own words under the day and time it came.
struct WeekLine: View {
    @Environment(\.palette) private var palette
    let week: ChiefWeek

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(CallWords.weekCame(Date(timeIntervalSince1970: Double(week.to) / 1000)))
                .font(Theme.ui(12))
                .foregroundStyle(palette.tertiary)
            Text(CallWords.weekCount(week)).font(Theme.ui(14.5)).foregroundStyle(palette.ink)
        }
        .padding(.vertical, 12)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// The quiet line a rule change leaves, as the Mac words it on one line: its title, the rule quoted, which gives way
/// first, then the check's short hash or who did it. The phone offers no Undo on it.
struct RuleLine: View {
    @Environment(\.palette) private var palette
    let line: RuleChange

    var body: some View {
        let (head, tail) = CallWords.ruleChange(line)
        let rule = CallWords.quoted(line.text)
        HStack(spacing: 8) {
            IconView(icon: Icons.check, size: 12).foregroundStyle(palette.tertiary)
            Text(head).foregroundStyle(palette.tertiary).fixedSize()
            Text("· \(rule)").foregroundStyle(palette.ink).lineLimit(1)
            if let tail { Text("· \(tail)").foregroundStyle(palette.tertiary).fixedSize() }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([head, rule, tail].compactMap { $0 }.joined(separator: ", "))
        .font(Theme.ui(13))
        .padding(.vertical, 6)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// The quiet line an agent leaves when it keeps a rule or a note, as the Mac words it: where it went, then its words
/// quoted unless they are private. The phone offers no Undo on it.
struct KeptRuleLine: View {
    @Environment(\.palette) private var palette
    let rule: KeptRule

    var body: some View {
        let head = CallWords.keptRuleHead(rule)
        let words = rule.sensitive == true ? nil : rule.words?.trimmingCharacters(in: .whitespacesAndNewlines)
        let quote = words.flatMap { $0.isEmpty ? nil : CallWords.quoted($0) }
        HStack(spacing: 8) {
            IconView(icon: rule.sensitive == true ? Icons.lock : Icons.book, size: 12).foregroundStyle(palette.tertiary)
            Text(head).foregroundStyle(palette.tertiary).fixedSize()
            if let quote { Text("· \(quote)").foregroundStyle(palette.ink).lineLimit(1) }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([head, quote].compactMap { $0 }.joined(separator: ", "))
        .font(Theme.ui(12.5))
        .padding(.vertical, 4)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
