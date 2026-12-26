import SwiftUI

/// What the new chat composer holds: the words, files and stash items of its first message, kept on this phone until
/// they are sent.
@MainActor @Observable
final class NewChatDraft {
    /// What the composer held when it was left, stashed or sent.
    struct Kept: Codable {
        var text: String
        var attachments: [Attachment]
        var chips: [StashItem]
        var tokens: [DraftToken]?
    }

    let composer = ComposerDraft.ephemeral()
    let prompt = PromptStash()
    /// Why something did not work, said over the composer.
    var problem: String?

    /// The stash items behind the composer's chips.
    private var items: [StashItem] = []
    /// What the composer held when its prompt went to the stash, to put back on Undo.
    @ObservationIgnored private var stashed: Kept?

    var written: Bool {
        !composer.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !composer.attachments.isEmpty
            || !composer.chips.isEmpty
    }

    var held: Kept {
        let shown = Set(composer.chips.map(\.uri))
        return Kept(
            text: composer.text, attachments: composer.attachments,
            chips: items.filter { shown.contains(StashWords.contextChip($0).uri) },
            tokens: Mentions.kept(composer.text, composer.tokens))
    }

    /// Changes whenever what would be kept does, so the draft is written down once typing rests.
    var print: String {
        "\(composer.text)|\(composer.attachments.map(\.id))|\(composer.chips.map(\.uri))"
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
        items = []
        return held
    }

    /// Puts `kept` back, before anything written since.
    func putBack(_ kept: Kept) {
        guard written else { return put(kept) }
        composer.putBack([kept.text], kept.attachments)
        add(kept.chips)
    }

    private func put(_ kept: Kept) {
        composer.restore(
            text: kept.text, tokens: Mentions.tokens(kept.text, kept.tokens), attachments: kept.attachments)
        add(kept.chips)
    }

    private func add(_ more: [StashItem]) {
        for item in more {
            let chip = StashWords.contextChip(item)
            if composer.chips.contains(where: { $0.uri == chip.uri }) { continue }
            composer.chips.append(chip)
            items.append(item)
        }
    }

    func attach(_ picked: [Attachment], at caret: Int?) {
        if let notice = composer.attach(picked, at: caret) { problem = notice }
    }

    /// Stash items into the message: notes into its words, links and text as chips, files fetched to go with it.
    func fromStash(_ picked: [StashItem], base: String? = nil) {
        let put = StashWords.intoMessage(picked, draft: base ?? composer.text)
        if put.draft != composer.text { composer.write(put.draft) }
        add(put.chips)
        if let files = put.files {
            Task {
                do {
                    let fetched = try await files.value.map {
                        var file = Pick.file($0.url)
                        file.stashId = $0.item.id
                        return file
                    }
                    attach(fetched, at: nil)
                } catch {
                    problem = String(localized: "Could not pick: \(Sikemux.problem(error))")
                }
            }
        }
        if !put.restored.isEmpty { Task { await StashStore.shared.take(put.restored) } }
    }

    /// Stashes what the composer holds as one prompt and empties it; Undo puts it back.
    func stashPrompt() {
        let held = take()
        stashed = held
        prompt.stash(
            {
                let words = StashWords.withContext(
                    held.text.trimmingCharacters(in: .whitespacesAndNewlines), held.chips.map(StashWords.contextChip))
                let text = words.isEmpty ? held.attachments.map(\.name).joined(separator: ", ") : words
                do {
                    let files = held.attachments.map { StashFile(url: $0.uri, name: $0.name, mime: $0.mime) }
                    return try await StashAPI.stashPrompt(text: text, files: files).id
                } catch {
                    self.putBack(held)
                    throw error
                }
            }, report: { self.problem = $0 })
    }

    func undoStash() {
        prompt.undo(
            { id in
                if let held = self.stashed { self.putBack(held) }
                try await StashAPI.delete(id)
            }, report: { self.problem = $0 })
    }
}
