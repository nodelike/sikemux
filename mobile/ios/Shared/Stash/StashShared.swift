import Foundation

/// This phone's key for the share extension, in a Keychain group both can read.
enum StashShared {
    private static let keyAccount = "device-key"

    static func keychainGroup(_ bundle: Bundle = .main) -> String? {
        bundle.object(forInfoDictionaryKey: "SikemuxStashKeychainGroup") as? String
    }

    static func setKey(_ hex: String?, serverId: String? = nil) {
        let account = keyAccountName(for: serverId)
        keychain.delete(account)
        guard let hex else { return }
        do {
            try keychain.write(account, hex)
        } catch {
            print("sikemux: could not give the share extension this phone's key: \(error)")
        }
    }

    static func key(serverId: String? = nil) -> String? {
        let account = keyAccountName(for: serverId)
        do {
            return try keychain.read(account)
        } catch {
            print("sikemux: could not read this phone's key: \(error)")
            return nil
        }
    }

    private static func keyAccountName(for serverId: String?) -> String {
        guard let serverId, !serverId.isEmpty, serverId != "cloud" else { return keyAccount }
        return "\(keyAccount).\(serverId)"
    }

    private static var keychain: Keychain { Keychain(service: "sikemux.stash", group: keychainGroup()) }
}
