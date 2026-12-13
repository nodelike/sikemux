import SwiftUI
import UIKit

/// Deliverables an agent produced: one file row or several under a set header, with public-link share controls.
struct DeliverableCard: View {
    @Environment(\.palette) private var palette
    @Environment(\.hostCore) private var hostCore
    @Environment(\.openURL) private var openURL
    @Environment(TranscriptContext.self) private var context

    let partId: String
    let folded: DeliverableSet

    @State private var set: DeliverableSet
    @State private var busy: Set<DeliverableSlot> = []
    @State private var copiedSlot: DeliverableSlot?

    init(partId: String, set: DeliverableSet) {
        self.partId = partId
        self.folded = set
        _set = State(initialValue: set)
    }

    private var targetCore: String? {
        let resolved = context.core ?? hostCore
        return resolved.isEmpty ? nil : resolved
    }

    private var canAct: Bool {
        guard let core = targetCore else { return false }
        return context.acts && Hub.shared.live(core).isOpen
    }

    private var fetchKey: String {
        let paths = folded.items.compactMap(\.path).joined(separator: "|")
        let pages = folded.items.compactMap(\.pageId).joined(separator: "|")
        let open = targetCore.map { Hub.shared.live($0).isOpen } ?? false
        return "\(targetCore ?? "")|\(partId)|\(paths)|\(pages)|\(open)"
    }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
        if !set.items.isEmpty {
            VStack(spacing: 0) {
                if set.items.count > 1 {
                    setHeader
                }
                ForEach(Array(set.items.enumerated()), id: \.offset) { index, item in
                    if index > 0 || set.items.count > 1 {
                        Rectangle().fill(palette.border).frame(height: 1)
                    }
                    tileRow(item, at: index)
                }
            }
            .clipShape(shape)
            .background(shape.fill(palette.raised))
            .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
            .padding(.vertical, 6)
            .onChange(of: folded) { _, next in
                mergeFolded(next)
            }
            .task(id: fetchKey) {
                await refreshLive()
            }
        }
    }

    private var setHeader: some View {
        HStack(spacing: 8) {
            Text("\(set.items.count) FILES")
                .font(Theme.ui(10.5, .semibold))
                .tracking(0.6)
                .foregroundStyle(palette.tertiary)
                .fixedSize()
            if set.shared != nil {
                sharedBadge
            }
            Rectangle()
                .fill(palette.border)
                .frame(height: 1)
                .frame(maxWidth: .infinity)
            shareControls(slot: .set, share: set.shared)
        }
        .padding(.leading, 12)
        .padding(.trailing, 6)
        .frame(height: 36)
    }

    @ViewBuilder
    private func tileRow(_ item: DeliverableRef, at index: Int) -> some View {
        let slot = DeliverableSlot.item(index)
        let tappable = canOpen(item)
        let summaryText = item.shortSummary.isEmpty ? item.summary : item.shortSummary
        let main = HStack(spacing: 10) {
            DeliverableThumb(core: targetCore, item: item)
            VStack(alignment: .leading, spacing: 3) {
                Text(item.name)
                    .font(Theme.ui(14, .medium))
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                    .truncationMode(.tail)
                HStack(spacing: 5) {
                    IconView(icon: DeliverableIcons.of(item.kind), size: 11)
                        .foregroundStyle(palette.tertiary)
                        .fixedSize()
                    if item.shared != nil {
                        sharedBadge
                    } else if !summaryText.isEmpty {
                        Text(summaryText)
                            .font(Theme.ui(12))
                            .foregroundStyle(palette.inkFaint)
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                }
            }
            .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
        }
        .padding(.vertical, 8)
        .padding(.leading, 10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())

        HStack(spacing: 4) {
            if tappable {
                Button {
                    open(item)
                } label: {
                    main
                }
                .buttonStyle(ActiveFill(radius: 0))
                .accessibilityLabel("\(item.name), \(summaryText)")
            } else {
                main
                    .accessibilityElement(children: .combine)
            }
            shareControls(slot: slot, share: item.shared)
                .padding(.trailing, 6)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var sharedBadge: some View {
        HStack(spacing: 4) {
            Circle()
                .fill(palette.live)
                .frame(width: 6, height: 6)
            Text("Shared")
                .font(Theme.ui(11.5, .medium))
                .foregroundStyle(palette.live)
        }
        .fixedSize()
    }

    @ViewBuilder
    private func shareControls(slot: DeliverableSlot, share: DeliverableShare?) -> some View {
        let isShared = share != nil
        let isBusy = busy.contains(slot)
        let showShare = isShared || canAct
        let showStop = isShared && canAct
        let justCopied = copiedSlot == slot

        if showShare || isBusy {
            HStack(spacing: 2) {
                if isBusy {
                    ProgressView()
                        .controlSize(.mini)
                        .tint(palette.tertiary)
                        .frame(width: 28, height: 28)
                }
                if showStop {
                    Button {
                        stopSharing(slot: slot)
                    } label: {
                        IconView(icon: Icons.unlink, size: 14)
                            .foregroundStyle(palette.secondary)
                            .frame(width: 30, height: 30)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(PressFade())
                    .disabled(isBusy)
                    .accessibilityLabel("Stop sharing")
                }
                if showShare {
                    Button {
                        shareOrCopy(slot: slot)
                    } label: {
                        IconView(icon: justCopied ? Icons.check : Icons.share, size: 14)
                            .foregroundStyle(
                                justCopied ? palette.live : (isShared ? palette.accent : palette.secondary)
                            )
                            .frame(width: 30, height: 30)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(PressFade())
                    .disabled(isBusy)
                    .accessibilityLabel(isShared ? "Copy public link" : "Share")
                }
            }
            .fixedSize()
        }
    }

    private func canOpen(_ item: DeliverableRef) -> Bool {
        if let pageId = item.pageId, !pageId.isEmpty, targetCore != nil { return true }
        if item.kind == .image, let path = item.path, HostFiles.imagePath(path) != nil, targetCore != nil {
            return true
        }
        if let raw = item.shared?.url, let url = URL(string: raw),
            let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https"
        {
            return true
        }
        return false
    }

    private func open(_ item: DeliverableRef) {
        Haptics.tap()
        if let pageId = item.pageId, !pageId.isEmpty, let core = targetCore {
            let title = item.name.trimmingCharacters(in: .whitespacesAndNewlines)
            Router.shared.push(.artifact(core: core, id: pageId, title: title.isEmpty ? "Artifact" : title))
            return
        }
        if item.kind == .image, let path = item.path.flatMap(HostFiles.imagePath), let core = targetCore {
            context.showHostImage(core: core, path: path)
            return
        }
        if let raw = item.shared?.url, let url = URL(string: raw),
            let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https"
        {
            openURL(url)
        }
    }

    private func shareOrCopy(slot: DeliverableSlot) {
        if let existing = shareFor(slot) {
            copyLink(existing.url, slot: slot)
            return
        }
        guard let core = targetCore, let connection = Hub.shared.live(core).connection else {
            Haptics.failure()
            AwayNote.shown.offer(AwayNote(text: CallWords.notConnected))
            return
        }
        let items = sources(for: slot)
        guard !items.isEmpty, !busy.contains(slot) else { return }
        busy.insert(slot)
        let title: String? = slot == .set ? set.title : nil
        Task {
            defer { busy.remove(slot) }
            do {
                let result = try await connection.call(
                    PhoneCall.ShareDeliverable.self,
                    ShareDeliverableParams(items: items, title: title, told: true, stripSpeakerNotes: true)
                )
                setShared(result.share, for: slot)
                copyLink(result.share.url, slot: slot)
            } catch {
                Haptics.failure()
                AwayNote.shown.offer(AwayNote(text: problem(error)))
            }
        }
    }

    private func stopSharing(slot: DeliverableSlot) {
        guard let existing = shareFor(slot),
            let core = targetCore,
            let connection = Hub.shared.live(core).connection,
            !busy.contains(slot)
        else { return }
        busy.insert(slot)
        let items = sources(for: slot)
        Task {
            defer { busy.remove(slot) }
            do {
                _ = try await connection.call(
                    PhoneCall.StopDeliverableShare.self,
                    StopDeliverableShareParams(shareId: existing.shareId, path: nil, items: items)
                )
                setShared(nil, for: slot)
                Haptics.tap()
                AwayNote.shown.offer(AwayNote(text: String(localized: "Stopped sharing")))
            } catch {
                Haptics.failure()
                AwayNote.shown.offer(AwayNote(text: problem(error)))
            }
        }
    }

    private func copyLink(_ url: String, slot: DeliverableSlot) {
        UIPasteboard.general.string = url
        Haptics.success()
        copiedSlot = slot
        AwayNote.shown.offer(AwayNote(text: String(localized: "Public link copied")))
        Task {
            try? await Task.sleep(for: .milliseconds(1600))
            if copiedSlot == slot { copiedSlot = nil }
        }
    }

    private func shareFor(_ slot: DeliverableSlot) -> DeliverableShare? {
        switch slot {
        case .set: set.shared
        case .item(let index): set.items.indices.contains(index) ? set.items[index].shared : nil
        }
    }

    private func setShared(_ share: DeliverableShare?, for slot: DeliverableSlot) {
        let alone = set.items.count == 1
        if slot == .set || alone {
            set.shared = share
        }
        if case .item(let index) = slot, set.items.indices.contains(index) {
            set.items[index].shared = share
        }
    }

    private func sources(for slot: DeliverableSlot) -> [ShareSource] {
        let slice: [DeliverableRef] =
            switch slot {
            case .set: set.items
            case .item(let index): set.items.indices.contains(index) ? [set.items[index]] : []
            }
        return slice.compactMap { item in
            if let path = item.path {
                return .file(ShareSource.File(path: path, title: nil))
            }
            if let pageId = item.pageId {
                return .page(ShareSource.Page(id: pageId, title: nil))
            }
            return nil
        }
    }

    private func mergeFolded(_ next: DeliverableSet) {
        if set.items.count != next.items.count {
            set = next
        }
    }

    private func refreshLive() async {
        guard let core = targetCore, let connection = Hub.shared.live(core).connection else { return }
        let paths = set.items.compactMap(\.path)
        let pageIds = set.items.filter { $0.path == nil }.compactMap(\.pageId)
        guard !paths.isEmpty || !pageIds.isEmpty else { return }
        guard
            let now = try? await connection.call(
                PhoneCall.DeliverableInfo.self,
                DeliverableInfoParams(
                    paths: paths.isEmpty ? nil : paths,
                    pageIds: pageIds.isEmpty ? nil : pageIds,
                    title: nil
                )
            )
        else { return }
        var files = now.items.filter { $0.path != nil }
        var pages = now.items.filter { $0.path == nil }
        var updated = set
        for index in updated.items.indices {
            if updated.items[index].path != nil {
                if !files.isEmpty { updated.items[index] = files.removeFirst() }
            } else if !pages.isEmpty {
                updated.items[index] = pages.removeFirst()
            }
        }
        updated.shared = now.shared
        set = updated
    }
}
