import SwiftUI

struct MarbleAvatar: View {
    let seed: String
    let place: Int
    let size: CGFloat

    var body: some View {
        let spec = MarbleSpec.make(seed: seed, place: place)
        Canvas { context, canvasSize in
            let side = min(canvasSize.width, canvasSize.height)
            guard side > 0 else { return }
            let viewScale = side / 80
            let blurRadius = 7 * spec.third.scale * viewScale

            context.fill(Path(CGRect(origin: .zero, size: canvasSize)), with: .color(spec.first.color))

            let firstPath = MarbleSpec.firstShape.applying(spec.transform(for: spec.second, viewScale: viewScale))
            context.drawLayer { layer in
                layer.addFilter(.blur(radius: blurRadius))
                layer.fill(firstPath, with: .color(spec.second.color))
            }

            let secondPath = MarbleSpec.secondShape.applying(spec.transform(for: spec.third, viewScale: viewScale))
            var overlay = context
            overlay.blendMode = .overlay
            overlay.drawLayer { layer in
                layer.addFilter(.blur(radius: blurRadius))
                layer.fill(secondPath, with: .color(spec.third.color))
            }
        }
        .frame(width: size, height: size)
        .clipShape(Circle())
        .accessibilityHidden(true)
    }
}

private struct MarbleElement: Sendable {
    let color: Color
    let x: CGFloat
    let y: CGFloat
    let scale: CGFloat
    let rotate: CGFloat
}

private struct MarbleSpec: Sendable {
    let first: MarbleElement
    let second: MarbleElement
    let third: MarbleElement

    private static let palettes: [[UInt32]] = [
        [0x00686C, 0x32C2B9, 0xEDECB3, 0xFAD928, 0xFF9915],
        [0x002C2B, 0xFF3D00, 0xFFBC11, 0x0A837F, 0x076461],
        [0x244242, 0x51BD9C, 0xA3E3B1, 0xFFE8B3, 0xFF2121],
        [0xA8AB9B, 0x172A38, 0xEC4B5D, 0xF48773, 0xE0C590],
    ]

    static let firstShape: Path = {
        var path = Path()
        path.move(to: CGPoint(x: 32.414, y: 59.35))
        path.addLine(to: CGPoint(x: 50.376, y: 70.5))
        path.addLine(to: CGPoint(x: 72.5, y: 70.5))
        path.addLine(to: CGPoint(x: 72.5, y: -0.5))
        path.addLine(to: CGPoint(x: 33.728, y: -0.5))
        path.addLine(to: CGPoint(x: 26.5, y: 13.381))
        path.addLine(to: CGPoint(x: 45.557, y: 40.461))
        path.closeSubpath()
        return path
    }()

    static let secondShape: Path = {
        var path = Path()
        path.move(to: CGPoint(x: 22.216, y: 24))
        path.addLine(to: CGPoint(x: 0, y: 46.75))
        path.addLine(to: CGPoint(x: 14.108, y: 84.879))
        path.addLine(to: CGPoint(x: 78, y: 86))
        path.addLine(to: CGPoint(x: 74.919, y: 26.724))
        path.addLine(to: CGPoint(x: 52.541, y: 30.729))
        path.addLine(to: CGPoint(x: 65.513, y: 50.915))
        path.addLine(to: CGPoint(x: 42.163, y: 78.310))
        path.addLine(to: CGPoint(x: 22.215, y: 24))
        path.closeSubpath()
        return path
    }()

    static func make(seed: String, place: Int) -> MarbleSpec {
        let count = palettes.count
        let palette = palettes[((place % count) + count) % count]
        let number = hash(seed)
        let elements = (0..<3).map { at -> MarbleElement in
            let offset = Int64(at)
            let partSeed = number * (offset + 1)
            let hex = palette[Int((number + offset) % Int64(palette.count))]
            return MarbleElement(
                color: color(hex: hex),
                x: CGFloat(unit(partSeed, range: 8, place: 1)),
                y: CGFloat(unit(partSeed, range: 8, place: 2)),
                scale: 1.2 + CGFloat(unit(partSeed, range: 4, place: 0)) / 10,
                rotate: CGFloat(unit(partSeed, range: 360, place: 1))
            )
        }
        return MarbleSpec(first: elements[0], second: elements[1], third: elements[2])
    }

    func transform(for element: MarbleElement, viewScale: CGFloat) -> CGAffineTransform {
        CGAffineTransform(scaleX: third.scale, y: third.scale)
            .concatenating(CGAffineTransform(translationX: -40, y: -40))
            .concatenating(CGAffineTransform(rotationAngle: element.rotate * .pi / 180))
            .concatenating(CGAffineTransform(translationX: 40 + element.x, y: 40 + element.y))
            .concatenating(CGAffineTransform(scaleX: viewScale, y: viewScale))
    }

    private static func hash(_ seed: String) -> Int64 {
        var sum: Int32 = 0
        for codeUnit in seed.utf16 {
            sum = ((sum &<< 5) &- sum) &+ Int32(codeUnit)
        }
        return abs(Int64(sum))
    }

    private static func unit(_ number: Int64, range: Int64, place: Int) -> Int64 {
        let value = number % range
        let divisor: Int64 =
            switch place {
            case 1: 10
            case 2: 100
            default: 1
            }
        return place != 0 && ((number / divisor) % 10) % 2 == 0 ? -value : value
    }

    private static func color(hex: UInt32) -> Color {
        Color(
            red: Double((hex >> 16) & 0xFF) / 255,
            green: Double((hex >> 8) & 0xFF) / 255,
            blue: Double(hex & 0xFF) / 255
        )
    }
}
