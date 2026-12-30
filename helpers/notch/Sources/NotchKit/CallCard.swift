import AppKit
import ImageIO
import Observation
import SwiftUI

/// What the person has done on a call's card while it waits: the options chosen, the note or
/// their own words, and whether what runs shows.
@Observable
final class CallDraft {
    /// The options chosen; until the person touches the rows, the asker's pick.
    var chosen: [String]?
    var typed = ""
    var actionOpen = false
    var sending = false

    func chosen(in call: PersonCall) -> [String] {
        chosen ?? (call.pick.map { [$0] } ?? [])
    }

    /// Chooses an option, or clears the one chosen.
    func choose(_ option: String, in call: PersonCall) {
        chosen = chosen(in: call).contains(option) ? [] : [option]
    }

    /// What answers the call as the card stands: the option chosen with the note, or the person's
    /// own words alone.
    func answer(_ call: PersonCall) -> AnswerCallParams? {
        let words = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        let text = words.isEmpty ? nil : words
        guard let option = chosen(in: call).first else {
            return text.map { AnswerCallParams(id: call.id, words: $0) }
        }
        return AnswerCallParams(id: call.id, option: option, note: text)
    }
}

/// Pictures the cards show, decoded off the main thread and cached in memory.
@MainActor
enum CallPictures {
    private static let cache: NSCache<NSString, NSImage> = {
        let cache = NSCache<NSString, NSImage>()
        cache.countLimit = 32
        return cache
    }()
    private static var waiters: [String: [(NSImage?) -> Void]] = [:]
    private static var failed: Set<String> = []

    static func cached(_ path: String) -> NSImage? {
        cache.object(forKey: path as NSString)
    }

    static func load(_ path: String, completion: @escaping (NSImage?) -> Void) {
        if let kept = cache.object(forKey: path as NSString) {
            completion(kept)
            return
        }
        if failed.contains(path) {
            completion(nil)
            return
        }
        if waiters[path] != nil {
            waiters[path]?.append(completion)
            return
        }
        waiters[path] = [completion]
        DispatchQueue.global(qos: .userInitiated).async {
            let decoded = decode(path)
            DispatchQueue.main.async {
                if let decoded {
                    cache.setObject(decoded, forKey: path as NSString)
                } else {
                    failed.insert(path)
                }
                let callbacks = waiters.removeValue(forKey: path) ?? []
                callbacks.forEach { $0(decoded) }
            }
        }
    }

    private nonisolated static func decode(_ path: String) -> NSImage? {
        let url = URL(fileURLWithPath: path) as CFURL
        guard let source = CGImageSourceCreateWithURL(url, nil),
              let cgImage = CGImageSourceCreateImageAtIndex(
                  source, 0, [kCGImageSourceShouldCacheImmediately: true] as CFDictionary
              )
        else { return nil }
        let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
        let dpiX = (props?[kCGImagePropertyDPIWidth] as? CGFloat) ?? 72
        let dpiY = (props?[kCGImagePropertyDPIHeight] as? CGFloat) ?? 72
        let size = NSSize(
            width: CGFloat(cgImage.width) * 72 / max(dpiX, 1),
            height: CGFloat(cgImage.height) * 72 / max(dpiY, 1)
        )
        return NSImage(cgImage: cgImage, size: size)
    }
}

private struct CallPictureView: View {
    let path: String
    @State private var image: NSImage?

    init(path: String) {
        self.path = path
        _image = State(initialValue: CallPictures.cached(path))
    }

    var body: some View {
        Group {
            if let image {
                Image(nsImage: image).resizable().aspectRatio(contentMode: .fill)
            } else {
                Theme.raised
            }
        }
        .onAppear { load() }
        .onChange(of: path) { _, _ in
            image = CallPictures.cached(path)
            load()
        }
    }

    private func load() {
        guard image == nil else { return }
        let requested = path
        CallPictures.load(requested) { loaded in
            if path == requested { image = loaded }
        }
    }
}

private struct EvidencePictureView: View {
    let path: String
    let width: CGFloat
    @State private var image: NSImage?

    init(path: String, width: CGFloat) {
        self.path = path
        self.width = width
        _image = State(initialValue: CallPictures.cached(path))
    }

    var body: some View {
        let ratio = image.map { $0.size.width / max(1, $0.size.height) } ?? 2
        let height = max(148, width / ratio)
        Group {
            if let image {
                Image(nsImage: image).resizable().aspectRatio(contentMode: .fill)
            } else {
                Theme.raised
            }
        }
        .frame(width: height * ratio, height: height)
        .frame(width: width, height: 148, alignment: .topLeading)
        .clipShape(RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(Theme.hairline, lineWidth: 1))
        .onAppear { load() }
        .onChange(of: path) { _, _ in
            image = CallPictures.cached(path)
            load()
        }
    }

    private func load() {
        guard image == nil else { return }
        let requested = path
        CallPictures.load(requested) { loaded in
            if path == requested { image = loaded }
        }
    }
}

/// A call's card, as the Mac draws it: who asks, the question, its context and pictures, the
/// options with the point against in the pick or after them, the field, and the footer.
struct CallCard: View {
    let store: NotchStore
    let island: IslandModel
    let call: PersonCall
    @Bindable var draft: CallDraft
    /// The card alone on hover is 418 points; in the agent list it takes the list's width.
    var width: CGFloat = CallCard.width
    /// Who asks is said by the row the card opens under in the list.
    var showsWho = true
    @FocusState private var fieldFocused: Bool

    static let width: CGFloat = 418
    /// Between the card and the island's edge, as the Mac's popover holds it.
    static let margin: CGFloat = 17
    private static let row: CGFloat = 34

    private var chosen: [String] { draft.chosen(in: call) }
    private var typed: Bool { !draft.typed.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    private var pictured: Bool { call.options.contains { $0.picture != nil } }

    private var context: String? {
        if let brief = call.brief { return "\(brief.tried) \(brief.shows) \(brief.cannotUndo)" }
        return call.context
    }

    var body: some View {
        let parts = Markdown.questionParts(call.question)
        VStack(alignment: .leading, spacing: 0) {
            if showsWho { who.padding(.bottom, 8) }
            if let headline = parts.headline {
                InlineMarkdownText(headline, style: .headline, onOpenURL: store.openExternal)
                    .padding(.bottom, parts.body != nil ? 8 : 3)
            }
            if let questionBody = parts.body {
                prose(questionBody)
                    .padding(.bottom, context != nil ? 6 : 0)
            }
            if let context {
                prose(context)
            }
            if let tab = call.tab {
                tabRow(tab).padding(.top, 12)
            }
            if let page = call.page {
                pageRow(page).padding(.top, 12)
            }
            ForEach(Array((call.evidence ?? []).filter { $0.picture == nil }.enumerated()), id: \.offset) { _, evidence in
                prose(evidence.what, style: .dim).padding(.top, 6)
            }
            if pictured {
                strip.padding(.top, 12).padding(.bottom, 14)
            } else if let shown = call.evidence?.filter({ $0.picture != nil }).prefix(2), !shown.isEmpty {
                HStack(spacing: 6) {
                    ForEach(Array(shown.enumerated()), id: \.offset) { _, item in
                        evidence(item.picture ?? "", width: shown.count > 1 ? (width - 6) / 2 : width)
                            .overlay(alignment: .bottomLeading) {
                                if let label = PictureLabel.words(item.what) { PictureLabel(text: label) }
                            }
                    }
                }
                .padding(.top, 12).padding(.bottom, 14)
            } else {
                Color.clear.frame(height: 12)
            }
            options
            if let against = call.against, !pickDrawn {
                InlineMarkdownText(
                    against,
                    style: .body,
                    prefix: ("Against it: ", Theme.inkDim, .regular),
                    onOpenURL: store.openExternal
                )
                .padding(.top, 12)
            }
            if let action = call.action {
                whatRuns(action).padding(.top, 8)
            }
            footer.padding(.top, 14)
        }
        .frame(width: width, alignment: .leading)
        .onAppear { store.saw(call) }
        .onChange(of: typed || fieldFocused, initial: true) { _, held in island.callHeld = held }
    }

    private func prose(_ text: String, style: MarkdownStyle = .body) -> some View {
        MarkdownView(text: text, style: style, onOpenURL: store.openExternal)
    }

    private var who: some View {
        let isHuman = call.asker.agentId.isEmpty
        let entry = isHuman ? nil : store.entries.first { $0.agentId == call.asker.agentId }
        return HStack(spacing: 7) {
            AskerLook(call: call, face: entry?.agent?.face)
            Text(isHuman ? call.asker.name : "@\(call.asker.name)")
                .font(Theme.ui(12, .medium))
                .foregroundStyle(Theme.inkSoft)
            if let project = store.projectName(call.project) {
                Text("·").foregroundStyle(Theme.inkFaint)
                Text(project).foregroundStyle(Theme.inkDim)
            }
            Text("·").foregroundStyle(Theme.inkFaint)
            Text(Self.age(call.raisedAt)).foregroundStyle(Theme.inkDim)
            if let about = call.about {
                Text("·").foregroundStyle(Theme.inkFaint)
                Button { store.focus(about.agentId) } label: {
                    HStack(spacing: 4) {
                        Text("about").foregroundStyle(Theme.inkDim)
                        Text(verbatim: "@\(about.name)").font(Theme.ui(12, .medium)).foregroundStyle(Theme.inkSoft)
                    }
                }
                .plainButton()
            }
        }
        .font(Theme.ui(12))
        .frame(height: 20)
    }

    /// The artifact the call names, which opens on its asker's desk in Sikemux.
    private func pageRow(_ page: CallPage) -> some View {
        let owner = call.about ?? call.asker
        let others = call.morePages?.count ?? 0
        let more = others > 0 ? " · +\(others) more" : ""
        let subtitle = owner.agentId.isEmpty ? "Shared by \(owner.name)" : "@\(owner.name)'s artifact"
        return Button { store.openPage(page, of: call) } label: {
            HStack(spacing: 10) {
                IconView(icon: Icons.window, size: 14).foregroundStyle(Theme.inkDim)
                VStack(alignment: .leading, spacing: 1) {
                    Text(page.title).font(Theme.ui(13, .medium)).foregroundStyle(Theme.ink).lineLimit(1)
                    Text(subtitle + more).font(Theme.ui(11.5)).foregroundStyle(Theme.inkDim)
                }
                Spacer(minLength: 8)
                Text("Open").font(Theme.ui(12)).foregroundStyle(Theme.inkSoft)
            }
            .padding(.vertical, 8)
            .padding(.horizontal, 10)
            .background(RoundedRectangle(cornerRadius: 8).fill(Theme.raised))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Theme.hairline, lineWidth: 1))
        }
        .plainButton()
    }

    /// The live browser tab the call hands over, which Take over brings onto the person's desk in Sikemux.
    private func tabRow(_ tab: CallTab) -> some View {
        let owner = ([call.asker] + (call.about.map { [$0] } ?? []) + (call.joined ?? []))
            .first { $0.agentId == tab.agentId } ?? call.asker
        return Button { store.takeOver(call) } label: {
            HStack(spacing: 10) {
                IconView(icon: Icons.globe, size: 14).foregroundStyle(Theme.inkDim)
                VStack(alignment: .leading, spacing: 1) {
                    Text(Self.hostAndPath(tab.url)).font(Theme.ui(13, .medium)).foregroundStyle(Theme.ink).lineLimit(1)
                    HStack(spacing: 5) {
                        Text(verbatim: "@\(owner.name)'s browser tab").lineLimit(1)
                        Circle().fill(Theme.warn).frame(width: 5, height: 5)
                        Text("Waiting").fixedSize()
                    }
                    .font(Theme.ui(11.5)).foregroundStyle(Theme.inkDim)
                }
                Spacer(minLength: 8)
                Text("Take over").font(Theme.ui(12, .medium)).foregroundStyle(Theme.ink).fixedSize()
                    .padding(.horizontal, 9).frame(height: 24)
                    .background(RoundedRectangle(cornerRadius: 6).fill(Theme.hover))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Theme.hairline, lineWidth: 1))
            }
            .padding(.vertical, 8)
            .padding(.horizontal, 10)
            .background(RoundedRectangle(cornerRadius: 8).fill(Theme.raised))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Theme.hairline, lineWidth: 1))
        }
        .plainButton()
    }

    /// A page's address without its scheme, as the app labels a browser tab.
    static func hostAndPath(_ url: String) -> String {
        guard let parts = URLComponents(string: url), let host = parts.host else { return url }
        let path = parts.path
        return path.isEmpty || path == "/" ? host : host + path
    }

    static func age(_ at: Int, now: Date = .now) -> String {
        let seconds = max(0, Int(now.timeIntervalSince1970) - at / 1000)
        if seconds < 60 { return "now" }
        if seconds < 3600 { return "\(seconds / 60)m" }
        if seconds < 86_400 { return "\(seconds / 3600)h" }
        return "\(seconds / 86_400)d"
    }

    private func picture(_ path: String) -> some View {
        CallPictureView(path: path)
    }

    /// Evidence shows the page from its top, the card's full width, or half of it for one of two.
    private func evidence(_ path: String, width: CGFloat) -> some View {
        EvidencePictureView(path: path, width: width)
    }

    /// A taste call's pictures: the chosen option's leads, large, the others smaller and dimmed
    /// beside it; a click on one chooses it.
    private var strip: some View {
        let lead = chosen.first.flatMap { id in call.options.firstIndex { $0.id == id } }
            ?? call.pick.flatMap { id in call.options.firstIndex { $0.id == id } } ?? 0
        let rest = call.options.indices.filter { $0 != lead }
        return HStack(spacing: 6) {
            tile(call.options[lead]).frame(width: 286)
            VStack(spacing: 6) {
                ForEach(rest, id: \.self) { index in
                    Button {
                        draft.choose(call.options[index].id, in: call)
                    } label: {
                        tile(call.options[index]).opacity(0.72)
                    }
                    .plainButton()
                    .accessibilityLabel(call.options[index].label)
                }
            }
        }
        .frame(width: width, height: 132)
    }

    /// A picture filling its place from its top without widening it: a filled image wants all of its own width.
    private func tile(_ option: CallOption) -> some View {
        Theme.raised
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .overlay(alignment: .top) {
                if let path = option.picture { picture(path) }
            }
            .clipShape(RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(Theme.hairline, lineWidth: 1))
    }

    private var pickDrawn: Bool { call.options.contains { $0.id == call.pick } }

    private var options: some View {
        VStack(spacing: 0) {
            ForEach(Array(call.options.enumerated()), id: \.element.id) { index, option in
                if index > 0 { Theme.hairline.frame(height: 1) }
                OptionRow(
                    call: call, option: option, chosen: chosen.contains(option.id), sending: draft.sending,
                    onOpenURL: store.openExternal
                ) {
                    draft.choose(option.id, in: call)
                }
            }
            if !call.options.isEmpty { Theme.hairline.frame(height: 1) }
            field
        }
        .clipShape(RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(fieldLit ? Theme.accentLine : Theme.hairline, lineWidth: 1))
    }

    private var fieldLit: Bool { fieldFocused || typed }

    /// The last row of the options: a note that goes with the option chosen, or with none
    /// chosen, the person's own answer.
    private var field: some View {
        HStack(spacing: 10) {
            IconView(icon: Icons.pencil, size: 11).foregroundStyle(fieldLit ? Theme.inkDim : Theme.inkFaint)
            TextField(chosen.isEmpty ? "Or answer in your own words…" : "Add a note…", text: $draft.typed)
                .textFieldStyle(.plain)
                .font(Theme.ui(13))
                .foregroundStyle(Theme.ink)
                .focused($fieldFocused)
                .onSubmit { goWithThis() }
        }
        .padding(.horizontal, 12)
        .frame(height: Self.row)
        .background(Theme.raised)
        .contentShape(Rectangle())
        .onTapGesture {
            island.keyboard?(.take)
            fieldFocused = true
        }
    }

    private func whatRuns(_ action: String) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Button {
                draft.actionOpen.toggle()
            } label: {
                HStack(spacing: 6) {
                    IconView(icon: Icons.chevron, size: 10).rotationEffect(.degrees(draft.actionOpen ? 90 : 0))
                    Text("What runs")
                }
                .font(Theme.ui(12))
                .foregroundStyle(Theme.inkDim)
                .contentShape(Rectangle())
            }
            .plainButton()
            if draft.actionOpen {
                Text(action)
                    .font(Theme.mono(12))
                    .foregroundStyle(Theme.inkSoft)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private var footer: some View {
        HStack(spacing: 2) {
            Spacer(minLength: 0)
            buttons
        }
    }

    @ViewBuilder
    private var buttons: some View {
        if !call.asker.agentId.isEmpty {
            TextButton(title: "Open ask", icon: Icons.bell) { store.openAsk(call) }
        }
        GoButton(title: "Go with this", enabled: (!chosen.isEmpty || typed) && !draft.sending, action: goWithThis)
    }

    private func goWithThis() {
        guard !draft.sending, let params = draft.answer(call) else { return }
        store.answer(call, params, draft: draft)
    }
}

private struct OptionRow: View {
    let call: PersonCall
    let option: CallOption
    let chosen: Bool
    let sending: Bool
    let onOpenURL: (URL) -> Void
    let choose: () -> Void
    @State private var hovering = false

    private var picked: Bool { call.pick == option.id }

    var body: some View {
        Group {
            if picked, let against = call.against {
                // A link in a button's label can't be clicked, so the button lies behind the words.
                // Its words fade by hand while sending, as a disabled button's do.
                row(against: against)
                    .opacity(sending ? 0.5 : 1)
                    .background {
                        Button(action: choose) { ground.contentShape(Rectangle()) }
                            .plainButton()
                            .disabled(sending)
                            .accessibilityLabel(spoken)
                    }
            } else {
                Button(action: choose) {
                    row(against: nil).background(ground).contentShape(Rectangle())
                }
                .plainButton()
                .disabled(sending)
            }
        }
        .onHover { hovering = $0 }
    }

    private var ground: Color { chosen ? Theme.chosen : hovering ? Theme.hover : .clear }

    private var spoken: String {
        [option.label, option.detail, "pick"].compactMap { $0.map(Markdown.plainLine) }.joined(separator: ", ")
    }

    private func row(against: String?) -> some View {
        HStack(spacing: 10) {
            Radio(on: chosen).allowsHitTesting(false)
            VStack(alignment: .leading, spacing: 1) {
                Group {
                    InlineMarkdownText(option.label, style: .optionLabel, allowLinks: false)
                    if let detail = option.detail {
                        InlineMarkdownText(detail, style: .optionDetail, allowLinks: false)
                    }
                }
                .allowsHitTesting(false)
                .accessibilityHidden(against != nil)
                if let against {
                    InlineMarkdownText(
                        against,
                        style: .optionDetail,
                        prefix: ("Against it: ", Theme.inkSoft, .medium),
                        onOpenURL: onOpenURL
                    )
                    .onTapGesture { if !sending { choose() } }
                    .padding(.top, option.detail == nil ? 0 : 3)
                }
            }
            Spacer(minLength: 8)
            if picked {
                HStack(spacing: 5) {
                    IconView(icon: Icons.brand, size: 12).foregroundStyle(Theme.accent)
                    Text("pick")
                }
                .font(Theme.ui(11))
                .foregroundStyle(Theme.inkDim)
                .allowsHitTesting(false)
                .accessibilityHidden(against != nil)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .frame(minHeight: 34)
    }
}

private struct Radio: View {
    let on: Bool

    var body: some View {
        if on {
            Circle().strokeBorder(Theme.accent, lineWidth: 4).background(Circle().fill(Color.white)).frame(width: 13, height: 13)
        } else {
            Circle().strokeBorder(Theme.inkFaint, lineWidth: 1.5).frame(width: 13, height: 13)
        }
    }
}

/// Words that act, plain until the pointer is on them.
private struct TextButton: View {
    let title: String
    var icon: IconDef?
    let action: () -> Void
    @State private var hovering = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 4) {
                if let icon { IconView(icon: icon, size: 11) }
                Text(title)
            }
            .font(Theme.ui(12, .medium))
            .foregroundStyle(hovering ? Theme.ink : Theme.inkSoft)
            .padding(.horizontal, 7)
            .frame(height: 26)
            .background(RoundedRectangle(cornerRadius: 5).fill(hovering ? Theme.hover : .clear))
            .contentShape(Rectangle())
        }
        .plainButton()
        .onHover { hovering = $0 }
    }
}

private struct GoButton: View {
    let title: String
    let enabled: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Text(title)
                .font(Theme.ui(12, .medium))
                .foregroundStyle(Theme.onAccent)
                .padding(.horizontal, 11)
                .frame(height: 26)
                .background(RoundedRectangle(cornerRadius: 5).fill(Theme.accent))
                .contentShape(Rectangle())
        }
        .plainButton()
        .disabled(!enabled)
        .opacity(enabled ? 1 : 0.5)
    }
}

/// The closed wing's count of calls from every project, the same number the Mac's title bars add up to.
struct CallCount: View {
    let count: Int

    static func width(_ count: Int) -> CGFloat {
        CGFloat(String(count).count) * 7.5 + (count == 1 ? 25 : 31) + 6 + 16
    }

    var body: some View {
        HStack(spacing: 6) {
            Text(count == 1 ? "1 ask" : "\(count) asks")
                .font(Theme.ui(12, .semibold))
                .monospacedDigit()
                .foregroundStyle(Theme.warn)
            StateMark(mark: .needs)
        }
    }
}

/// The calls waiting, first in the agent list: a row each, the one chosen open under its row as its card.
struct CallsInList: View {
    let store: NotchStore
    @Bindable var island: IslandModel
    /// The list's width, which the open card takes less the box it sits in.
    let width: CGFloat

    /// The calls' line at the top of the list, where the list scrolls back to as a card opens.
    static let top = "calls-line"

    var body: some View {
        if let newest = store.calls.first {
            CallsLine(store: store, newest: newest, count: store.calls.count, open: island.callsOpen) {
                withAnimation(Motion.content) { island.callsOpen.toggle() }
            }
            .id(Self.top)
            if island.callsOpen { calls }
        }
    }

    private var calls: some View {
        let open = island.listCall ?? store.calls.first?.id
        return ForEach(store.calls, id: \.id) { call in
            VStack(alignment: .leading, spacing: 0) {
                CallRow(store: store, call: call, open: call.id == open) { island.listCall = call.id }
                if call.id == open, let draft = store.drafts[call.id] {
                    CallCard(store: store, island: island, call: call, draft: draft, width: width - 24, showsWho: false)
                        .padding(.top, 10)
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, call.id == open ? 10 : 0)
            .padding(.bottom, call.id == open ? 2 : 0)
            .background(RoundedRectangle(cornerRadius: 14).fill(call.id == open ? Theme.raised : .clear))
            .padding(.bottom, 2)
        }
    }
}

/// The waiting calls folded to one line at the top of the agent list: how many, the newest question, who asks
/// and how long it has waited. A click unfolds them, and again folds them.
private struct CallsLine: View {
    let store: NotchStore
    let newest: PersonCall
    let count: Int
    let open: Bool
    let toggle: () -> Void
    @State private var hovering = false

    var body: some View {
        Button(action: toggle) {
            HStack(spacing: 10) {
                Circle().fill(Theme.warn).frame(width: 7, height: 7).frame(width: 20, height: 20)
                Text(count == 1 ? "1 ask" : "\(count) asks")
                    .font(Theme.ui(13, .semibold)).foregroundStyle(Theme.ink).fixedSize()
                Text(open ? "" : newest.previewHeadline)
                    .font(Theme.ui(11.5)).foregroundStyle(Theme.inkDim).lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if !open {
                    let whoLabel = newest.asker.agentId.isEmpty ? newest.asker.name : "@\(newest.asker.name)"
                    Text(whoLabel).font(Theme.ui(11)).foregroundStyle(Theme.inkFaint).fixedSize()
                    Text(CallCard.age(newest.raisedAt)).font(Theme.ui(11.5)).monospacedDigit().foregroundStyle(Theme.warn).fixedSize()
                }
                IconView(icon: Icons.chevron, size: 10)
                    .foregroundStyle(Theme.inkDim)
                    .rotationEffect(.degrees(open ? 90 : 0))
            }
            .padding(.horizontal, 12)
            .frame(height: 36)
            .background(RoundedRectangle(cornerRadius: 12).fill(hovering ? Theme.hover : Theme.raised))
            .contentShape(RoundedRectangle(cornerRadius: 12))
        }
        .plainButton()
        .onHover { hovering = $0 }
        .padding(.bottom, 4)
    }
}

/// A picture's name on its corner, such as Now and New on two evidence pages side by side.
struct PictureLabel: View {
    let text: String

    /// An evidence item's own words, when they are short enough to be a name (Now, New), else none.
    static func words(_ words: String) -> String? {
        let trimmed = words.trimmingCharacters(in: .whitespacesAndNewlines)
        let count = trimmed.split(whereSeparator: \.isWhitespace).count
        return !trimmed.isEmpty && trimmed.count <= 20 && count <= 3 ? trimmed : nil
    }

    var body: some View {
        Text(text)
            .font(Theme.ui(11, .medium))
            .lineLimit(1)
            .truncationMode(.tail)
            .foregroundStyle(.white)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(RoundedRectangle(cornerRadius: 5).fill(.black.opacity(0.62)))
            .padding(6)
    }
}

/// A waiting call in the list. Folded, it reads as the Mac's popover's folded rows: the asker's face, the question, who
/// asks and how long it has waited. Open, it is the asker's row, what it works on and the project, over its card.
private struct CallRow: View {
    let store: NotchStore
    let call: PersonCall
    let open: Bool
    let choose: () -> Void
    @State private var hovering = false

    var body: some View {
        let isHuman = call.asker.agentId.isEmpty
        let entry = isHuman ? nil : store.entries.first { $0.agentId == call.asker.agentId }
        let headline = call.previewHeadline
        Button(action: choose) {
            HStack(spacing: 10) {
                AskerLook(call: call, face: entry?.agent?.face)
                Text(open ? entry?.title ?? headline : headline)
                    .font(Theme.ui(13, .semibold)).foregroundStyle(Theme.ink).lineLimit(1)
                Spacer(minLength: 8)
                if open, let project = store.projectName(call.project) {
                    Text(project).font(Theme.ui(11.5)).foregroundStyle(Theme.inkDim).lineLimit(1)
                }
                Text(isHuman ? call.asker.name : "@\(call.asker.name)").font(Theme.ui(11)).foregroundStyle(Theme.inkFaint)
                Text(CallCard.age(call.raisedAt)).font(Theme.ui(11.5)).monospacedDigit().foregroundStyle(Theme.warn)
            }
            .frame(height: 36)
            .contentShape(Rectangle())
        }
        .plainButton()
        .onHover { hovering = $0 }
        .opacity(hovering ? 0.85 : 1)
    }
}

extension PersonCall {
    /// The agent whose chat shows it.
    var desk: String { shownIn?.first ?? asker.agentId }

    var previewHeadline: String {
        let raw = headline.flatMap { $0.isEmpty ? nil : $0 } ?? question
        return Markdown.plainLine(raw)
    }
}

/// Who asks a call: the project's chief wears Sikemux's S, as its rows do; any other agent its own face.
private struct AskerLook: View {
    let call: PersonCall
    let face: AgentFace?

    var body: some View {
        if call.asker.agentId.isEmpty {
            let initial = call.asker.name.trimmingCharacters(in: .whitespaces).first.map { String($0).uppercased() } ?? "?"
            Text(initial)
                .font(Theme.ui(10, .semibold))
                .foregroundStyle(Theme.inkSoft)
                .frame(width: 20, height: 20)
                .background(Circle().fill(Theme.raised))
                .overlay(Circle().strokeBorder(Theme.hairline, lineWidth: 1))
        } else if call.asker.chief == true {
            IconView(icon: Icons.brand, size: 15).foregroundStyle(Theme.accent).frame(width: 20, height: 20)
        } else {
            AgentLook(face: face, provider: call.asker.cli, mark: .needs, size: 20)
        }
    }
}
