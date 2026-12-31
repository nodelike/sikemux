import Foundation

/// Distinguishes terminal auth rejection from transient/offline failures raised by a token provider.
protocol TokenStatusError: Error {
    var tokenErrorStatus: Int? { get }
    var tokenErrorMessage: String { get }
    var isTerminalTokenFailure: Bool { get }
}

enum TokenErrorDisposition: Equatable, Sendable {
    case unauthorized(message: String)
    case preserve(status: Int?, message: String)
}

enum TokenErrorMapper {
    static func classify(_ error: Error, offlineMessage: String) throws -> TokenErrorDisposition {
        if error is CancellationError { throw error }
        if let tokenError = error as? TokenStatusError {
            if tokenError.isTerminalTokenFailure {
                return .unauthorized(message: String(localized: "Sign in again."))
            }
            return .preserve(status: tokenError.tokenErrorStatus, message: tokenError.tokenErrorMessage)
        }
        if error is URLError {
            return .preserve(status: nil, message: offlineMessage)
        }
        return .preserve(status: nil, message: error.localizedDescription)
    }
}
