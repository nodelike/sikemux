import OSLog
import UIKit

private let log = Logger(subsystem: "com.nodelike.sikemux", category: "keychain")

extension Keychain {
    /// Reads, and reads again once the phone is unlocked when it was locked, as when iOS starts the app early after an
    /// update.
    @MainActor
    static func onceUnlocked<Found>(_ read: () throws -> Found) async throws -> Found {
        while true {
            do {
                return try read()
            } catch let refused as KeychainError where refused.status == errSecInteractionNotAllowed && !inFront {
                log.info("the phone is locked, so the sign-in is read once it is unlocked")
                await unlocked()
                try Task.checkCancellation()
            }
        }
    }

    /// In front with the phone unlocked, where a Keychain that refuses is not waiting for an unlock.
    @MainActor
    private static var inFront: Bool {
        UIApplication.shared.applicationState == .active && UIApplication.shared.isProtectedDataAvailable
    }

    /// The Keychain refuses while the phone is locked, and can refuse for a moment after protected data returns.
    @MainActor
    private static func unlocked() async {
        let name =
            UIApplication.shared.isProtectedDataAvailable
            ? UIApplication.didBecomeActiveNotification : UIApplication.protectedDataDidBecomeAvailableNotification
        for await _ in NotificationCenter.default.notifications(named: name) { return }
    }
}
