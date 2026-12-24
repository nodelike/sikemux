@preconcurrency import AVFoundation
import SwiftUI

/// The camera, reading a server's QR code. Codes that are not a Sikemux server's are said to be so and passed over.
struct QRScanScreen: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL
    let onFound: (ServerInvite) -> Void
    @State private var camera = QRCamera()
    @State private var refused = false
    @State private var stranger = false
    @State private var clearing: Task<Void, Never>?

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            CameraPicture(session: camera.session).ignoresSafeArea().accessibilityHidden(true)
            VStack(spacing: 0) {
                Nav("Scan QR code", back: "Back", onBack: { dismiss() })
                Spacer()
                Viewfinder().frame(width: 236, height: 236)
                Text(caption)
                    .font(Theme.ui(15))
                    .foregroundStyle(.white.opacity(0.85))
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: 280, minHeight: 44, alignment: .top)
                    .padding(.top, 30)
                if refused {
                    ActionButton("Open Settings") {
                        if let settings = URL(string: UIApplication.openSettingsURLString) { openURL(settings) }
                    }
                    .fixedSize()
                    .padding(.top, 16)
                }
                Spacer()
                Spacer()
            }
        }
        .environment(\.palette, .standard)
        .preferredColorScheme(.dark)
        .task { await scan() }
        .onDisappear { camera.stop() }
    }

    private var caption: LocalizedStringKey {
        if refused { return "Sikemux needs the camera to scan a code." }
        return stranger
            ? "That isn't a Sikemux server's code." : "Point at the QR code on your company's Sikemux page"
    }

    private func scan() async {
        guard await AVCaptureDevice.requestAccess(for: .video) else {
            refused = true
            return
        }
        camera.start()
        for await text in camera.codes {
            if let invite = ServerInviteLink.parse(text) {
                camera.stop()
                Haptics.success()
                return onFound(invite)
            }
            if !stranger { Haptics.warning() }
            stranger = true
            clearing?.cancel()
            clearing = Task {
                try? await Task.sleep(for: .seconds(2))
                if !Task.isCancelled { stranger = false }
            }
        }
    }
}

/// Four corners around where the code goes.
private struct Viewfinder: View {
    var body: some View {
        Corners(length: 34, radius: 16)
            .stroke(.white, style: StrokeStyle(lineWidth: 3, lineCap: .round))
            .accessibilityHidden(true)
    }

    private struct Corners: Shape {
        let length: CGFloat
        let radius: CGFloat

        func path(in rect: CGRect) -> Path {
            var path = Path()
            for turn in 0..<4 {
                var corner = Path()
                corner.move(to: CGPoint(x: 0, y: length))
                corner.addLine(to: CGPoint(x: 0, y: radius))
                corner.addArc(
                    center: CGPoint(x: radius, y: radius), radius: radius, startAngle: .degrees(180),
                    endAngle: .degrees(270), clockwise: false)
                corner.addLine(to: CGPoint(x: length, y: 0))
                let around = CGAffineTransform(translationX: rect.midX, y: rect.midY)
                    .rotated(by: .pi / 2 * CGFloat(turn))
                    .translatedBy(x: -rect.width / 2, y: -rect.height / 2)
                path.addPath(corner, transform: around)
            }
            return path
        }
    }
}

private struct CameraPicture: UIViewRepresentable {
    let session: AVCaptureSession

    final class Layered: UIView {
        override static var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
    }

    func makeUIView(context: Context) -> Layered {
        let view = Layered()
        if let layer = view.layer as? AVCaptureVideoPreviewLayer {
            layer.session = session
            layer.videoGravity = .resizeAspectFill
        }
        return view
    }

    func updateUIView(_ view: Layered, context: Context) {}
}

/// Starting and stopping a capture session blocks, so every touch of it is on its own queue.
private final class QRCamera: NSObject, AVCaptureMetadataOutputObjectsDelegate, @unchecked Sendable {
    let session = AVCaptureSession()
    let codes: AsyncStream<String>
    private let found: AsyncStream<String>.Continuation
    private let queue = DispatchQueue(label: "com.nodelike.sikemux.qr")

    override init() {
        (codes, found) = AsyncStream.makeStream(bufferingPolicy: .bufferingNewest(1))
        super.init()
    }

    func start() {
        queue.async { [self] in
            if session.inputs.isEmpty {
                guard let camera = AVCaptureDevice.default(for: .video),
                    let input = try? AVCaptureDeviceInput(device: camera), session.canAddInput(input)
                else { return }
                let output = AVCaptureMetadataOutput()
                session.addInput(input)
                guard session.canAddOutput(output) else { return }
                session.addOutput(output)
                output.setMetadataObjectsDelegate(self, queue: queue)
                output.metadataObjectTypes = [.qr]
            }
            session.startRunning()
        }
    }

    func stop() {
        queue.async { [self] in
            if session.isRunning { session.stopRunning() }
        }
    }

    func metadataOutput(
        _ output: AVCaptureMetadataOutput, didOutput objects: [AVMetadataObject], from connection: AVCaptureConnection
    ) {
        for case let code as AVMetadataMachineReadableCodeObject in objects {
            if let text = code.stringValue { found.yield(text) }
        }
    }
}
