import Foundation
import UIKit

/// Why a request to the accounts server failed, in words for the person.
struct ApiProblem: LocalizedError {
    /// The server's status, or nil when it could not be reached at all.
    let status: Int?
    let code: ErrorCode?
    let message: String
    /// Only with reverify_required: how recently the person must have proved who they are.
    var reverifyWithinMinutes: Int?

    var errorDescription: String? { message }

    /// Nothing changed on the server: it was out of reach, or failed on its side.
    var unreachable: Bool { status.map { $0 >= 500 } ?? true }
}

extension WireDevice: Identifiable {
    var id: DeviceKey { key }
}

/// Per-server client for the accounts server routes, authenticated via the owning server's token provider.
@MainActor
final class AccountAPIClient {
    static let cloud = AccountAPIClient(
        apiUrl: Config.apiUrl,
        isCloud: true,
        tokenProvider: { fresh in try await Account.shared.token(fresh: fresh) }
    )

    let apiUrl: URL
    let isCloud: Bool
    private let tokenProvider: @MainActor (Bool) async throws -> String

    init(
        apiUrl: URL,
        isCloud: Bool,
        tokenProvider: @escaping @MainActor (Bool) async throws -> String
    ) {
        self.apiUrl = apiUrl
        self.isCloud = isCloud
        self.tokenProvider = tokenProvider
    }

    func send<Answer: Decodable>(
        _ method: String,
        _ path: String,
        body: (any Encodable)? = nil,
        as: Answer.Type = Answer.self,
        signedOut: Bool = false
    ) async throws -> Answer {
        let data = try await request(method, path, body: body, signedOut: signedOut)
        return try JSONDecoder().decode(Answer.self, from: data)
    }

    func send(_ method: String, _ path: String, body: (any Encodable)? = nil) async throws {
        _ = try await request(method, path, body: body, signedOut: false)
    }

    /// Sends a file's bytes, read from disk as they go, with `headers` beside them.
    func upload<Answer: Decodable>(
        _ path: String, file: URL, headers: [String: String], as: Answer.Type = Answer.self
    ) async throws -> Answer {
        var request = try await signedIn("POST", path)
        for (name, value) in headers { request.setValue(value, forHTTPHeaderField: name) }
        let (data, response) = try await reach { try await URLSession.shared.upload(for: request, fromFile: file) }
        try check(response, data)
        return try JSONDecoder().decode(Answer.self, from: data)
    }

    /// Brings a file's bytes down to a temporary file, which the caller moves where it keeps it.
    func download(_ path: String) async throws -> URL {
        let request = try await signedIn("GET", path)
        let (file, response) = try await reach {
            try await URLSession.shared.download(for: request)
        }
        try check(response, Data())
        return file
    }

    /// A one-time value for this phone to sign, valid for two minutes.
    func challenge() async throws -> String {
        try await send("POST", "/v1/devices/challenge", as: Challenge.self).nonce
    }

    /// Adds this phone to the account, proving it holds its key; again only updates its name.
    func registerPhone(userId: String, identity: Identity) async throws -> WireDevice {
        do {
            let nonce = try await challenge()
            let me = try identity.deviceIdentity()
            let key = me.id()
            let replaces = identity.replacedKeys().filter { $0 != key }
            let registration = DeviceRegistration(
                key: key,
                role: .client,
                name: String(UIDevice.current.name.prefix(64)),
                platform: .ios,
                replaces: replaces.isEmpty ? nil : replaces,
                installationId: identity.installationId(),
                nonce: nonce,
                signature: try me.signRegistration(nonce: nonce, userId: userId)
            )
            let device = try await send("POST", "/v1/devices", body: registration, as: WireDevice.self)
            if !replaces.isEmpty {
                identity.clearReplacedKeys(replaces)
            }
            return device
        } catch let problem as ApiProblem where problem.status == 401 {
            let account = try? await standing()
            if account?.status == .deleting, let deletesAt = account?.deletesAt {
                throw AccountDeleting(deletesAt: deletesAt)
            }
            throw problem
        }
    }

    /// Takes this phone off the account; a phone the account no longer has is already off it.
    func removePhone(identity: Identity) async throws {
        let key = try identity.deviceIdentity().id()
        do {
            try await send("DELETE", "/v1/devices/\(key)")
        } catch let problem as ApiProblem where problem.status == 404 {}
    }

    func hosts() async throws -> [WireDevice] {
        try await send("GET", "/v1/devices?role=host", as: DeviceList.self).devices
    }

    func device(_ key: String) async throws -> WireDevice? {
        try await send("GET", "/v1/devices", as: DeviceList.self).devices.first { $0.key == key }
    }

    func removeDevice(_ key: String) async throws {
        try await send("DELETE", "/v1/devices/\(key)")
    }

    func joinTicket(host: String, identity: Identity) async throws -> JoinTicket {
        let key = try identity.deviceIdentity().id()
        return try await send(
            "POST", "/v1/devices/\(key)/join", body: JoinRequest(host: host), as: JoinTicket.self)
    }

    func standing() async throws -> WireAccount {
        try await send("GET", "/v1/account", as: WireAccount.self)
    }

    func restore() async throws -> WireAccount {
        try await send("POST", "/v1/account/restore", as: WireAccount.self)
    }

    func delete(appleAuthorizationCode: String?) async throws {
        try await send(
            "DELETE", "/v1/account", body: AccountDeletionRequest(appleAuthorizationCode: appleAuthorizationCode))
    }

    private func request(
        _ method: String, _ path: String, body: (any Encodable)?, signedOut: Bool
    ) async throws -> Data {
        #if DEBUG
            if isCloud, let answer = ShowcaseAccount.answer(method, path) {
                try check(
                    HTTPURLResponse(
                        url: apiUrl, statusCode: answer.status, httpVersion: nil, headerFields: nil)!,
                    answer.body)
                return answer.body
            }
        #endif
        let encodedBody = try body.map { try JSONEncoder().encode($0) }
        func sendOnce(fresh: Bool) async throws -> (Data, URLResponse) {
            var request = signedOut ? try plain(method, path) : try await signedIn(method, path, fresh: fresh)
            if let encodedBody {
                request.setValue("application/json", forHTTPHeaderField: "Content-Type")
                request.httpBody = encodedBody
            }
            return try await reach { try await URLSession.shared.data(for: request) }
        }
        var (data, response) = try await sendOnce(fresh: false)
        if !signedOut, (response as? HTTPURLResponse)?.statusCode == 401 {
            (data, response) = try await sendOnce(fresh: true)
        }
        try check(response, data)
        return (response as? HTTPURLResponse)?.statusCode == 204 ? Data("{}".utf8) : data
    }

    private func plain(_ method: String, _ path: String) throws -> URLRequest {
        let base = apiUrl.absoluteString.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        let raw = base + path
        guard
            let url = URL(string: raw)
                ?? raw.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed).flatMap(URL.init(string:))
        else {
            throw ApiProblem(status: nil, code: nil, message: String(localized: "Invalid request address."))
        }
        var request = URLRequest(url: url, timeoutInterval: 30)
        request.httpMethod = method
        return request
    }

    private func signedIn(_ method: String, _ path: String, fresh: Bool = false) async throws -> URLRequest {
        var request = try plain(method, path)
        do {
            request.setValue("Bearer \(try await tokenProvider(fresh))", forHTTPHeaderField: "Authorization")
        } catch let problem as ApiProblem {
            throw problem
        } catch {
            switch try TokenErrorMapper.classify(error, offlineMessage: AccountAPI.offline) {
            case .unauthorized(let message):
                throw ApiProblem(status: 401, code: .unauthorized, message: message)
            case .preserve(let status, let message):
                throw ApiProblem(status: status, code: nil, message: message)
            }
        }
        return request
    }

    private func reach<T>(_ send: () async throws -> T) async throws -> T {
        do { return try await send() } catch { throw ApiProblem(status: nil, code: nil, message: AccountAPI.offline) }
    }

    private func check(_ response: URLResponse, _ data: Data) throws {
        let status = (response as? HTTPURLResponse)?.statusCode ?? 0
        guard !(200..<300).contains(status) else { return }
        let detail = (try? JSONDecoder().decode(ApiError.self, from: data))?.error
        throw ApiProblem(
            status: status,
            code: detail?.code,
            message: detail?.message ?? String(localized: "The accounts server answered \(status)."),
            reverifyWithinMinutes: detail?.reverifyWithinMinutes
        )
    }
}

/// The Cloud accounts server's routes, signed in as the person unless `signedOut`.
@MainActor
enum AccountAPI {
    static let offline = String(localized: "Can't reach Sikemux. Check the phone is online.")

    static func send<Answer: Decodable>(
        _ method: String,
        _ path: String,
        body: (any Encodable)? = nil,
        as: Answer.Type = Answer.self,
        signedOut: Bool = false
    ) async throws -> Answer {
        try await AccountAPIClient.cloud.send(method, path, body: body, as: Answer.self, signedOut: signedOut)
    }

    static func send(_ method: String, _ path: String, body: (any Encodable)? = nil) async throws {
        try await AccountAPIClient.cloud.send(method, path, body: body)
    }

    static func upload<Answer: Decodable>(
        _ path: String, file: URL, headers: [String: String], as: Answer.Type = Answer.self
    ) async throws -> Answer {
        try await AccountAPIClient.cloud.upload(path, file: file, headers: headers, as: Answer.self)
    }

    static func download(_ path: String) async throws -> URL {
        try await AccountAPIClient.cloud.download(path)
    }
}

/// The account was deleted and can still be restored, until `deletesAt`.
struct AccountDeleting: Error {
    let deletesAt: String
}

/// What this phone does on the Cloud account: join it, leave it, and read and change what is on it.
@MainActor
enum AccountCalls {
    static func challenge() async throws -> String {
        try await AccountAPIClient.cloud.challenge()
    }

    static func registerPhone(userId: String) async throws -> WireDevice {
        try await AccountAPIClient.cloud.registerPhone(userId: userId, identity: .shared)
    }

    static func removePhone() async throws {
        try await AccountAPIClient.cloud.removePhone(identity: .shared)
    }

    static func hosts() async throws -> [WireDevice] {
        try await AccountAPIClient.cloud.hosts()
    }

    static func device(_ key: String) async throws -> WireDevice? {
        try await AccountAPIClient.cloud.device(key)
    }

    static func removeDevice(_ key: String) async throws {
        try await AccountAPIClient.cloud.removeDevice(key)
    }

    static func joinTicket(host: String) async throws -> JoinTicket {
        try await AccountAPIClient.cloud.joinTicket(host: host, identity: .shared)
    }

    static func standing() async throws -> WireAccount {
        try await AccountAPIClient.cloud.standing()
    }

    static func restore() async throws -> WireAccount {
        try await AccountAPIClient.cloud.restore()
    }

    static func delete(appleAuthorizationCode: String?) async throws {
        try await AccountAPIClient.cloud.delete(appleAuthorizationCode: appleAuthorizationCode)
    }
}
