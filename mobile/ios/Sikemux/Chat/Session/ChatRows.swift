import Foundation

/// A chat as the phone holds it: how it stands, its rows, and each subagent's own rows.
struct ChatRows: Codable, Equatable, Sendable {
    /// The head as the core last sent it, field by field, so a change of some fields keeps the rest.
    private(set) var headFields: [String: JSONValue]
    private(set) var head: ChatHead
    var messages: [ChatMessage]
    var subagentRows: [String: [ChatMessage]]
    /// Earlier rows start before this event; the core pages back to them.
    var olderBefore: Int?

    static let empty: ChatRows = {
        let head = ChatHead(
            connection: .connecting, running: false, turned: false, permissionMode: .unknown, commands: [],
            capabilities: ChatCapabilities(steering: false, editing: false), setup: .object([:]), permissions: [],
            tasks: [], runningSubagents: [], queued: [], triggers: [], earlierLost: false)
        guard case .object(let fields) = encodeJSON(head) else { fatalError("a chat head is a JSON object") }
        return ChatRows(headFields: fields, head: head, messages: [], subagentRows: [:], olderBefore: nil)
    }()

    init(
        headFields: [String: JSONValue], head: ChatHead, messages: [ChatMessage], subagentRows: [String: [ChatMessage]],
        olderBefore: Int?
    ) {
        self.headFields = headFields
        self.head = head
        self.messages = messages
        self.subagentRows = subagentRows
        self.olderBefore = olderBefore
    }

    init(view: ChatView) {
        var fields = Self.empty.headFields
        if case .object(let sent) = encodeJSON(view.head) {
            for (key, value) in sent { fields[key] = value }
        }
        self.init(
            headFields: fields, head: view.head, messages: view.rows, subagentRows: view.subagents ?? [:],
            olderBefore: view.olderBefore)
    }

    var running: Bool { head.running }
    /// Nil until the core sends the chat's head, or when it names a mode this build does not know.
    var permissionMode: PermissionMode? { head.permissionMode == .unknown ? nil : head.permissionMode }

    mutating func mergeHead(_ set: JSONValue) {
        guard case .object(let changed) = set else { return }
        var candidate = headFields
        for (key, value) in changed {
            Self.applyHeadField(&candidate, key: key, value: value)
        }
        if let read: ChatHead = decodeJSON(.object(candidate)) {
            headFields = candidate
            head = read
            return
        }
        for (key, value) in changed {
            var step = headFields
            Self.applyHeadField(&step, key: key, value: value)
            if let read: ChatHead = decodeJSON(.object(step)) {
                headFields = step
                head = read
            }
        }
    }

    private static func applyHeadField(_ fields: inout [String: JSONValue], key: String, value: JSONValue) {
        if value == .null && key != "setup" {
            fields[key] = nil
        } else {
            fields[key] = value
        }
    }

    mutating func setHead(_ edit: (inout ChatHead) -> Void) {
        edit(&head)
        if case .object(let fields) = encodeJSON(head) { headFields = fields }
    }

    /// Rows from before the first one held go above it.
    mutating func addPage(_ page: ChatPage) {
        let held = Set(messages.map(\.id))
        messages = page.rows.filter { !held.contains($0.id) } + messages
        subagentRows = (page.subagents ?? [:]).merging(subagentRows) { _, kept in kept }
        olderBefore = page.olderBefore
    }
}

/// What a batch of the core's changes touched, so the transcript redraws only those rows.
struct Touched: Sendable {
    var rows = Set<String>()
    /// The rows were replaced or cut, so every one is drawn again.
    var all = false
    var head = false

    mutating func formUnion(_ other: Touched) {
        rows.formUnion(other.rows)
        all = all || other.all
        head = head || other.head
    }
}

extension ChatRows {
    /// The chat with the core's changes made.
    mutating func apply(_ changes: [ChatChange], touched: inout Touched) {
        var index: [String: Int]? = changes.count > 1 ? Self.buildIndex(messages) : nil
        for change in changes { apply(change, touched: &touched, index: &index) }
    }

    private static func buildIndex(_ rows: [ChatMessage]) -> [String: Int] {
        var map = [String: Int](minimumCapacity: rows.count)
        for (at, row) in rows.enumerated() { map[row.id] = at }
        return map
    }

    private mutating func apply(_ change: ChatChange, touched: inout Touched, index: inout [String: Int]?) {
        switch change {
        case .head(let head):
            mergeHead(head.set)
            touched.head = true
        case .row(let change):
            if change.in == nil, index != nil {
                if let at = index?[change.row.id] {
                    messages[at] = change.row
                } else {
                    index?[change.row.id] = messages.count
                    messages.append(change.row)
                }
                touched.rows.insert(change.row.id)
            } else {
                within(change.in, &touched, change.row.id) { rows in
                    if let at = rows.lastIndex(where: { $0.id == change.row.id }) {
                        rows[at] = change.row
                    } else {
                        rows.append(change.row)
                    }
                }
            }
        case .part(let change):
            editRow(change.in, change.row, &touched, index) { row in
                if let at = row.parts.firstIndex(where: { $0.id == change.part.id }) {
                    row.parts[at] = change.part
                } else {
                    row.parts.append(change.part)
                }
            }
        case .text(let change):
            editRow(change.in, change.row, &touched, index) { row in
                guard let at = row.parts.firstIndex(where: { $0.id == change.part }) else { return }
                row.parts[at].append(change.text, change.md)
            }
        case .set(let change):
            guard case .object(let set) = change.set else { return }
            editRow(change.in, change.row, &touched, index) { row in
                Self.patchMessage(&row, patch: set)
            }
        case .keep(let keep):
            let kept = Set(keep.rows)
            if let first = messages.firstIndex(where: { kept.contains($0.id) }) {
                messages = Array(messages[..<first]) + messages[first...].filter { kept.contains($0.id) }
            } else {
                messages = []
            }
            if index != nil { index = Self.buildIndex(messages) }
            touched.all = true
        case .drop(let drop):
            if let at = messages.firstIndex(where: { $0.id == drop.from }) {
                messages.removeSubrange(at...)
                if index != nil { index = Self.buildIndex(messages) }
            }
            touched.all = true
        case .view(let view):
            self = ChatRows(view: view.view)
            if index != nil { index = Self.buildIndex(messages) }
            touched.all = true
            touched.head = true
        case .unknown:
            break
        }
    }

    private mutating func editRow(
        _ session: String?, _ rowId: String, _ touched: inout Touched, _ index: [String: Int]?,
        _ edit: (inout ChatMessage) -> Void
    ) {
        if let session {
            var rows = subagentRows[session] ?? []
            if let at = rows.lastIndex(where: { $0.id == rowId }) {
                edit(&rows[at])
                subagentRows[session] = rows
            }
            touched.head = true
            return
        }
        let at = index != nil ? index?[rowId] : messages.lastIndex(where: { $0.id == rowId })
        if let at { edit(&messages[at]) }
        touched.rows.insert(rowId)
    }

    /// Patches known ChatMessage fields directly instead of round-tripping large PartTree ASTs through JSON.
    private static func patchMessage(_ row: inout ChatMessage, patch: [String: JSONValue]) {
        guard !patch.isEmpty else { return }
        var next = row
        for (key, value) in patch {
            switch key {
            case "id": guard decodeField(value, into: &next.id) else { return }
            case "role": guard decodeField(value, into: &next.role) else { return }
            case "promptId": guard decodeOptional(value, into: &next.promptId) else { return }
            case "parts": guard decodeField(value, into: &next.parts) else { return }
            case "attachments": guard decodeOptional(value, into: &next.attachments) else { return }
            case "context": guard decodeOptional(value, into: &next.context) else { return }
            case "spans": guard decodeOptional(value, into: &next.spans) else { return }
            case "letters": guard decodeOptional(value, into: &next.letters) else { return }
            case "sentAt": guard decodeOptional(value, into: &next.sentAt) else { return }
            case "endedAt": guard decodeOptional(value, into: &next.endedAt) else { return }
            case "opensTurn": guard decodeOptional(value, into: &next.opensTurn) else { return }
            case "meta": guard decodeOptional(value, into: &next.meta) else { return }
            case "fold": guard decodeOptional(value, into: &next.fold) else { return }
            case "team": guard decodeOptional(value, into: &next.team) else { return }
            case "chips": guard decodeOptional(value, into: &next.chips) else { return }
            case "named": guard decodeOptional(value, into: &next.named) else { return }
            case "leftOut": guard decodeOptional(value, into: &next.leftOut) else { return }
            case "fromEvent": guard decodeOptional(value, into: &next.fromEvent) else { return }
            case "ask": guard decodeOptional(value, into: &next.ask) else { return }
            default:
                guard case .object(var fields) = encodeJSON(row) else { return }
                for (k, v) in patch { fields[k] = v == .null ? nil : v }
                if let merged: ChatMessage = decodeJSON(.object(fields)) { row = merged }
                return
            }
        }
        row = next
    }

    private static func decodeField<T: Decodable>(_ value: JSONValue, into target: inout T) -> Bool {
        guard let decoded: T = decodeJSON(value) else { return false }
        target = decoded
        return true
    }

    private static func decodeOptional<T: Decodable>(_ value: JSONValue, into target: inout T?) -> Bool {
        if value == .null {
            target = nil
            return true
        }
        guard let decoded: T = decodeJSON(value) else { return false }
        target = decoded
        return true
    }

    private mutating func within(
        _ session: String?, _ touched: inout Touched, _ row: String, _ change: (inout [ChatMessage]) -> Void
    ) {
        if let session {
            change(&subagentRows[session, default: []])
            touched.head = true
        } else {
            change(&messages)
            touched.rows.insert(row)
        }
    }
}

extension ChatPart {
    var id: String {
        switch self {
        case .text(let part): part.id
        case .thought(let part): part.id
        case .content(let part): part.id
        case .tool(let part): part.id
        case .subagent(let part): part.id
        case .notice(let part): part.id
        case .tasks(let part): part.id
        case .agentNotice(let part): part.id
        case .account(let part): part.id
        case .rotation(let part): part.id
        case .contextHandoff(let part): part.id
        case .unknown(let kind): kind
        }
    }

    /// Text written on to the end of a text or thought part, with its tree following while each change fits.
    mutating func append(_ text: String, _ change: MdChange?) {
        switch self {
        case .text(var part):
            let from = part.text
            part.text += text
            part.md = nextTree(part.md, change, from, part.text)
            self = .text(part)
        case .thought(var part):
            let from = part.text
            part.text += text
            part.md = nextTree(part.md, change, from, part.text)
            self = .thought(part)
        default:
            break
        }
    }
}

/// A part's tree follows the core's changes while each one starts at the text the tree was made from and ends at the
/// text it reaches; one that does not loses it until the core sends a whole tree.
private func nextTree(_ tree: PartTree?, _ change: MdChange?, _ from: String, _ text: String) -> PartTree? {
    guard let change else { return tree }
    var whole = false
    if case .list(let first) = change.o.first, first.p.isEmpty, first.at == 0 { whole = true }
    if !whole && tree?.n != from.utf16.count { return nil }
    var blocks = whole ? [] : tree?.blocks ?? []
    for op in change.o { MdPatch.apply(op, to: &blocks) }
    return change.n == text.utf16.count ? PartTree(blocks: blocks, n: change.n) : nil
}

/// The core sends a head's and a row's changes field by field, so they are laid over the JSON of what is held and read
/// back; a change this build cannot read leaves what is held as it was.
func decodeJSON<T: Decodable>(_ value: JSONValue) -> T? {
    do {
        return try JSONDecoder().decode(T.self, from: JSONEncoder().encode(value))
    } catch {
        print("sikemux: could not read a chat change as \(T.self): \(error)")
        return nil
    }
}

func encodeJSON<T: Encodable>(_ value: T) -> JSONValue {
    do {
        return try JSONDecoder().decode(JSONValue.self, from: JSONEncoder().encode(value))
    } catch {
        print("sikemux: could not write \(T.self) as JSON: \(error)")
        return .null
    }
}

extension ChatRows {
    var permissions: [PermissionAsk] {
        get { head.permissions }
        set { setHead { $0.permissions = newValue } }
    }

    var queued: [QueuedMessage] { head.queued }
    var changingMode: Bool { head.changingMode == true }
    var draft: ChatDraft? { head.draft }
    var model: ConfigPicker? { head.model }
    var modelsUnread: ChatFailure? { head.connection == .ready ? nil : head.modelsUnread }
    var effort: ConfigPicker? { head.effort }
    var speed: ConfigPicker? { head.speed }
    var sessionMode: ConfigPicker? { head.sessionMode }
    var usage: ContextUsage? { head.usage }
    var commands: [ChatCommandInfo] { head.commands }
}
