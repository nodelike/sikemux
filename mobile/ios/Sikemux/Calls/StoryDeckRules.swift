import Foundation

enum DeckComposerMode: Equatable {
    case withPick
    case offerPick
    case plainNoteOnly
    case heldQuestion
    case doOptionBound
    case doMessageOpen
    case secretAnswer
}

struct DeckDecisionRecord: Identifiable, Equatable {
    let id: String
    let core: String
    let call: PersonCall
    let summary: String
    let snoozed: Bool
    var undoable: Bool
}

enum StoryDeckRules {
    static let undoWindowMs = 3000
    static let holdConfirmSeconds = 0.8
    static let swipeNeverApproves = String(localized: "A swipe never approves this one.")
    static let keepHolding = String(localized: "Keep holding to approve.")

    private static let safeOptionTokens: Set<String> = [
        "hold", "cancel", "no", "skip", "decline", "deny", "wait", "notdoing", "not_doing", "reject",
    ]

    static func isHighStakes(_ call: PersonCall) -> Bool {
        call.kind == .money || call.kind == .access || call.place != nil
    }

    static func canSwipeApprove(_ call: PersonCall) -> Bool {
        !isHighStakes(call) && call.kind != .do && call.secret != true
    }

    static func requiresHoldToConfirm(_ call: PersonCall, optionId: String?) -> Bool {
        guard isHighStakes(call) else { return false }
        guard let optionId else { return true }
        let normalized = optionId.lowercased().replacingOccurrences(of: "-", with: "")
        if safeOptionTokens.contains(normalized) { return false }
        guard let option = call.options.first(where: { $0.id == optionId }) else { return true }
        let label = option.label.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return !label.hasPrefix("hold")
            && !label.hasPrefix("cancel")
            && !label.hasPrefix("don't")
            && !label.hasPrefix("do not")
            && !label.hasPrefix("wait")
            && !label.hasPrefix("decline")
    }

    static func kindLabel(_ call: PersonCall) -> String {
        if call.place != nil { return String(localized: "Production") }
        switch call.kind {
        case .money: return String(localized: "Money")
        case .access: return String(localized: "Access")
        case .do: return String(localized: "Action")
        case .look: return String(localized: "Look")
        default: return String(localized: "Taste")
        }
    }

    static func shortLabel(_ option: CallOption) -> String {
        let raw = option.label.trimmingCharacters(in: .whitespacesAndNewlines)
        return raw.count <= 24 ? raw : "\(raw.prefix(22).trimmingCharacters(in: .whitespaces))…"
    }

    static func pickOption(_ call: PersonCall) -> CallOption? {
        guard let pick = call.pick else { return nil }
        return call.options.first { $0.id == pick }
    }

    static func primaryOption(_ call: PersonCall, explicitChoice: [String]) -> CallOption? {
        if let id = explicitChoice.first, let option = call.options.first(where: { $0.id == id }) {
            return option
        }
        return pickOption(call) ?? call.options.first
    }

    static func primaryActionLabel(_ call: PersonCall, explicitChoice: [String]) -> String {
        if call.kind == .look { return CallWords.seen }
        let option = primaryOption(call, explicitChoice: explicitChoice)
        let short = option.map(shortLabel)
        let gated = requiresHoldToConfirm(call, optionId: option?.id)
        if call.kind == .do { return short ?? CallWords.done }
        if gated {
            return short.map { String(localized: "Hold to approve: \($0)") }
                ?? String(localized: "Hold to approve")
        }
        return short.map { String(localized: "Go with \($0)") } ?? CallWords.goWithThis
    }

    static func composerMode(_ call: PersonCall, explicitChoice: [String]) -> DeckComposerMode {
        if call.secret == true { return .secretAnswer }
        if isHighStakes(call) { return .heldQuestion }
        if call.kind == .do { return explicitChoice.isEmpty ? .doMessageOpen : .doOptionBound }
        if !explicitChoice.isEmpty { return .withPick }
        if pickOption(call) != nil { return .offerPick }
        return .plainNoteOnly
    }

    static func composerHint(_ call: PersonCall, mode: DeckComposerMode) -> String {
        let handle = call.asker.name.replacingOccurrences(of: "@", with: "")
        switch mode {
        case .secretAnswer: return CallWords.secretField
        case .heldQuestion: return String(localized: "Ask @\(handle) a question…")
        case .doMessageOpen: return String(localized: "Message @\(handle)…")
        case .doOptionBound: return CallWords.addNote
        case .withPick: return String(localized: "Add a note for @\(handle)…")
        case .offerPick, .plainNoteOnly: return String(localized: "Write your own answer or note…")
        }
    }

    static func composerFooterNote(_ mode: DeckComposerMode, hasText: Bool, hasFiles: Bool) -> String {
        switch mode {
        case .secretAnswer: return String(localized: "Sent privately")
        case .heldQuestion: return String(localized: "Ask stays held until you approve")
        case .doMessageOpen: return String(localized: "Ask stays open")
        case .doOptionBound: return String(localized: "Closes ask on send")
        case .withPick:
            return (hasText || hasFiles)
                ? String(localized: "Sends your pick and note")
                : String(localized: "Sends your pick")
        case .offerPick, .plainNoteOnly:
            return String(localized: "Note only, approves nothing")
        }
    }

    static func hasWhyContent(_ call: PersonCall) -> Bool {
        if let context = call.context, !context.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return true }
        if let against = call.against, !against.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return true }
        if let action = call.action, !action.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return true }
        if call.brief != nil { return true }
        return !(call.evidence ?? []).isEmpty
    }
}
