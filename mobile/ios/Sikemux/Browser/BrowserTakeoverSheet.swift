import SwiftUI

struct BrowserTakeoverSheet: View {
    @Environment(\.palette) private var palette
    let core: String
    let tab: CallTab
    let askerName: String
    let onClose: () -> Void
    let onHandBackDone: () -> Void

    @State private var controller: BrowserStreamController?
    @State private var scrollMode = false
    @State private var keyboardOpen = false
    @State private var typedText = ""
    @State private var zoomScale: CGFloat = 1
    @State private var panOffset: CGSize = .zero
    @State private var tapPoint: CGPoint?
    @State private var tapClearTask: Task<Void, Never>?

    private var handle: String {
        let trimmed = askerName.trimmingCharacters(in: .whitespacesAndNewlines).replacingOccurrences(of: "@", with: "")
        return trimmed.isEmpty ? "agent" : trimmed
    }

    var body: some View {
        let state = controller?.state ?? .connecting
        let liveFrame: BrowserFrameData? =
            if case .live(let frame, _) = state { frame } else { nil }
        let inputPending: Bool =
            if case .live(_, let pending) = state { pending } else { false }

        VStack(spacing: 0) {
            topBar(frame: liveFrame)
            if liveFrame?.loading == true || inputPending {
                ProgressView()
                    .progressViewStyle(.linear)
                    .tint(palette.accent)
            } else {
                Hairline(color: palette.border)
            }
            viewport(state: state)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            if keyboardOpen {
                keyboardBar
            }
            bottomBar
        }
        .background(palette.ground.ignoresSafeArea())
        .task(id: "\(core)|\(tab.tabId)") {
            let created = BrowserStreamController(
                core: core,
                tabId: tab.tabId,
                agentId: tab.agentId,
                tier: .interactive
            )
            controller = created
            created.start()
        }
        .onDisappear {
            tapClearTask?.cancel()
            controller?.stop(notifyHandback: false)
        }
    }

    private func topBar(frame: BrowserFrameData?) -> some View {
        let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
        return HStack(spacing: 6) {
            Button {
                controller?.sendInput(.back)
            } label: {
                IconView(icon: Icons.chevron, size: 15)
                    .rotationEffect(.degrees(180))
                    .foregroundStyle(palette.ink)
                    .frame(width: 34, height: 34)
            }
            .buttonStyle(PressFade())
            .disabled(frame?.canGoBack != true)
            .opacity(frame?.canGoBack == true ? 1 : 0.35)

            Button {
                controller?.sendInput(.reload)
            } label: {
                IconView(icon: Icons.refresh, size: 15)
                    .foregroundStyle(palette.secondary)
                    .frame(width: 34, height: 34)
            }
            .buttonStyle(PressFade())
            .disabled(frame == nil)
            .opacity(frame != nil ? 1 : 0.35)

            VStack(alignment: .leading, spacing: 1) {
                HStack(spacing: 5) {
                    Circle()
                        .fill(frame != nil ? palette.live : palette.warn)
                        .frame(width: 6, height: 6)
                    Text(frame?.title.isEmpty == false ? frame!.title : (frame?.url ?? tab.url))
                        .font(Theme.ui(12.5, .medium))
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)
                }
                Text(frame?.url.isEmpty == false ? frame!.url : tab.url)
                    .font(Theme.mono(10.5))
                    .foregroundStyle(palette.tertiary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .background(shape.fill(palette.sunken))
            .overlay(shape.strokeBorder(palette.border, lineWidth: 1))

            if frame?.canGoForward == true {
                Button {
                    controller?.sendInput(.forward)
                } label: {
                    IconView(icon: Icons.chevron, size: 15)
                        .foregroundStyle(palette.secondary)
                        .frame(width: 32, height: 34)
                }
                .buttonStyle(PressFade())
            }

            Button {
                controller?.stop(notifyHandback: false)
                onClose()
            } label: {
                IconView(icon: Icons.close, size: 16)
                    .foregroundStyle(palette.ink)
                    .frame(width: 34, height: 34)
            }
            .buttonStyle(PressFade())
            .accessibilityLabel("Close")
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
    }

    private func viewport(state: BrowserStreamState) -> some View {
        GeometryReader { geo in
            ZStack {
                palette.sunken
                switch state {
                case .live(let frame, _):
                    if let image = frame.image {
                        Image(uiImage: image)
                            .resizable()
                            .scaledToFit()
                            .scaleEffect(zoomScale)
                            .offset(panOffset)
                            .frame(width: geo.size.width, height: geo.size.height)
                            .contentShape(Rectangle())
                            .gesture(
                                SpatialTapGesture()
                                    .onEnded { value in
                                        let mapped = mapPoint(value.location, in: geo.size, frame: frame)
                                        flashTap(at: value.location)
                                        Haptics.select()
                                        controller?.sendInput(.tap(.init(x: mapped.x, y: mapped.y, clicks: 1)))
                                    }
                            )
                            .simultaneousGesture(
                                DragGesture(minimumDistance: 8)
                                    .onEnded { value in
                                        if zoomScale > 1.05 && !scrollMode {
                                            panOffset = CGSize(
                                                width: panOffset.width + value.translation.width,
                                                height: panOffset.height + value.translation.height
                                            )
                                        } else {
                                            let mapped = mapPoint(value.startLocation, in: geo.size, frame: frame)
                                            controller?.sendInput(
                                                .scroll(
                                                    .init(
                                                        x: mapped.x,
                                                        y: mapped.y,
                                                        deltaX: Double(-value.translation.width * 1.4),
                                                        deltaY: Double(-value.translation.height * 1.4)
                                                    )
                                                )
                                            )
                                        }
                                    }
                            )
                            .simultaneousGesture(
                                MagnificationGesture()
                                    .onChanged { value in
                                        zoomScale = min(3.0, max(1.0, value))
                                        if zoomScale <= 1.02 { panOffset = .zero }
                                    }
                            )
                    }
                    if let tapPoint {
                        Circle()
                            .fill(palette.accent.opacity(0.24))
                            .overlay(Circle().strokeBorder(palette.accent, lineWidth: 2))
                            .frame(width: 44, height: 44)
                            .position(tapPoint)
                            .allowsHitTesting(false)
                    }
                case .unavailable(let reason, _):
                    Text(reason)
                        .font(Theme.ui(14))
                        .foregroundStyle(palette.secondary)
                        .multilineTextAlignment(.center)
                        .padding(24)
                case .idle, .connecting:
                    VStack(spacing: 10) {
                        ProgressView().tint(palette.accent)
                        Text("Opening live browser tab…")
                            .font(Theme.meta)
                            .foregroundStyle(palette.tertiary)
                    }
                }
            }
            .clipped()
        }
    }

    private var keyboardBar: some View {
        VStack(spacing: 8) {
            HStack(spacing: 6) {
                ForEach(
                    [("Enter", "Enter"), ("Backspace", "Delete"), ("Tab", "Tab"), ("Escape", "Esc")],
                    id: \.0
                ) { pair in
                    Button {
                        Haptics.select()
                        controller?.sendInput(.key(.init(key: pair.0)))
                    } label: {
                        Text(pair.1)
                            .font(Theme.ui(12, .medium))
                            .foregroundStyle(palette.ink)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 5)
                            .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(palette.overlay))
                            .overlay(
                                RoundedRectangle(cornerRadius: 8, style: .continuous)
                                    .strokeBorder(palette.border, lineWidth: 1)
                            )
                    }
                    .buttonStyle(PressFade())
                }
                Spacer(minLength: 4)
            }
            HStack(spacing: 8) {
                TextField(
                    "",
                    text: $typedText,
                    prompt: Text("Type into focused page field…").foregroundStyle(palette.inkFaint)
                )
                .font(Theme.ui(14))
                .foregroundStyle(palette.ink)
                .tint(palette.accent)
                .submitLabel(.send)
                .onSubmit { sendTypedText() }
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
                .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(palette.composer))
                .overlay(
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .strokeBorder(palette.borderStrong, lineWidth: 1)
                )

                Button("Type") { sendTypedText() }
                    .font(Theme.ui(13.5, .semibold))
                    .foregroundStyle(palette.ground)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .background(
                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                            .fill(typedText.isEmpty ? palette.overlay : palette.accent)
                    )
                    .disabled(typedText.isEmpty)
                    .buttonStyle(PressFade())
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .background(palette.raised)
    }

    private var bottomBar: some View {
        VStack(spacing: 10) {
            HStack(spacing: 8) {
                toolPill(scrollMode ? "Scroll mode" : "Tap mode", active: scrollMode) {
                    Haptics.select()
                    scrollMode.toggle()
                }
                toolPill("Keyboard", active: keyboardOpen) {
                    Haptics.select()
                    keyboardOpen.toggle()
                }
                if zoomScale > 1.05 {
                    toolPill("Reset zoom", active: false) {
                        zoomScale = 1
                        panOffset = .zero
                    }
                }
                Spacer(minLength: 4)
                IconView(icon: Icons.shield, size: 12).foregroundStyle(palette.tertiary)
                Text("E2EE").font(Theme.mono(10.5)).foregroundStyle(palette.tertiary)
            }
            Button {
                Haptics.success()
                controller?.stop(notifyHandback: true)
                onHandBackDone()
            } label: {
                Text("Done, hand back to @\(handle)")
                    .font(Theme.ui(15, .semibold))
                    .foregroundStyle(palette.ground)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 13)
                    .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(palette.accent))
            }
            .buttonStyle(PressFade())
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .background(palette.ground)
    }

    private func toolPill(_ title: String, active: Bool, action: @escaping () -> Void) -> some View {
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        return Button(action: action) {
            Text(title)
                .font(Theme.ui(12.5, .medium))
                .foregroundStyle(active ? palette.accent : palette.secondary)
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(shape.fill(active ? palette.accentSoft : palette.raised))
                .overlay(shape.strokeBorder(active ? palette.accent : palette.border, lineWidth: 1))
        }
        .buttonStyle(PressFade())
    }

    private func sendTypedText() {
        guard !typedText.isEmpty else { return }
        Haptics.select()
        controller?.sendInput(.text(.init(text: typedText)))
        typedText = ""
    }

    private func flashTap(at point: CGPoint) {
        tapClearTask?.cancel()
        tapPoint = point
        tapClearTask = Task {
            try? await Task.sleep(for: .milliseconds(380))
            if !Task.isCancelled { tapPoint = nil }
        }
    }

    private func mapPoint(_ pt: CGPoint, in box: CGSize, frame: BrowserFrameData) -> (x: Double, y: Double) {
        let bw = max(1, box.width)
        let bh = max(1, box.height)
        let fw = CGFloat(max(1, frame.viewportWidth))
        let fh = CGFloat(max(1, frame.viewportHeight))
        let fit = min(bw / fw, bh / fh)
        let drawW = fw * fit
        let drawH = fh * fit
        let originX = (bw - drawW) / 2
        let originY = (bh - drawH) / 2
        let cx = bw / 2
        let cy = bh / 2
        let unzoomedX = (pt.x - cx - panOffset.width) / zoomScale + cx
        let unzoomedY = (pt.y - cy - panOffset.height) / zoomScale + cy
        let vx = min(fw, max(0, (unzoomedX - originX) / drawW * fw))
        let vy = min(fh, max(0, (unzoomedY - originY) / drawH * fh))
        return (Double(vx), Double(vy))
    }
}
