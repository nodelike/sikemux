import AppKit
import SwiftUI

extension View {
    /// A plain button that shows the pointing hand while hovered.
    func plainButton() -> some View {
        buttonStyle(.plain).pointerCursor()
    }

    /// Shows the pointing hand over this view while it is enabled.
    func pointerCursor(_ active: Bool = true) -> some View {
        modifier(PointerCursor(active: active))
    }
}

private struct PointerCursor: ViewModifier {
    let active: Bool
    @Environment(\.isEnabled) private var enabled

    func body(content: Content) -> some View {
        content.background(PointerArea(active: active && enabled))
    }
}

/// The island's app is never frontmost, so cursor rects and `cursorUpdate` never reach it.
/// An always-active tracking area sets the cursor itself instead.
private struct PointerArea: NSViewRepresentable {
    let active: Bool

    func makeNSView(context: Context) -> PointerAreaView { PointerAreaView() }

    func updateNSView(_ view: PointerAreaView, context: Context) {
        view.active = active
    }

    static func dismantleNSView(_ view: PointerAreaView, coordinator: ()) {
        view.leave()
    }
}

final class PointerAreaView: NSView {
    /// Hovered areas across the island, so leaving one area for a neighbour never flashes the arrow.
    private static var hovered = 0
    private var hovering = false

    var active = true {
        didSet { if active != oldValue { syncWithMouse() } }
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        addTrackingArea(NSTrackingArea(
            rect: .zero,
            options: [.mouseEnteredAndExited, .mouseMoved, .activeAlways, .inVisibleRect],
            owner: self
        ))
    }

    required init?(coder: NSCoder) { fatalError() }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func mouseEntered(with event: NSEvent) { enter() }
    override func mouseMoved(with event: NSEvent) { if hovering { NSCursor.pointingHand.set() } }
    override func mouseExited(with event: NSEvent) { leave() }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        syncWithMouse()
    }

    override func viewWillMove(toWindow newWindow: NSWindow?) {
        if newWindow == nil { leave() }
        super.viewWillMove(toWindow: newWindow)
    }

    override func viewDidHide() {
        super.viewDidHide()
        leave()
    }

    /// Catches the pointer already resting here when the view appears or turns on.
    private func syncWithMouse() {
        guard active, let window, !isHiddenOrHasHiddenAncestor else { return leave() }
        let point = convert(window.mouseLocationOutsideOfEventStream, from: nil)
        if visibleRect.contains(point) { enter() } else { leave() }
    }

    private func enter() {
        guard active else { return }
        if !hovering {
            hovering = true
            Self.hovered += 1
        }
        NSCursor.pointingHand.set()
    }

    func leave() {
        guard hovering else { return }
        hovering = false
        Self.hovered -= 1
        if Self.hovered == 0 { NSCursor.arrow.set() }
    }
}
