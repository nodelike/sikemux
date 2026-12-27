import UIKit

/// Fades a scroll view out where it runs on past its top or bottom edge, and leaves an end it has reached crisp.
/// The mask of the view the scroll view fills, so it holds still while the content moves and slides with the keyboard.
final class EdgeFade: UIView {
    private static let reach: CGFloat = 20

    override class var layerClass: AnyClass { CAGradientLayer.self }

    func follow(_ scroll: UIScrollView, in view: UIView) {
        let height = view.bounds.height
        guard height > 0, let gradient = layer as? CAGradientLayer else { return }
        let inset = scroll.adjustedContentInset
        let above = shown(scroll.contentOffset.y + inset.top)
        let below = shown(
            scroll.contentSize.height + inset.bottom - scroll.bounds.height - scroll.contentOffset.y)
        if frame != view.bounds { frame = view.bounds }
        gradient.colors = [1 - above / Self.reach, 1, 1, 1 - below / Self.reach].map {
            UIColor(white: 0, alpha: $0).cgColor
        }
        gradient.locations = [0, above / height, 1 - below / height, 1].map { NSNumber(value: Double($0)) }
        if view.mask !== self { view.mask = self }
    }

    private func shown(_ hidden: CGFloat) -> CGFloat { min(max(hidden, 0), Self.reach) }
}
