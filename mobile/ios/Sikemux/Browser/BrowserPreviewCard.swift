import SwiftUI

struct BrowserPreviewCard: View {
    @Environment(\.palette) private var palette
    @Environment(\.openURL) private var openURL
    let core: String
    let tab: CallTab
    let canInteract: Bool
    let onTakeOver: () -> Void

    @State private var controller: BrowserStreamController?

    var body: some View {
        let state = controller?.state ?? .connecting
        Group {
            if case .unavailable(_, true) = state {
                urlFallbackRow
            } else {
                liveCard(state)
            }
        }
        .task(id: "\(core)|\(tab.tabId)") {
            let created = BrowserStreamController(
                core: core,
                tabId: tab.tabId,
                agentId: tab.agentId,
                tier: .cardPreview
            )
            controller = created
            created.start()
        }
        .onDisappear {
            controller?.stop(notifyHandback: false)
        }
    }

    private func liveCard(_ state: BrowserStreamState) -> some View {
        let shape = RoundedRectangle(cornerRadius: Radius.card, style: .continuous)
        let liveFrame: BrowserFrameData? =
            if case .live(let frame, _) = state { frame } else { nil }
        let unavailableReason: String? =
            if case .unavailable(let reason, _) = state { reason } else { nil }

        return VStack(spacing: 0) {
            HStack(spacing: 6) {
                Circle()
                    .fill(liveFrame != nil ? palette.live : palette.warn)
                    .frame(width: 7, height: 7)
                Text(liveFrame != nil ? "LIVE" : "TAB")
                    .font(Theme.mono(10.5))
                    .foregroundStyle(liveFrame != nil ? palette.live : palette.tertiary)
                Text(liveFrame?.url.isEmpty == false ? liveFrame!.url : tab.url)
                    .font(Theme.meta)
                    .foregroundStyle(palette.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Spacer(minLength: 4)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(palette.raised)

            Button {
                guard canInteract && unavailableReason == nil else { return }
                Haptics.tap()
                onTakeOver()
            } label: {
                ZStack {
                    palette.ground
                    if let image = liveFrame?.image {
                        Image(uiImage: image)
                            .resizable()
                            .scaledToFill()
                    } else if let unavailableReason {
                        Text(unavailableReason)
                            .font(Theme.meta)
                            .foregroundStyle(palette.tertiary)
                            .multilineTextAlignment(.center)
                            .padding(16)
                    } else {
                        HStack(spacing: 8) {
                            ProgressView().controlSize(.small).tint(palette.accent)
                            Text("Connecting to live tab…")
                                .font(Theme.meta)
                                .foregroundStyle(palette.tertiary)
                        }
                    }
                }
                .frame(maxWidth: .infinity)
                .frame(height: 172)
                .clipped()
            }
            .buttonStyle(.plain)

            HStack(spacing: 8) {
                IconView(icon: Icons.shield, size: 13).foregroundStyle(palette.tertiary)
                Text("Encrypted over iroh")
                    .font(Theme.meta)
                    .foregroundStyle(palette.tertiary)
                    .lineLimit(1)
                Spacer(minLength: 8)
                if unavailableReason != nil {
                    Button("Open URL") {
                        if let url = URL(string: tab.url) { openURL(url) }
                    }
                    .font(Theme.ui(13, .semibold))
                    .foregroundStyle(palette.accent)
                    .buttonStyle(PressFade())
                } else {
                    Button {
                        Haptics.tap()
                        onTakeOver()
                    } label: {
                        Text("Take over live")
                            .font(Theme.ui(13, .semibold))
                            .foregroundStyle(palette.ground)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 6)
                            .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(palette.accent))
                    }
                    .buttonStyle(PressFade())
                    .disabled(!canInteract)
                    .opacity(canInteract ? 1 : 0.45)
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(palette.overlay)
        }
        .clipShape(shape)
        .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
    }

    private var urlFallbackRow: some View {
        let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
        return Button {
            if let url = URL(string: tab.url) { openURL(url) }
        } label: {
            HStack(spacing: 10) {
                IconView(icon: Icons.globe, size: 18).foregroundStyle(palette.accent)
                VStack(alignment: .leading, spacing: 2) {
                    Text(tab.url)
                        .font(Theme.ui(14, .medium))
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)
                    Text("Open on your Mac or browser to continue.")
                        .font(Theme.meta)
                        .foregroundStyle(palette.tertiary)
                        .lineLimit(1)
                }
                Spacer(minLength: 4)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .background(shape.fill(palette.overlay))
            .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
        }
        .buttonStyle(RowPressStyle())
    }
}
