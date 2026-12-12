import SikemuxCore
import SwiftUI
import UIKit

struct CloseAgentTarget: Equatable, Sendable {
    let rowKey: String
    let core: String
    let displayCore: String
    let agentId: String
    let displayName: String
    let detailLabel: String?
    let hostName: String

    var confirmTitle: String {
        String(localized: "Close \(displayName)?")
    }

    var confirmBody: String {
        if let detailLabel {
            return String(localized: "\(detailLabel) stops if running and closes on \(hostName).")
        }
        return String(localized: "\(displayName) stops if running and closes on \(hostName).")
    }

    @MainActor
    static func forAgent(
        rowKey: String, core: String, hostName: String, full: Bool, stale: Bool, agent: AgentShown
    ) -> CloseAgentTarget? {
        guard agent.chief != true, full, !stale, Hub.shared.live(core).connection != nil else { return nil }
        let labels = formatLabels(name: agent.name, title: agent.title)
        return CloseAgentTarget(
            rowKey: rowKey, core: core, displayCore: core, agentId: agent.agentId,
            displayName: labels.display, detailLabel: labels.detail, hostName: hostName)
    }

    @MainActor
    static func forWorker(
        rowKey: String, displayCore: String, worker: RemoteAgent
    ) -> CloseAgentTarget? {
        guard worker.chief != true, worker.reachable else { return nil }
        guard let device = Hub.shared.device(worker.hostId), device.access == .full else { return nil }
        guard Hub.shared.live(worker.hostId).connection != nil else { return nil }
        let labels = formatLabels(name: worker.name, title: worker.title)
        return CloseAgentTarget(
            rowKey: rowKey, core: worker.hostId, displayCore: displayCore, agentId: worker.agentId,
            displayName: labels.display, detailLabel: labels.detail, hostName: device.displayName)
    }

    private static func formatLabels(name: String?, title: String?) -> (display: String, detail: String?) {
        let trimmedName = name?.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedTitle = title?.trimmingCharacters(in: .whitespacesAndNewlines)
        if let trimmedName, !trimmedName.isEmpty {
            let handle = trimmedName.hasPrefix("@") ? trimmedName : "@\(trimmedName)"
            let detail = trimmedTitle.flatMap { value -> String? in
                guard !value.isEmpty else { return nil }
                if value.caseInsensitiveCompare(trimmedName) == .orderedSame
                    || value.caseInsensitiveCompare(handle) == .orderedSame
                {
                    return nil
                }
                return value
            }
            return (handle, detail)
        }
        if let trimmedTitle, !trimmedTitle.isEmpty {
            return (trimmedTitle, nil)
        }
        return (String(localized: "this agent"), nil)
    }
}

enum CloseAgentAction {
    @MainActor
    static func perform(_ target: CloseAgentTarget) {
        guard let connection = Hub.shared.live(target.core).connection else {
            Haptics.failure()
            AwayNote.shown.offer(
                AwayNote(text: String(localized: "Not connected to \(target.hostName)."), failed: true))
            return
        }
        var overlays: [HostOverlayHandle] = [
            Hub.shared.applyOverlay(core: target.core) { removeAgent($0, agentId: target.agentId) }
        ]
        if target.displayCore != target.core {
            overlays.append(
                Hub.shared.applyOverlay(core: target.displayCore) { removeAgent($0, agentId: target.agentId) })
        }
        AwayNote.shown.offer(AwayNote(text: String(localized: "Closed \(target.displayName)")))
        let settledOverlays = overlays
        Task {
            do {
                _ = try await connection.call(PhoneCall.CloseChat.self, AgentParams(agentId: target.agentId))
                for overlay in settledOverlays { overlay.settle() }
            } catch {
                for overlay in settledOverlays { overlay.rollback() }
                Haptics.failure()
                AwayNote.shown.offer(AwayNote(text: problem(error), failed: true))
            }
        }
    }

    private static func removeAgent(_ view: DeviceView, agentId: String) -> DeviceView {
        let nextAgents = view.inbox.agents.filter { $0.agentId != agentId }
        let nextRemote = view.inbox.remoteAgents.filter { $0.agentId != agentId }
        let nextChats = view.chats.filter { $0.agentId != agentId }
        guard
            nextAgents.count != view.inbox.agents.count
                || nextRemote.count != view.inbox.remoteAgents.count
                || nextChats.count != view.chats.count
        else { return view }
        var next = view
        next.inbox.agents = nextAgents
        next.inbox.remoteAgents = nextRemote
        next.chats = nextChats
        return next
    }
}

struct CloseAgentConfirmSheet: View {
    @Environment(\.palette) private var palette
    let target: CloseAgentTarget
    let onCancel: () -> Void
    let onConfirm: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(target.confirmTitle)
                .font(Theme.ui(17, .semibold))
                .tracking(-0.35)
                .foregroundStyle(palette.ink)
                .lineLimit(2)
                .padding(.horizontal, 4)
            Text(target.confirmBody)
                .font(Theme.ui(14))
                .lineSpacing(3)
                .foregroundStyle(palette.tertiary)
                .padding(.horizontal, 4)
                .padding(.bottom, 6)
            ActionButton("Close", kind: .danger, icon: Icons.close, action: onConfirm)
            ActionButton("Cancel", action: onCancel)
        }
        .padding(.bottom, 4)
    }
}

struct SwipeToCloseRow<Content: View>: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    let rowKey: String
    let enabled: Bool
    let revealed: Bool
    let onRevealChange: (Bool) -> Void
    let onRequestClose: () -> Void
    @ViewBuilder let content: () -> Content

    @State private var offset: CGFloat = 0
    @State private var dragStart: CGFloat = 0
    @State private var dragging = false
    @State private var armed = false
    @State private var rowWidth: CGFloat = 0

    private static var revealWidth: CGFloat { 76 }
    private static var fullSwipeVelocity: CGFloat { -900 }
    private static var revealVelocity: CGFloat { -420 }

    private var confirmThreshold: CGFloat {
        min(max(rowWidth * 0.34, 108), 156)
    }

    private var maxPull: CGFloat {
        min(confirmThreshold + 36, max(rowWidth, confirmThreshold))
    }

    var body: some View {
        if enabled {
            swipeableBody
        } else {
            content()
        }
    }

    private var swipeableBody: some View {
        let pulled = max(0, -offset)
        let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
        let progress = min(1, pulled / Self.revealWidth)

        return ZStack(alignment: .trailing) {
            if pulled > 0.5 {
                Button {
                    Haptics.tap()
                    onRequestClose()
                } label: {
                    ZStack {
                        shape.fill(palette.danger.opacity(0.86 + 0.14 * progress))
                        IconView(icon: Icons.close, size: 17)
                            .foregroundStyle(.white)
                            .opacity(min(1, pulled / (Self.revealWidth * 0.5)))
                            .scaleEffect(armed ? 1.12 : 0.88 + 0.12 * progress)
                            .animation(still ? nil : .snappy(duration: 0.16), value: armed)
                    }
                    .frame(width: pulled)
                    .frame(maxHeight: .infinity)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Close agent")
            }

            content()
                .overlay {
                    if revealed && !dragging {
                        Color.clear
                            .contentShape(Rectangle())
                            .onTapGesture { onRevealChange(false) }
                    }
                }
                .offset(x: offset)
        }
        .clipShape(shape)
        .onGeometryChange(for: CGFloat.self) {
            $0.size.width
        } action: {
            rowWidth = $0
        }
        .modifier(
            SwipeLeftGestureModifier(
                currentOffset: { offset },
                onStart: handleStart,
                onChange: handleChange,
                onEnd: handleEnd)
        )
        .onChange(of: revealed) { _, isRevealed in
            guard !dragging else { return }
            let target = isRevealed ? -Self.revealWidth : 0
            guard abs(offset - target) > 0.5 else { return }
            withAnimation(still ? nil : .snappy(duration: 0.24, extraBounce: 0)) {
                offset = target
            }
        }
    }

    private func handleStart() {
        dragging = true
        dragStart = offset
        onRevealChange(true)
    }

    private func handleChange(_ translationX: CGFloat) {
        let next = min(0, max(-maxPull, dragStart + translationX))
        offset = next
        let crossed = -next >= confirmThreshold
        if crossed && !armed {
            armed = true
            Haptics.warning()
        } else if !crossed && armed {
            armed = false
        }
    }

    private func handleEnd(_ velocityX: CGFloat) {
        dragging = false
        armed = false
        let pulled = -offset
        let pastConfirm =
            pulled >= confirmThreshold
            || (pulled >= Self.revealWidth * 0.7 && velocityX <= Self.fullSwipeVelocity)
        let pastReveal =
            pulled >= Self.revealWidth * 0.45
            || (pulled >= Self.revealWidth * 0.2 && velocityX <= Self.revealVelocity)

        if pastConfirm {
            withAnimation(still ? nil : .snappy(duration: 0.24, extraBounce: 0)) {
                offset = -Self.revealWidth
            }
            onRequestClose()
        } else if pastReveal {
            onRevealChange(true)
            withAnimation(still ? nil : .snappy(duration: 0.24, extraBounce: 0)) {
                offset = -Self.revealWidth
            }
        } else {
            onRevealChange(false)
            withAnimation(still ? nil : .snappy(duration: 0.24, extraBounce: 0)) {
                offset = 0
            }
        }
    }
}

private struct SwipeLeftGestureModifier: ViewModifier {
    let currentOffset: () -> CGFloat
    let onStart: () -> Void
    let onChange: (CGFloat) -> Void
    let onEnd: (CGFloat) -> Void
    @State private var started = false

    func body(content: Content) -> some View {
        if #available(iOS 18, *) {
            // UIKit pan recognizer gates on horizontal velocity so vertical ScrollView keeps working smoothly.
            content.gesture(
                SwipeLeftPanRecognizer(
                    currentOffset: currentOffset,
                    onStart: onStart,
                    onChange: onChange,
                    onEnd: onEnd))
        } else {
            content.simultaneousGesture(
                DragGesture(minimumDistance: 12)
                    .onChanged { value in
                        let dx = value.translation.width
                        let dy = value.translation.height
                        if !started {
                            guard abs(dx) > abs(dy) * 1.15, dx < 0 || currentOffset() < -1 else { return }
                            started = true
                            onStart()
                        }
                        onChange(dx)
                    }
                    .onEnded { value in
                        guard started else { return }
                        started = false
                        onEnd(value.velocity.width)
                    })
        }
    }
}

@available(iOS 18, *)
private struct SwipeLeftPanRecognizer: UIGestureRecognizerRepresentable {
    let currentOffset: () -> CGFloat
    let onStart: () -> Void
    let onChange: (CGFloat) -> Void
    let onEnd: (CGFloat) -> Void

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator {
        Coordinator(currentOffset: currentOffset)
    }

    func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
        let recognizer = UIPanGestureRecognizer()
        recognizer.cancelsTouchesInView = true
        recognizer.delegate = context.coordinator
        return recognizer
    }

    func updateUIGestureRecognizer(_ recognizer: UIPanGestureRecognizer, context: Context) {
        context.coordinator.currentOffset = currentOffset
    }

    func handleUIGestureRecognizerAction(_ recognizer: UIPanGestureRecognizer, context: Context) {
        let translation = recognizer.translation(in: recognizer.view)
        switch recognizer.state {
        case .began:
            onStart()
            onChange(translation.x)
        case .changed:
            onChange(translation.x)
        case .ended, .cancelled, .failed:
            let velocity = recognizer.velocity(in: recognizer.view).x
            onEnd(velocity)
        default:
            break
        }
    }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        var currentOffset: () -> CGFloat

        init(currentOffset: @escaping () -> CGFloat) {
            self.currentOffset = currentOffset
        }

        func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
            guard let pan = gestureRecognizer as? UIPanGestureRecognizer else { return false }
            let velocity = pan.velocity(in: pan.view)
            guard abs(velocity.x) > abs(velocity.y) * 1.15 else { return false }
            return velocity.x < 0 || currentOffset() < -1
        }

        func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            false
        }
    }
}
