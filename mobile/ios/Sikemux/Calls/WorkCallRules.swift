import SwiftUI

enum WorkCallRules {
    enum TagTone {
        case accent
        case live
        case secondary
    }

    struct TagSpec {
        let icon: IconDef
        let label: String
        let tone: TagTone
    }

    static func isWorkCall(_ call: PersonCall) -> Bool {
        switch call.work {
        case .request, .status: true
        default: false
        }
    }

    static func isWorkRequest(_ call: PersonCall) -> Bool {
        if case .request = call.work { return true }
        return false
    }

    static func senderName(_ call: PersonCall) -> String {
        let from = call.fromPerson?.name.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if !from.isEmpty { return from }
        return CallWords.askerName(call)
    }

    static func firstName(_ call: PersonCall) -> String {
        let name = senderName(call)
        return name.split(whereSeparator: \.isWhitespace).first.map(String.init) ?? name
    }

    static func tag(_ call: PersonCall, brief: Bool) -> TagSpec? {
        switch call.work {
        case .request:
            return TagSpec(icon: Icons.briefcase, label: brief ? "Request" : "Work request", tone: .accent)
        case .status(let status):
            return stageTag(status.stage, brief: brief)
        default:
            return nil
        }
    }

    private static func stageTag(_ stage: WorkStage, brief: Bool) -> TagSpec {
        switch stage {
        case .acceptedResearch:
            TagSpec(icon: Icons.flask, label: brief ? "Research" : "Accepted · Research", tone: .live)
        case .acceptedBuild:
            TagSpec(icon: Icons.wrench, label: brief ? "Build" : "Accepted · Build", tone: .live)
        case .declined:
            TagSpec(icon: Icons.close, label: "Declined", tone: .secondary)
        case .done:
            TagSpec(icon: Icons.circleCheck, label: "Done", tone: .live)
        case .unknown:
            TagSpec(icon: Icons.briefcase, label: "Updated", tone: .secondary)
        }
    }

    static func stageLine(_ stage: WorkStage, who: String, task: Int?) -> String {
        let name = who.isEmpty ? "They" : who
        let took: String
        switch stage {
        case .acceptedResearch: took = "\(name) took this on as research."
        case .acceptedBuild: took = "\(name) took this on as a build."
        case .declined: return "\(name) passed on this one."
        case .done: took = "\(name) finished this."
        case .unknown: return "\(name) updated this request."
        }
        guard let task else { return took }
        if stage == .done { return "\(took) Task #\(task) is closed on their board." }
        return "\(took) It is task #\(task) on their board."
    }

    static func actionToast(_ call: PersonCall, optionId: String?) -> String {
        guard isWorkRequest(call) else { return String(localized: "Marked as seen") }
        switch optionId {
        case "research": return String(localized: "Taken as research · @Chief has the task")
        case "build": return String(localized: "Taken as a build · @Chief has the task")
        default:
            let who = firstName(call)
            return who.isEmpty ? String(localized: "Discarded") : String(localized: "Discarded · \(who) will hear")
        }
    }

    static func optionIcon(_ option: CallOption) -> IconDef {
        switch option.id {
        case "research": Icons.flask
        case "build": Icons.wrench
        default: Icons.close
        }
    }

    static func fileBasename(_ path: String) -> String {
        let parts = path.split(whereSeparator: { $0 == "/" || $0 == "\\" })
        return parts.last.map(String.init) ?? path
    }

    @MainActor
    static func commit(core: String, call: PersonCall, draft: CallDraft, option: CallOption?) {
        let note = draft.typed.trimmingCharacters(in: .whitespacesAndNewlines)
        let params =
            option != nil
            ? AnswerCallParams(id: call.id, option: option?.id, note: note.isEmpty ? nil : note)
            : AnswerCallParams(id: call.id, words: "Got it")
        draft.typed = ""
        let summary = actionToast(call, optionId: option?.id)
        StoryDeckSession.shared.commitWithUndo(core: core, call: call, params: params, summary: summary)
    }
}

struct WorkCallTag: View {
    @Environment(\.palette) private var palette
    let call: PersonCall
    var brief: Bool = false

    var body: some View {
        if let spec = WorkCallRules.tag(call, brief: brief) {
            let ink: Color =
                switch spec.tone {
                case .accent: palette.accent
                case .live: palette.live
                case .secondary: palette.secondary
                }
            HStack(spacing: 5) {
                IconView(icon: spec.icon, size: 11).foregroundStyle(ink)
                Text(spec.label).font(Theme.ui(11.5, .medium)).foregroundStyle(ink).lineLimit(1)
            }
            .fixedSize()
            .padding(.horizontal, 7)
            .frame(height: 21)
            .background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(ink.opacity(0.14)))
        }
    }
}
