import SwiftUI
import UIKit

/// Lets a screen hand the keyboard to the composer, or take it away.
@MainActor
final class ComposerFocus: ObservableObject {
    fileprivate weak var field: PlaceholderTextView?
    /// The prompts this chat sent before are on show, to pick one again.
    @Published var recent = false

    func request() { field?.becomeFirstResponder() }
    /// Where the caret sits in the draft's wire text, in UTF-16 units.
    var caret: Int? { field?.wireCaret }
    /// Empties the field, words the keyboard is still composing too.
    func clear() { field?.text = "" }
}

/// The chat composer's text field: grows with its text to a few lines, then scrolls; draws the draft's chips as
/// unified rounded `NSTextAttachment` pills matching desktop while keeping cursor, selection and backspace atomic.
struct ComposerInput: View {
    @Environment(\.palette) private var palette
    @Environment(\.crew) private var crew
    @Environment(\.displayScale) private var scale
    @Binding var text: String
    var tokens: [TextToken] = []
    let placeholder: String
    var editable = true
    var focus: ComposerFocus?
    /// Takes the keyboard as soon as it shows, as a new chat's composer does.
    var focusOnShow = false
    var onFocus: (Bool) -> Void = { _ in }
    var attachments: [Attachment] = []
    var core: String?

    @State private var thumbs: [String: UIImage] = [:]

    static let minHeight: CGFloat = 44
    static let maxHeight: CGFloat = 160

    var body: some View {
        let imageKeys = attachments.filter { $0.kind == .image }.map {
            "\($0.id)|\($0.uri.absoluteString)|\($0.path ?? "")"
        }
        ComposerField(
            palette: palette, crew: crew, scale: scale, text: $text, tokens: tokens, placeholder: placeholder,
            editable: editable, focus: focus, focusOnShow: focusOnShow, onFocus: onFocus,
            attachments: attachments, thumbs: thumbs
        )
        .task(id: imageKeys) {
            for file in attachments where file.kind == .image && thumbs[file.id] == nil {
                var url: URL? = file.uri
                if file.onHostOnly, let path = file.path {
                    url = if let core { await HostFiles.shared.read(core: core, path: path) } else { nil }
                }
                guard let url else { continue }
                if let image = await Task.detached(operation: { UIImage.thumbnail(of: url, pixels: 96) }).value {
                    thumbs[file.id] = image
                }
            }
        }
    }
}

private struct ComposerField: UIViewRepresentable {
    let palette: Palette
    let crew: Crew?
    let scale: CGFloat
    @Binding var text: String
    var tokens: [TextToken]
    let placeholder: String
    var editable: Bool
    var focus: ComposerFocus?
    var focusOnShow: Bool
    var onFocus: (Bool) -> Void
    var attachments: [Attachment]
    var thumbs: [String: UIImage]

    private static let size: CGFloat = 14.5
    private static let line: CGFloat = 20

    func makeUIView(context: Context) -> UITextView {
        let field = PlaceholderTextView()
        field.delegate = context.coordinator
        field.backgroundColor = .clear
        field.textContainerInset = UIEdgeInsets(top: 9, left: 10, bottom: 4, right: 10)
        field.textContainer.lineFragmentPadding = 0
        field.isScrollEnabled = false
        field.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        field.accessibilityLabel = String(localized: "Message")
        field.focusOnShow = focusOnShow
        focus?.field = field
        return field
    }

    func updateUIView(_ field: UITextView, context: Context) {
        context.coordinator.parent = self
        let field = field as! PlaceholderTextView
        focus?.field = field
        if field.isEditable != editable {
            // Locking the field drops its keyboard, which reads the view graph; during this update that hangs the app.
            DispatchQueue.main.async { [coordinator = context.coordinator] in
                field.isEditable = coordinator.parent.editable
            }
        }
        field.tintColor = UIColor(palette.accent)
        field.keyboardAppearance = palette.isLight ? .light : .dark
        let base = attributes(UIColor(palette.ink))
        field.typingAttributes = base
        field.placeholder = NSAttributedString(string: placeholder, attributes: attributes(UIColor(palette.inkFaint)))
        let signature = drawSignature()
        let currentWire = field.wireText
        if currentWire != text || context.coordinator.drawnSignature != signature {
            let oldWireCaret = field.wireCaret
            let replaced = currentWire != text
            let next = styled(base: base)
            field.attributedText = next
            field.typingAttributes = base
            context.coordinator.drawnSignature = signature
            let nextLocation =
                replaced
                ? next.length
                : field.displayLocation(forWire: min(oldWireCaret, (text as NSString).length))
            field.selectedRange = NSRange(location: min(nextLocation, next.length), length: 0)
        }
        field.setNeedsDisplay()
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView field: UITextView, context: Context) -> CGSize? {
        let width = proposal.width ?? field.bounds.width
        guard width > 0 else { return nil }
        let fitted = field.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
        let placeholderHeight = (field as! PlaceholderTextView).placeholderHeight(width: width)
        let natural = max(ComposerInput.minHeight, text.isEmpty ? placeholderHeight : fitted)
        let scrolls = natural > ComposerInput.maxHeight
        if field.isScrollEnabled != scrolls { DispatchQueue.main.async { field.isScrollEnabled = scrolls } }
        return CGSize(width: width, height: min(natural, ComposerInput.maxHeight))
    }

    func makeCoordinator() -> Coordinator { Coordinator(parent: self) }

    fileprivate struct DrawSignature: Equatable {
        let tokens: [TextToken]
        let thumbIds: [String]
        let palette: Palette
        let scale: CGFloat
    }

    private func drawSignature() -> DrawSignature {
        DrawSignature(tokens: tokens, thumbIds: thumbs.keys.sorted(), palette: palette, scale: scale)
    }

    private func attributes(_ color: UIColor) -> [NSAttributedString.Key: Any] {
        let style = NSMutableParagraphStyle()
        style.minimumLineHeight = Self.line
        style.maximumLineHeight = Self.line
        let font = UIFont(name: "Figtree-Regular", size: Self.size) ?? .systemFont(ofSize: Self.size)
        return [
            .font: font, .foregroundColor: color, .paragraphStyle: style,
            .baselineOffset: (Self.line - font.lineHeight) / 4,
        ]
    }

    private func thumbnail(for tokenId: String) -> UIImage? {
        guard tokenId.hasPrefix(Mentions.image) else { return nil }
        let suffix = String(tokenId.dropFirst(Mentions.image.count))
        if let direct = thumbs[suffix] { return direct }
        if let number = Int(suffix), number >= 1, number <= attachments.count {
            return thumbs[attachments[number - 1].id]
        }
        return nil
    }

    @MainActor
    private func styled(base: [NSAttributedString.Key: Any]) -> NSAttributedString {
        guard !tokens.isEmpty, !text.isEmpty else {
            return NSAttributedString(string: text, attributes: base)
        }
        let raw = text as NSString
        let length = raw.length
        let sorted = tokens.sorted { $0.start < $1.start }
        let result = NSMutableAttributedString()
        var cursor = 0
        for token in sorted {
            let start = max(cursor, min(token.start, length))
            let end = max(start, min(token.end, length))
            guard end > start else { continue }
            if start > cursor {
                result.append(
                    NSAttributedString(
                        string: raw.substring(with: NSRange(location: cursor, length: start - cursor)), attributes: base
                    ))
            }
            let wire = raw.substring(with: NSRange(location: start, length: end - start))
            let (key, title) = PillWords.words(tokenId: token.id, label: token.label ?? wire)
            let agent =
                token.id.hasPrefix(Mentions.agent) ? crew?.agent(String(token.id.dropFirst(Mentions.agent.count))) : nil
            let spec = InlinePillImage.Spec(
                key: key, title: title, icon: PillWords.icon(forTokenId: token.id),
                agent: agent, thumbnail: thumbnail(for: token.id), palette: palette, scale: scale
            )
            if let image = InlinePillImage.render(spec) {
                let attachment = PillAttachment(wire: wire, token: token)
                attachment.image = image
                attachment.bounds = CGRect(x: 0, y: -4, width: image.size.width, height: image.size.height)
                let piece = NSMutableAttributedString(attachment: attachment)
                piece.addAttributes(base, range: NSRange(location: 0, length: piece.length))
                result.append(piece)
            } else {
                var fallback = base
                fallback[.backgroundColor] = UIColor(palette.active)
                result.append(NSAttributedString(string: wire, attributes: fallback))
            }
            cursor = end
        }
        if cursor < length {
            result.append(
                NSAttributedString(
                    string: raw.substring(with: NSRange(location: cursor, length: length - cursor)), attributes: base))
        }
        return result
    }

    final class Coordinator: NSObject, UITextViewDelegate {
        var parent: ComposerField
        var drawnSignature: DrawSignature?

        init(parent: ComposerField) { self.parent = parent }

        func textViewDidChange(_ field: UITextView) {
            if field.markedTextRange != nil { return }
            let view = field as! PlaceholderTextView
            let wire = view.wireText
            parent.text = wire
            field.typingAttributes = parent.attributes(UIColor(parent.palette.ink))
            field.setNeedsDisplay()
        }

        func textViewDidChangeSelection(_ field: UITextView) {
            field.typingAttributes = parent.attributes(UIColor(parent.palette.ink))
        }

        func textViewDidBeginEditing(_ field: UITextView) { parent.onFocus(true) }
        func textViewDidEndEditing(_ field: UITextView) {
            let view = field as! PlaceholderTextView
            if view.wireText != parent.text { textViewDidChange(field) }
            parent.onFocus(false)
        }
    }
}

private final class PillAttachment: NSTextAttachment {
    let wire: String
    let token: TextToken

    init(wire: String, token: TextToken) {
        self.wire = wire
        self.token = token
        super.init(data: nil, ofType: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }
}

/// A text view that draws its placeholder while it is empty and maps inline `PillAttachment`s to/from wire text.
private final class PlaceholderTextView: UITextView {
    var placeholder: NSAttributedString?
    var focusOnShow = false

    var wireText: String {
        Self.wireString(from: attributedText, in: NSRange(location: 0, length: attributedText.length))
    }

    var wireCaret: Int {
        wireOffset(forDisplay: selectedRange.location)
    }

    func wireOffset(forDisplay location: Int) -> Int {
        let clamped = max(0, min(location, attributedText.length))
        var offset = 0
        attributedText.enumerateAttribute(.attachment, in: NSRange(location: 0, length: clamped)) { value, range, _ in
            if let pill = value as? PillAttachment {
                offset += (pill.wire as NSString).length
            } else {
                offset += range.length
            }
        }
        return offset
    }

    func displayLocation(forWire target: Int) -> Int {
        var wire = 0
        var display = 0
        attributedText.enumerateAttribute(.attachment, in: NSRange(location: 0, length: attributedText.length)) {
            value, range, stop in
            if let pill = value as? PillAttachment {
                let len = (pill.wire as NSString).length
                if wire + len > target {
                    display = range.location + (target > wire ? range.length : 0)
                    stop.pointee = true
                    return
                }
                wire += len
                display = range.location + range.length
            } else {
                if wire + range.length >= target {
                    display = range.location + (target - wire)
                    stop.pointee = true
                    return
                }
                wire += range.length
                display = range.location + range.length
            }
        }
        return display
    }

    private static func wireString(from attributed: NSAttributedString, in range: NSRange) -> String {
        guard range.length > 0 else { return "" }
        let raw = attributed.string as NSString
        var out = ""
        attributed.enumerateAttribute(.attachment, in: range) { value, subrange, _ in
            if let pill = value as? PillAttachment {
                out += pill.wire
            } else {
                out += raw.substring(with: subrange)
            }
        }
        return out
    }

    override func copy(_ sender: Any?) {
        guard selectedRange.length > 0 else {
            super.copy(sender)
            return
        }
        UIPasteboard.general.string = Self.wireString(from: attributedText, in: selectedRange)
    }

    override func cut(_ sender: Any?) {
        guard selectedRange.length > 0 else {
            super.cut(sender)
            return
        }
        UIPasteboard.general.string = Self.wireString(from: attributedText, in: selectedRange)
        let mutable = NSMutableAttributedString(attributedString: attributedText)
        let location = selectedRange.location
        mutable.deleteCharacters(in: selectedRange)
        attributedText = mutable
        selectedRange = NSRange(location: location, length: 0)
        delegate?.textViewDidChange?(self)
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        guard window != nil, focusOnShow else { return }
        focusOnShow = false
        becomeFirstResponder()
    }

    func placeholderHeight(width: CGFloat) -> CGFloat {
        guard let placeholder else { return 0 }
        let inner = width - textContainerInset.left - textContainerInset.right
        let height = placeholder.boundingRect(
            with: CGSize(width: inner, height: .greatestFiniteMagnitude), options: .usesLineFragmentOrigin, context: nil
        ).height
        return ceil(height) + textContainerInset.top + textContainerInset.bottom
    }

    override func draw(_ rect: CGRect) {
        super.draw(rect)
        guard attributedText.length == 0, let placeholder else { return }
        let inner = bounds.inset(by: textContainerInset)
        placeholder.draw(with: inner, options: .usesLineFragmentOrigin, context: nil)
    }
}
