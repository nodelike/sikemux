import SwiftUI

/// What the new chat composer holds: the words and files of its first message, kept on this phone until they are
/// sent.
@MainActor @Observable
final class NewChatDraft {
    /// What the composer held when it was left or sent.
    struct Kept: Codable {
        var text: String
        var attachments: [Attachment]
        var tokens: [DraftToken]?
    }

    let composer = ComposerDraft.ephemeral()
    /// Why something did not work, said over the composer.
    var problem: String?

    var written: Bool {
        !composer.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !composer.attachments.isEmpty
    }

    var held: Kept {
        Kept(
            text: composer.text, attachments: composer.attachments,
            tokens: Mentions.kept(composer.text, composer.tokens))
    }

    /// Changes whenever what would be kept does, so the draft is written down once typing rests.
    var print: String {
        "\(composer.text)|\(composer.attachments.map(\.id))"
    }

    private static func key(_ core: String) -> String { "\(core):new" }

    func restore(core: String) {
        guard !written, var kept = DraftStore.load(Self.key(core), as: Kept.self) else { return }
        kept.attachments = kept.attachments.filter { FileManager.default.fileExists(atPath: $0.uri.path) }
        put(kept)
    }

    func keep(core: String) {
        if written { DraftStore.save(Self.key(core), held) } else { forget(core: core) }
    }

    func forget(core: String) { DraftStore.clear(Self.key(core)) }

    /// Empties the composer, answering what it held.
    func take() -> Kept {
        let held = held
        composer.clear()
        return held
    }

    /// Puts `kept` back, before anything written since.
    func putBack(_ kept: Kept) {
        guard written else { return put(kept) }
        composer.putBack([kept.text], kept.attachments)
    }

    private func put(_ kept: Kept) {
        composer.restore(
            text: kept.text, tokens: Mentions.tokens(kept.text, kept.tokens), attachments: kept.attachments)
    }

    func attach(_ picked: [Attachment], at caret: Int?) {
        if let notice = composer.attach(picked, at: caret) { problem = notice }
    }
}
