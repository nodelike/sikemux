import Foundation

enum CoreLinkError: Error {
    case closed
    case refused(String)

    var message: String {
        switch self {
        case .closed: return "Sikemux's core went away"
        case .refused(let message): return message
        }
    }
}

/// One connection to the core, speaking its frames: a 4-byte big-endian length,
/// a kind byte, then JSON for control frames. Callbacks arrive on the main queue.
final class CoreLink {
    /// Reads the answer to one request out of the frame that carries it.
    private typealias Reply = (Result<Data, CoreLinkError>) -> Void

    /// The kind byte and the core's largest payload.
    private static let maxFrameLength = 1 + WireProtocol.maxFrameBytes
    private static let writeTimeoutSeconds = 5

    var onReady: (() -> Void)?
    var onEvent: ((Event) -> Void)?
    var onClose: ((String?) -> Void)?

    private let socketPath: String
    private let queue = DispatchQueue(label: "com.nodelike.sikemux.notch.core")
    private let decoder = JSONDecoder()
    private let encoder = JSONEncoder()
    private var fd: Int32 = -1
    private var source: DispatchSourceRead?
    private var readChunk = [UInt8](repeating: 0, count: 64 * 1024)
    private var buffer: [UInt8] = []
    private var readOffset = 0
    private var nextRequest: UInt64 = 1
    private var replies: [UInt64: Reply] = [:]
    private var closed = false
    private var lastViewPayload: Data?
    private var lastDecodedView: DeviceView?
    private lazy var views = ViewThrottle { [weak self] view in self?.onEvent?(.deviceView(view: view)) }

    init(socket: String) {
        socketPath = socket
    }

    /// False when nothing listens on the socket.
    func connect() -> Bool {
        guard var address = UnixAddress.of(socketPath) else { return false }
        let descriptor = socket(AF_UNIX, SOCK_STREAM, 0)
        guard descriptor >= 0 else { return false }
        let connected = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.connect(descriptor, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard connected == 0 else {
            Darwin.close(descriptor)
            return false
        }
        var on: Int32 = 1
        setsockopt(descriptor, SOL_SOCKET, SO_NOSIGPIPE, &on, socklen_t(MemoryLayout<Int32>.size))
        var timeout = timeval(tv_sec: Self.writeTimeoutSeconds, tv_usec: 0)
        setsockopt(descriptor, SOL_SOCKET, SO_SNDTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        fd = descriptor
        let source = DispatchSource.makeReadSource(fileDescriptor: descriptor, queue: queue)
        source.setEventHandler { [weak self] in self?.readAvailable() }
        source.resume()
        self.source = source
        queue.async {
            self.write(Hello())
        }
        return true
    }

    func request<A: CoreAsk>(_ request: A, reply: ((Result<A.Answer, CoreLinkError>) -> Void)? = nil) {
        queue.async {
            guard !self.closed else {
                DispatchQueue.main.async { reply?(.failure(.closed)) }
                return
            }
            let id = self.nextRequest
            self.nextRequest += 1
            if let reply {
                let decoder = self.decoder
                self.replies[id] = { heard in
                    let answer = heard.flatMap { payload in
                        Result { try decoder.decode(Answered<A.Answer>.self, from: payload).response }
                            .mapError { error in
                                Self.log("failed to decode \(A.op) reply: \(error)")
                                return CoreLinkError.refused("the core answered with something the notch cannot read")
                            }
                    }
                    DispatchQueue.main.async { reply(answer) }
                }
            }
            self.write(Sent(requestId: id, request: request))
        }
    }

    func close() {
        queue.async { self.finish(nil) }
    }

    private func write<Message: Encodable>(_ message: Message) {
        guard !closed, fd >= 0 else { return }
        let json: Data
        do {
            json = try encoder.encode(message)
        } catch {
            Self.log("failed to encode core frame: \(error)")
            return
        }
        guard json.count + 1 <= Self.maxFrameLength else {
            Self.log("refused to send oversized core frame (\(json.count + 1) bytes)")
            return
        }
        var frame = [UInt8]()
        let length = UInt32(json.count + 1).bigEndian
        withUnsafeBytes(of: length) { frame.append(contentsOf: $0) }
        frame.append(0)
        frame.append(contentsOf: json)
        var offset = 0
        while offset < frame.count {
            let written = frame[offset...].withUnsafeBytes { Darwin.write(fd, $0.baseAddress, $0.count) }
            if written < 0 {
                if errno == EINTR { continue }
                if errno == EAGAIN || errno == EWOULDBLOCK {
                    finish("timed out writing to the core")
                } else {
                    finish("could not write to the core")
                }
                return
            }
            if written == 0 {
                finish("could not write to the core")
                return
            }
            offset += written
        }
    }

    private func readAvailable() {
        guard !closed, fd >= 0 else { return }
        var count: Int
        repeat {
            count = readChunk.withUnsafeMutableBytes { Darwin.read(fd, $0.baseAddress, $0.count) }
        } while count < 0 && errno == EINTR
        if count < 0 {
            if errno == EAGAIN || errno == EWOULDBLOCK { return }
            finish(nil)
            return
        }
        guard count > 0 else {
            finish(nil)
            return
        }
        buffer.append(contentsOf: readChunk[0..<count])
        while !closed, buffer.count - readOffset >= 4 {
            let length = (Int(buffer[readOffset]) << 24)
                | (Int(buffer[readOffset + 1]) << 16)
                | (Int(buffer[readOffset + 2]) << 8)
                | Int(buffer[readOffset + 3])
            guard length > 0, length <= Self.maxFrameLength else {
                finish("the core sent a frame of \(length) bytes, which is out of range")
                return
            }
            let end = readOffset + 4 + length
            guard buffer.count >= end else { break }
            if buffer[readOffset + 4] == 0 { handle(Data(buffer[(readOffset + 5)..<end])) }
            readOffset = end
        }
        if readOffset == buffer.count {
            buffer.removeAll(keepingCapacity: buffer.capacity <= 512 * 1024)
            readOffset = 0
        } else if readOffset >= 64 * 1024, readOffset * 2 >= buffer.count {
            buffer.removeFirst(readOffset)
            readOffset = 0
        }
    }

    private func handle(_ payload: Data) {
        if payload == lastViewPayload { return }
        let message: Incoming
        do {
            message = try decoder.decode(Incoming.self, from: payload)
        } catch {
            Self.log("failed to decode core frame: \(error)")
            return
        }
        switch message.type {
        case "helloAck":
            DispatchQueue.main.async { self.onReady?() }
        case "helloRejected":
            finish(message.message ?? "the core speaks another protocol version")
        case "response":
            guard let id = message.requestId, let reply = replies.removeValue(forKey: id) else { return }
            reply(.success(payload))
        case "error":
            guard let id = message.requestId, let reply = replies.removeValue(forKey: id) else { return }
            reply(.failure(.refused(message.message ?? "the core refused")))
        case "event":
            guard let event = message.event else { return }
            if case .deviceView(let view) = event {
                lastViewPayload = payload
                let last = lastDecodedView
                if let last, DeviceView.sameNotchContent(view, last) { return }
                lastDecodedView = view
                views.send(view, now: last.map { view.isUrgent(after: $0) } ?? true)
            } else {
                DispatchQueue.main.async { self.onEvent?(event) }
            }
        default:
            break
        }
    }

    private func finish(_ reason: String?) {
        guard !closed else { return }
        closed = true
        lastViewPayload = nil
        lastDecodedView = nil
        buffer.removeAll()
        readOffset = 0
        views.drop()
        source?.cancel()
        source = nil
        if fd >= 0 {
            Darwin.close(fd)
            fd = -1
        }
        let pending = replies
        replies.removeAll()
        for reply in pending.values { reply(.failure(.closed)) }
        DispatchQueue.main.async { self.onClose?(reason) }
    }

    private static func log(_ message: String) {
        FileHandle.standardError.write(Data("sikemux-notch: \(message)\n".utf8))
    }
}

/// Hands the newest view to the main queue, at most one each `interval` while agents stream, so
/// a burst never replays stale views back to back. A view sent `now` skips the wait.
final class ViewThrottle: @unchecked Sendable {
    private enum Flush { case none, later, now }

    private let interval: TimeInterval
    private let deliver: (DeviceView) -> Void
    private let lock = NSLock()
    private var pending: DeviceView?
    private var flush = Flush.none
    private var later: DispatchWorkItem?
    private var lastDelivered: DispatchTime?

    init(interval: TimeInterval = 0.175, deliver: @escaping (DeviceView) -> Void) {
        self.interval = interval
        self.deliver = deliver
    }

    func send(_ view: DeviceView, now urgent: Bool) {
        lock.lock()
        defer { lock.unlock() }
        pending = view
        let due = lastDelivered.map { $0 + interval } ?? .now()
        if urgent || due <= .now() {
            guard flush != .now else { return }
            later?.cancel()
            later = nil
            flush = .now
            DispatchQueue.main.async { [weak self] in self?.deliverPending() }
        } else if flush == .none {
            let work = DispatchWorkItem { [weak self] in self?.deliverPending() }
            later = work
            flush = .later
            DispatchQueue.main.asyncAfter(deadline: due, execute: work)
        }
    }

    func drop() {
        lock.lock()
        pending = nil
        lock.unlock()
    }

    private func deliverPending() {
        lock.lock()
        let latest = pending
        pending = nil
        later = nil
        flush = .none
        lock.unlock()
        guard let latest else { return }
        deliver(latest)
        lock.lock()
        lastDelivered = .now()
        lock.unlock()
    }
}

private struct Hello: Encodable {
    let type = "hello"
    let `protocol` = WireProtocol.name
    let version = WireProtocol.version
}

/// A request as the core reads it: the request's own fields beside its `op`.
private struct Sent<A: CoreAsk>: Encodable {
    let requestId: UInt64
    let request: A

    private enum Keys: String, CodingKey { case type, requestId, request }
    private enum Op: String, CodingKey { case op }

    func encode(to encoder: Encoder) throws {
        var message = encoder.container(keyedBy: Keys.self)
        try message.encode("request", forKey: .type)
        try message.encode(requestId, forKey: .requestId)
        let body = message.superEncoder(forKey: .request)
        try request.encode(to: body)
        var op = body.container(keyedBy: Op.self)
        try op.encode(A.op, forKey: .op)
    }
}

/// What the notch reads of every frame from the core; an answer is read again by the request that asked.
private struct Incoming: Decodable {
    let type: String
    let requestId: UInt64?
    let message: String?
    let event: Event?
}

private struct Answered<Answer: Decodable>: Decodable {
    let response: Answer
}

enum UnixAddress {
    /// Nil for a path too long for a socket address.
    static func of(_ path: String) -> sockaddr_un? {
        var address = sockaddr_un()
        address.sun_family = sa_family_t(AF_UNIX)
        let bytes = Array(path.utf8)
        guard bytes.count < MemoryLayout.size(ofValue: address.sun_path) else { return nil }
        withUnsafeMutableBytes(of: &address.sun_path) { raw in
            raw.copyBytes(from: bytes)
            raw[bytes.count] = 0
        }
        return address
    }
}

/// A socket in the folder beside the core's that the core writes to whenever
/// it starts, stops or opens a window, so the notch tries the core again then
/// rather than on a timer.
final class CoreWaiter {
    private let path: String
    private let descriptor: Int32
    private let source: DispatchSourceRead

    init?(socket: String, woken: @escaping () -> Void) {
        let folder = socket + ".waiting"
        mkdir(folder, 0o700)
        path = folder + "/notch-\(getpid())"
        unlink(path)
        guard var address = UnixAddress.of(path) else { return nil }
        let descriptor = Darwin.socket(AF_UNIX, SOCK_DGRAM, 0)
        guard descriptor >= 0 else { return nil }
        let bound = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(descriptor, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard bound == 0 else {
            Darwin.close(descriptor)
            return nil
        }
        _ = fcntl(descriptor, F_SETFL, O_NONBLOCK)
        self.descriptor = descriptor
        source = DispatchSource.makeReadSource(fileDescriptor: descriptor, queue: .main)
        source.setEventHandler { [descriptor] in
            var signal: UInt8 = 0
            while recv(descriptor, &signal, 1, 0) > 0 {}
            woken()
        }
        source.resume()
    }

    deinit {
        source.cancel()
        Darwin.close(descriptor)
        unlink(path)
    }
}

/// Starts the core with the host's `start` command, which goes through the login
/// item when one is installed, so no second core runs beside it. `done` runs on the
/// main queue once the command ends: the core answers by then, or `start` gave up.
enum CoreStarter {
    static func start(_ options: Options, done: @escaping () -> Void) {
        guard let binary = options.coreBinary else { return done() }
        var environment = ProcessInfo.processInfo.environment
        environment["SIKEMUX_CORE_SOCKET"] = options.socket
        DispatchQueue.global(qos: .userInitiated).async {
            let argv: [UnsafeMutablePointer<CChar>?] = [strdup(binary), strdup("start"), nil]
            let envp: [UnsafeMutablePointer<CChar>?] = environment.map { strdup("\($0.key)=\($0.value)") } + [nil]
            defer { (argv + envp).forEach { free($0) } }
            var attributes: posix_spawnattr_t?
            posix_spawnattr_init(&attributes)
            defer { posix_spawnattr_destroy(&attributes) }
            posix_spawnattr_setflags(&attributes, Int16(POSIX_SPAWN_CLOEXEC_DEFAULT))
            var actions: posix_spawn_file_actions_t?
            posix_spawn_file_actions_init(&actions)
            defer { posix_spawn_file_actions_destroy(&actions) }
            posix_spawn_file_actions_addopen(&actions, 0, "/dev/null", O_RDONLY, 0)
            posix_spawn_file_actions_addinherit_np(&actions, 1)
            posix_spawn_file_actions_addinherit_np(&actions, 2)
            var pid: pid_t = 0
            if posix_spawn(&pid, binary, &actions, &attributes, argv, envp) == 0 { waitpid(pid, nil, 0) }
            DispatchQueue.main.async(execute: done)
        }
    }
}
