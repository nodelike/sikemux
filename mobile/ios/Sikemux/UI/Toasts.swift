import SwiftUI
import UIKit

/// One line at the bottom of the app saying what just happened, whichever screen is up.
@MainActor @Observable
final class Toasts {
    static let shared = Toasts()

    struct Line: Equatable {
        let text: String
        /// Something went as asked, so it gets a check.
        let done: Bool
    }

    private(set) var current: Line?
    @ObservationIgnored private var clearing: Task<Void, Never>?

    func show(_ text: String, done: Bool = true) {
        current = Line(text: text, done: done)
        UIAccessibility.post(notification: .announcement, argument: text)
        clearing?.cancel()
        clearing = Task {
            try? await Task.sleep(for: .milliseconds(2400))
            if !Task.isCancelled { current = nil }
        }
    }
}

private struct ToastLine: ViewModifier {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still

    func body(content: Content) -> some View {
        let line = Toasts.shared.current
        let shape = RoundedRectangle(cornerRadius: Radius.card, style: .continuous)
        content
            .overlay(alignment: .bottom) {
                if let line {
                    HStack(spacing: 10) {
                        if line.done {
                            IconView(icon: Icons.circleCheck, size: 17).foregroundStyle(palette.live)
                        }
                        Text(verbatim: line.text)
                            .font(Theme.ui(14))
                            .lineSpacing(2)
                            .foregroundStyle(palette.ink)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, 11)
                    .background(shape.fill(palette.raised))
                    .overlay(shape.strokeBorder(palette.borderStrong, lineWidth: 1))
                    .shadow(color: .black.opacity(0.35), radius: 20, y: 10)
                    .padding(.horizontal, 24)
                    .padding(.bottom, 76)
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
                    .transition(.opacity)
                }
            }
            .animation(still ? nil : .easeOut(duration: 0.16), value: line)
    }
}

extension View {
    /// Where the app's toasts are drawn; the root does this once.
    func showsToasts() -> some View { modifier(ToastLine()) }
}
