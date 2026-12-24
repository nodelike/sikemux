import SwiftUI

extension Text {
    /// Words that can hold a name somebody else chose: looked up like any other, but never read as Markdown.
    init(phrase: String) {
        self.init(verbatim: Bundle.main.localizedString(forKey: phrase, value: phrase, table: nil))
    }
}
