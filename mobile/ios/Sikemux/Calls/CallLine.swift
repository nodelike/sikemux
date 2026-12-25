import Foundation

/// One line of a call's markdown, read before it's drawn.
enum CallLine {
    /// The line's words without their markdown; a list item gives up its dash for a bullet.
    static func parsed(_ line: String) -> (bullet: String, words: AttributedString) {
        var text = line
        var bullet = ""
        if let item = text.range(of: "^[-*+]\\s+", options: .regularExpression) {
            text.removeSubrange(item)
            bullet = "\u{2022} "
        }
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        return (bullet, (try? AttributedString(markdown: text, options: options)) ?? AttributedString(text))
    }

    /// The name of the mark drawn before a link.
    static func mark(_ url: URL) -> String? {
        ArtifactLink.page(url) == nil ? ServiceMark.of(url) : ArtifactLink.mark
    }
}
