import SwiftUI

/// A host browser tab drawn to fill the height, so a desktop page reads at once: dragging sideways pans across it,
/// dragging up or down scrolls the page, pinching zooms out to the whole width, and a tap clicks where it lands.
struct BrowserLiveViewport: View {
    @Environment(\.palette) private var palette
    let frame: BrowserFrameData
    let image: UIImage
    let send: (BrowserStreamInput) -> Void

    @State private var zoom: CGFloat = 1
    @State private var pinchFrom: CGFloat?
    @State private var origin: CGPoint?
    @State private var dragFrom: CGPoint?
    @State private var panning: Bool?
    @State private var tapPoint: CGPoint?
    @State private var tapClear: Task<Void, Never>?

    var body: some View {
        GeometryReader { geo in
            let box = geo.size
            let scale = scale(in: box)
            let size = CGSize(width: page.width * scale, height: page.height * scale)
            let at = clamped(origin ?? centered(size, box), size: size, box: box)
            ZStack(alignment: .topLeading) {
                palette.sunken
                Image(uiImage: image)
                    .resizable()
                    .interpolation(.high)
                    .frame(width: size.width, height: size.height)
                    .offset(x: at.x, y: at.y)
                if let tapPoint {
                    Circle()
                        .fill(palette.accent.opacity(0.24))
                        .overlay(Circle().strokeBorder(palette.accent, lineWidth: 2))
                        .frame(width: 40, height: 40)
                        .position(tapPoint)
                        .allowsHitTesting(false)
                }
            }
            .frame(width: box.width, height: box.height, alignment: .topLeading)
            .clipped()
            .contentShape(Rectangle())
            .gesture(
                SpatialTapGesture().onEnded { value in
                    let point = pagePoint(value.location, at: at, scale: scale)
                    flash(value.location)
                    Haptics.select()
                    send(.tap(.init(x: point.x, y: point.y, clicks: 1)))
                }
            )
            .simultaneousGesture(drag(box: box, size: size, at: at, scale: scale))
            .simultaneousGesture(
                MagnificationGesture()
                    .onChanged { value in
                        let from = pinchFrom ?? zoom
                        pinchFrom = from
                        zoom = min(maxZoom, max(minZoom(in: box), from * value))
                    }
                    .onEnded { _ in
                        pinchFrom = nil
                        origin = clamped(at, size: sized(box), box: box)
                    }
            )
        }
    }

    private var page: CGSize {
        CGSize(width: CGFloat(max(1, frame.viewportWidth)), height: CGFloat(max(1, frame.viewportHeight)))
    }

    private let maxZoom: CGFloat = 3

    /// Zoom 1 fills the height; the least zoom shows the whole page.
    private func scale(in box: CGSize) -> CGFloat { box.height / page.height * zoom }

    private func minZoom(in box: CGSize) -> CGFloat {
        min(1, (box.width / page.width) / (box.height / page.height))
    }

    private func sized(_ box: CGSize) -> CGSize {
        let scale = scale(in: box)
        return CGSize(width: page.width * scale, height: page.height * scale)
    }

    /// Desktop pages center their content, so a page wider than the screen opens on its middle.
    private func centered(_ size: CGSize, _ box: CGSize) -> CGPoint {
        CGPoint(x: (box.width - size.width) / 2, y: 0)
    }

    private func clamped(_ point: CGPoint, size: CGSize, box: CGSize) -> CGPoint {
        func axis(_ value: CGFloat, _ content: CGFloat, _ room: CGFloat) -> CGFloat {
            content <= room ? (room - content) / 2 : min(0, max(room - content, value))
        }
        return CGPoint(x: axis(point.x, size.width, box.width), y: axis(point.y, size.height, box.height))
    }

    private func drag(box: CGSize, size: CGSize, at: CGPoint, scale: CGFloat) -> some Gesture {
        DragGesture(minimumDistance: 6)
            .onChanged { value in
                let move = value.translation
                if panning == nil {
                    let sideways = abs(move.width) > abs(move.height)
                    panning = (sideways && size.width > box.width) || (!sideways && size.height > box.height + 1)
                    dragFrom = at
                }
                guard panning == true, let from = dragFrom else { return }
                origin = clamped(
                    CGPoint(x: from.x + move.width, y: from.y + move.height), size: size, box: box)
            }
            .onEnded { value in
                defer {
                    panning = nil
                    dragFrom = nil
                }
                guard panning == false else { return }
                let point = pagePoint(value.startLocation, at: at, scale: scale)
                send(
                    .scroll(
                        .init(
                            x: point.x, y: point.y,
                            deltaX: 0,
                            deltaY: Double(-value.translation.height / scale))))
            }
    }

    private func pagePoint(_ point: CGPoint, at: CGPoint, scale: CGFloat) -> (x: Double, y: Double) {
        let x = min(page.width, max(0, (point.x - at.x) / scale))
        let y = min(page.height, max(0, (point.y - at.y) / scale))
        return (Double(x), Double(y))
    }

    private func flash(_ point: CGPoint) {
        tapClear?.cancel()
        tapPoint = point
        tapClear = Task {
            try? await Task.sleep(for: .milliseconds(380))
            if !Task.isCancelled { tapPoint = nil }
        }
    }
}
