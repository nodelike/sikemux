import Foundation
import SikemuxCore

/// What went wrong, in words for the person: what the host said when it refused, else what the error says.
func problem(_ error: Error) -> String {
    if let error = error as? MobileError {
        switch error {
        case .Refused(let message, _), .Invalid(let message): return message
        case .Connection(let message): return cleanTransportProblem(message)
        case .Unpaired: return String(localized: "This host no longer knows this phone. Forget it, then connect again.")
        case .Outdated(let macIsOlder):
            return macIsOlder
                ? String(localized: "Update Sikemux on this host to reach it from this app.")
                : String(localized: "Update this app to reach this host.")
        }
    }
    if let error = error as? LocalizedError, let description = error.errorDescription { return description }
    return cleanTransportProblem(error.localizedDescription)
}

private func cleanTransportProblem(_ message: String) -> String {
    let lower = message.lowercased()
    let rawTransportMarkers = [
        "error sending request for url",
        "dns error",
        "failed to lookup address",
        "connection refused",
        "connection reset",
        "broken pipe",
        "tls error",
        "unexpected eof",
        "http2:",
        "error trying to connect",
    ]
    if rawTransportMarkers.contains(where: { lower.contains($0) }) {
        return String(localized: "Can't reach this host.")
    }
    return message
}

func isOfflineTransportError(_ error: Error) -> Bool {
    if case MobileError.Connection = error { return true }
    if let chat = error as? ChatProblem, chat.errorDescription == ChatProblem.notConnected.errorDescription {
        return true
    }
    if let urlError = error as? URLError {
        switch urlError.code {
        case .notConnectedToInternet, .networkConnectionLost, .timedOut, .cannotFindHost,
            .cannotConnectToHost, .dnsLookupFailed, .internationalRoamingOff, .dataNotAllowed:
            return true
        default:
            return false
        }
    }
    return false
}

var isShowcaseMode: Bool {
    #if DEBUG
        return Showcase.current != nil
    #else
        return false
    #endif
}

/// A problem the phone itself names, in the words shown to the person.
struct ChatProblem: LocalizedError {
    let errorDescription: String?
    init(_ text: String) { errorDescription = text }

    static let notConnected = ChatProblem(String(localized: "the host is not connected"))
}

extension MobileError {
    /// What kind of refusal the host met, when it names one this build knows.
    var refusal: ErrorKind? {
        if case .Refused(_, let kind) = self { return kind.flatMap(ErrorKind.init) }
        return nil
    }
}
