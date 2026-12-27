import SwiftUI
import UIKit

/// How one row of the transcript draws, apart from the message itself, so a row is drawn again only when what it
/// shows changed.
struct RowLook: Equatable {
    var live = false
    var unsent: Unsent?
    /// Which parts stay in view, or nil when the row shows whole.
    var kept: [Int]?
    /// The row draws nothing besides what goes above it.
    var hidden = false
    /// The folded work whose summary goes above this row, its first.
    var summary: WorkFold?
    var workOpen = false
    /// The running turn's line, over the first row of its work.
    var headline: LiveLine?
    /// How wide the column of the calls' verbs is, the same down a whole turn.
    var verb: CGFloat = 0
    /// The parts that stand on the rail of opened work whatever they are.
    var beside = Set<String>()
    /// Whether that rail runs on from the line or the row above, and into the row below.
    var railFromAbove = false
    var railBelow = false
    /// The run of messages between agents this row opens, and how far it is open.
    var team: TeamLine?
    var teamId: String?
    var teamOpen = false
    var teamAll = false
    var strip: Strip?
    var editable = false
    var editing = false
    /// The messages before and after this one are the person's own too, so they stack together.
    var followsOwn = false
    var followedByOwn = false
    var followsTeamLetter = false
    var detail: ChatDetail = .quiet
}

struct RowEntry: Equatable {
    var message: ChatMessage
    var look: RowLook
}

/// What a tap on the transcript asks of the screen around it.
@MainActor
final class TranscriptActions {
    var tap: (ChatMessage) -> Void = { _ in }
    var retry: (String) -> Void = { _ in }
    var edit: (ChatMessage) -> Void = { _ in }
    var cancelEdit: () -> Void = {}
    /// Sends the person's message `row` again as these words.
    var sendEdit: (String, String) -> Void = { _, _ in }
    /// Keeps the rows where they are while something opens or shuts under the one pressed.
    var stay: () -> Void = {}
    var toggleRun: (String) -> Void = { _ in }
    var showRunEarlier: (String) -> Void = { _ in }
}

/// Where the transcript stands for the screen over it: whether the reader left its end, and how to go back there or to
/// a row.
@MainActor @Observable
final class TranscriptScroll {
    /// The reader scrolled away from the newest message.
    var away = false
    @ObservationIgnored fileprivate weak var controller: TranscriptController?

    func toEnd() { controller?.toEnd(animated: true) }

    /// Brings row `id` into view, near the top; `at` is how far down the row the place wanted is, from 0 to 1.
    func reveal(_ id: String, at: CGFloat = 0) { controller?.reveal(id, at: at) }

    /// Keeps the rows in view where they are through the next change, as when a fold above them opens.
    func hold() { controller?.holdPlace() }

    /// Stops following the end for a moment, so what opens grows downward from the row pressed.
    func stay() { controller?.stay() }
}

struct TranscriptHeaderKey: Equatable {
    let hasEarlier: Bool
    let earlier: Feed.Earlier
    let lost: Bool
}

/// The transcript as one list that draws only the rows in view and reuses their cells, so a long chat scrolls as a
/// short one does and a streaming answer redraws only its own row.
struct TranscriptList<Header: View, Footer: View, Row: View>: UIViewControllerRepresentable {
    let order: [String]
    let entries: [String: RowEntry]
    /// Counts each change the session made, so a redraw that changed nothing is skipped.
    let drawn: Int
    let touched: () -> Touched
    let scroll: TranscriptScroll
    let hasEarlier: Bool
    let loadEarlier: () -> Void
    let headerKey: TranscriptHeaderKey
    let footerKey: AnyHashable
    let environment: (AnyView) -> AnyView
    @ViewBuilder let header: () -> Header
    @ViewBuilder let footer: () -> Footer
    @ViewBuilder let row: (RowEntry) -> Row

    func makeUIViewController(context: Context) -> TranscriptController {
        let controller = TranscriptController()
        scroll.controller = controller
        controller.makeHeader = { [environment, header] in environment(AnyView(header())) }
        controller.makeFooter = { [environment, footer] in environment(AnyView(footer())) }
        controller.makeRow = { [environment, row] entry in environment(AnyView(row(entry))) }
        controller.scroll = scroll
        return controller
    }

    func updateUIViewController(_ controller: TranscriptController, context: Context) {
        controller.makeRow = { [environment, row] entry in environment(AnyView(row(entry))) }
        controller.makeHeader = { [environment, header] in environment(AnyView(header())) }
        controller.makeFooter = { [environment, footer] in environment(AnyView(footer())) }
        controller.loadEarlier = loadEarlier
        controller.hasEarlier = hasEarlier
        controller.update(
            order: order, entries: entries, drawn: drawn, headerKey: headerKey, footerKey: footerKey,
            touched: touched())
    }
}

final class TranscriptController: UIViewController, UICollectionViewDelegate, UIGestureRecognizerDelegate {
    enum Item: Hashable {
        case header
        case row(String)
        case footer
    }

    /// The reader counts as at the end within this many points of it.
    private static let pinSlack: CGFloat = 48
    /// Earlier rows are asked for once the reader comes within this many points of the top.
    private static let earlierReach: CGFloat = 900
    private static let sidePadding: CGFloat = 18

    var makeRow: (RowEntry) -> AnyView = { _ in AnyView(EmptyView()) }
    var makeHeader: () -> AnyView = { AnyView(EmptyView()) }
    var makeFooter: () -> AnyView = { AnyView(EmptyView()) }
    var loadEarlier: () -> Void = {}
    var hasEarlier = false
    weak var scroll: TranscriptScroll?

    private var collection: UICollectionView!
    private var source: UICollectionViewDiffableDataSource<Int, Item>!
    private var order: [String] = []
    private var entries: [String: RowEntry] = [:]
    private var drawn = -1
    private var headerKey: TranscriptHeaderKey?
    private var footerKey: AnyHashable?
    /// The reader is at the end, so the list follows what comes in.
    private var pinned = true
    private var settling: Task<Void, Never>?
    /// The content's distance from its bottom to the top of the view, kept through a change above the rows in view.
    private var heldFromBottom: CGFloat?
    private var sizeWatch: NSKeyValueObservation?
    private let fade = EdgeFade()

    override func viewDidLoad() {
        super.viewDidLoad()
        var config = UICollectionLayoutListConfiguration(appearance: .plain)
        config.showsSeparators = false
        config.backgroundColor = .clear
        let layout = UICollectionViewCompositionalLayout.list(using: config)
        collection = UICollectionView(frame: view.bounds, collectionViewLayout: layout)
        collection.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        collection.backgroundColor = .clear
        collection.showsVerticalScrollIndicator = false
        collection.keyboardDismissMode = .interactive
        collection.alwaysBounceVertical = true
        collection.contentInsetAdjustmentBehavior = .automatic
        collection.selfSizingInvalidation = .enabledIncludingConstraints
        collection.delegate = self
        collection.allowsSelection = false
        view.addSubview(collection)
        let tap = UITapGestureRecognizer(target: self, action: #selector(tapped))
        tap.cancelsTouchesInView = false
        tap.delegate = self
        collection.addGestureRecognizer(tap)

        let row = UICollectionView.CellRegistration<UICollectionViewCell, String> { [weak self] cell, _, id in
            guard let self, let entry = entries[id] else { return }
            cell.contentConfiguration = UIHostingConfiguration { self.makeRow(entry) }
                .margins(.horizontal, Self.sidePadding).margins(.vertical, 0)
            cell.backgroundConfiguration = .clear()
        }
        let edge = UICollectionView.CellRegistration<UICollectionViewCell, Item> { [weak self] cell, _, item in
            guard let self else { return }
            let content = item == .header ? makeHeader() : makeFooter()
            cell.contentConfiguration = UIHostingConfiguration { content }
                .margins(.horizontal, Self.sidePadding).margins(.vertical, 0)
            cell.backgroundConfiguration = .clear()
        }
        source = UICollectionViewDiffableDataSource(collectionView: collection) { collection, path, item in
            switch item {
            case .row(let id): collection.dequeueConfiguredReusableCell(using: row, for: path, item: id)
            default: collection.dequeueConfiguredReusableCell(using: edge, for: path, item: item)
            }
        }
        sizeWatch = collection.observe(\.contentSize, options: [.old, .new]) { [weak self] _, change in
            MainActor.assumeIsolated { self?.sizeChanged(from: change.oldValue, to: change.newValue) }
        }
    }

    @objc private func tapped() {
        Keyboard.dismiss()
    }

    /// A tap in a message being edited places the caret there instead of closing the keyboard.
    func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        var view = touch.view
        while let current = view, current !== collection {
            if current is UITextInput { return false }
            view = current.superview
        }
        return true
    }

    func gestureRecognizer(
        _ recognizer: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer
    ) -> Bool {
        true
    }

    func update(
        order: [String], entries: [String: RowEntry], drawn: Int, headerKey: TranscriptHeaderKey,
        footerKey: AnyHashable, touched: Touched
    ) {
        let before = self.entries
        let reordered = order != self.order
        self.entries = entries
        guard isViewLoaded else { return }
        let initial = source.snapshot().numberOfSections == 0
        let reconfigureHeader = !initial && headerKey != self.headerKey
        let reconfigureFooter = !initial && (touched.head || footerKey != self.footerKey)
        self.headerKey = headerKey
        self.footerKey = footerKey
        let changed = order.filter { id in
            guard let old = before[id], let new = entries[id] else { return false }
            if old.look != new.look { return true }
            return (touched.all || touched.rows.contains(id)) && old.message != new.message
        }
        self.drawn = drawn
        guard initial || reordered || !changed.isEmpty || reconfigureHeader || reconfigureFooter else {
            return
        }
        var snapshot: NSDiffableDataSourceSnapshot<Int, Item>
        if reordered || initial {
            let prepended =
                !self.order.isEmpty && order.first != self.order.first && self.order.first.map(order.contains) == true
            if prepended { holdPlace() }
            self.order = order
            snapshot = NSDiffableDataSourceSnapshot()
            snapshot.appendSections([0])
            snapshot.appendItems([.header] + order.map(Item.row) + [.footer])
        } else {
            snapshot = source.snapshot()
        }
        if !changed.isEmpty { snapshot.reconfigureItems(changed.map(Item.row)) }
        var edges: [Item] = []
        if reconfigureHeader { edges.append(.header) }
        if reconfigureFooter { edges.append(.footer) }
        if !edges.isEmpty { snapshot.reconfigureItems(edges) }
        source.apply(snapshot, animatingDifferences: false)
        if pinned { stickToEnd() }
    }

    static func shouldAutoLoadEarlier(
        hasEarlier: Bool,
        pinned: Bool,
        contentHeight: CGFloat,
        visibleHeight: CGFloat,
        distanceFromTop: CGFloat
    ) -> Bool {
        hasEarlier && !pinned && contentHeight > visibleHeight + 1 && distanceFromTop < earlierReach
    }

    /// Earlier rows are fetched only once the reader scrolls up into reach on an overflowing transcript.
    private func askForEarlierInReach() {
        let inset = collection.adjustedContentInset
        let visibleHeight = collection.bounds.height - inset.top - inset.bottom
        let distanceFromTop = collection.contentOffset.y + inset.top
        guard
            Self.shouldAutoLoadEarlier(
                hasEarlier: hasEarlier,
                pinned: pinned,
                contentHeight: collection.contentSize.height,
                visibleHeight: visibleHeight,
                distanceFromTop: distanceFromTop
            )
        else {
            return
        }
        loadEarlier()
    }

    // MARK: Following the end

    private var bottomOffset: CGFloat {
        let inset = collection.adjustedContentInset
        return max(-inset.top, collection.contentSize.height - collection.bounds.height + inset.bottom)
    }

    private func stickToEnd() {
        let bottom = bottomOffset
        if abs(collection.contentOffset.y - bottom) > 0.5 { collection.contentOffset.y = bottom }
    }

    func toEnd(animated: Bool) {
        pinned = true
        scroll?.away = false
        collection.layoutIfNeeded()
        collection.setContentOffset(CGPoint(x: 0, y: bottomOffset), animated: animated)
    }

    func reveal(_ id: String, at: CGFloat) {
        guard let path = source.indexPath(for: .row(id)) else { return }
        pinned = false
        collection.scrollToItem(at: path, at: .top, animated: false)
        collection.layoutIfNeeded()
        guard let frame = collection.layoutAttributesForItem(at: path)?.frame else { return }
        let inset = collection.adjustedContentInset
        let wanted = frame.minY + frame.height * min(max(at, 0), 1) - collection.bounds.height * 0.3
        let top = max(-inset.top, min(wanted, bottomOffset))
        collection.setContentOffset(CGPoint(x: 0, y: top), animated: true)
    }

    func holdPlace() {
        guard !pinned else { return }
        heldFromBottom = collection.contentSize.height - collection.contentOffset.y
    }

    /// Holds the rows still while something opens or shuts, then follows the end again only if it is still on screen.
    func stay() {
        pinned = false
        settling?.cancel()
        settling = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(350))
            guard let self, !Task.isCancelled, !collection.isDragging, !collection.isDecelerating else { return }
            pinned = bottomOffset - collection.contentOffset.y < 1
        }
    }

    private func sizeChanged(from old: CGSize?, to new: CGSize?) {
        guard old != new else { return }
        defer { fade.follow(collection, in: view) }
        if let held = heldFromBottom {
            heldFromBottom = nil
            collection.contentOffset.y = (new?.height ?? 0) - held
        } else if pinned, !collection.isDragging, !collection.isDecelerating {
            let bottom = bottomOffset
            if abs(collection.contentOffset.y - bottom) > 0.5 { collection.contentOffset.y = bottom }
        } else if !pinned, !collection.isDragging, !collection.isDecelerating {
            let fromEnd = bottomOffset - collection.contentOffset.y
            let away = fromEnd > Self.pinSlack
            if scroll?.away != away { scroll?.away = away }
        }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        if pinned { stickToEnd() }
        fade.follow(collection, in: view)
    }

    // MARK: The reader scrolling

    /// A chat too short to scroll never carries the finger down into the keyboard, so a drag there lets it go at once.
    func scrollViewWillBeginDragging(_ scrollView: UIScrollView) {
        let room =
            scrollView.bounds.height - scrollView.adjustedContentInset.top - scrollView.adjustedContentInset.bottom
        if scrollView.contentSize.height <= room { scrollView.window?.endEditing(true) }
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        fade.follow(scrollView, in: view)
        let fromEnd = bottomOffset - scrollView.contentOffset.y
        let userScrolling = scrollView.isDragging || scrollView.isDecelerating
        if userScrolling {
            pinned = fromEnd < Self.pinSlack
        }
        let away = !pinned && fromEnd > Self.pinSlack
        if scroll?.away != away { scroll?.away = away }
        if userScrolling { askForEarlierInReach() }
    }

    func scrollViewDidEndScrollingAnimation(_ scrollView: UIScrollView) {
        if bottomOffset - scrollView.contentOffset.y < Self.pinSlack { pinned = true }
    }
}
