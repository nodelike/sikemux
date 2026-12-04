import Foundation
import SikemuxCore

struct PlaybookCallParams: Codable, Hashable, Sendable {
    var project: String
}

struct GraduateRuleCallParams: Codable, Hashable, Sendable {
    var project: String
    var candidateId: String
    var ruleText: String?
}

struct DismissGraduationCallParams: Codable, Hashable, Sendable {
    var project: String
    var candidateId: String
}

struct PlaybookEntryView: Codable, Hashable, Identifiable, Sendable {
    var id: Int
    var text: String
    var knowledge: Bool?
    var pinned: Bool?
    var stale: Bool?
}

struct PlaybookGraduationCandidate: Codable, Hashable, Identifiable, Sendable {
    var id: String
    var project: String
    var kind: CallKind
    var pattern: String
    var proposedRule: String
    var sampleQuestion: String
    var pickedLabel: String
    var matches: Int
    var total: Int
    var matchPct: Int
    var overrules: Int
    var lastAt: Int
}

struct PlaybookSnapshot: Codable, Hashable, Sendable {
    var rules: [PlaybookEntryView]?
    var graduationCandidates: [PlaybookGraduationCandidate]?
}

enum PlaybookCalls {
    enum Read: PhoneCallable {
        typealias Params = PlaybookCallParams
        typealias Answer = PlaybookSnapshot
        static let method = "playbook"
    }

    enum Graduate: PhoneCallable {
        typealias Params = GraduateRuleCallParams
        typealias Answer = PlaybookSnapshot
        static let method = "graduatePlaybookRule"
    }

    enum DismissGraduation: PhoneCallable {
        typealias Params = DismissGraduationCallParams
        typealias Answer = PlaybookSnapshot
        static let method = "dismissGraduationCandidate"
    }
}

func isUnsupportedHostCall(_ error: Error) -> Bool {
    let detail: String
    if let mobile = error as? MobileError {
        switch mobile {
        case .Refused(let message, _), .Invalid(let message): detail = message.lowercased()
        default: detail = ""
        }
    } else {
        detail = error.localizedDescription.lowercased()
    }
    return detail.contains("unknown call")
        || detail.contains("unknown method")
        || detail.contains("not found")
        || detail.contains("unsupported")
        || detail.contains("does not answer")
}
