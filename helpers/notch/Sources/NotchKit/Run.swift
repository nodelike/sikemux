import AppKit

// The island over the MacBook notch: the agents Sikemux's core runs, what
// they need from the person, and a composer to start another. Sikemux starts
// this helper; it reads the same view of the core that paired phones get.

enum NotchLog {
    private static let formatter: Date.ISO8601FormatStyle = .iso8601
        .year()
        .month()
        .day()
        .time(includingFractionalSeconds: true)

    static func write(_ message: String) {
        let stamp = Date().formatted(formatter)
        let line = "\(stamp) sikemux-notch[pid=\(getpid())]: \(message)\n"
        _ = line.withCString { pointer in
            Darwin.write(STDERR_FILENO, pointer, strlen(pointer))
        }
    }
}

public func runNotch(_ arguments: [String]) -> Never {
    guard let options = Options.parse(arguments) else {
        FileHandle.standardError.write(Data("""
        usage: sikemux-notch --socket PATH --state-dir DIR
               [--core-binary PATH] [--app PATH]
               [--dev [--app-pid PID]]

        """.utf8))
        exit(2)
    }
    guard Handover.claim(stateDir: options.stateDir, dev: options.dev) else { exit(0) }
    CrashReports.start()
    Debug.on = FileManager.default.fileExists(atPath: (options.stateDir as NSString).appendingPathComponent("notch.debug"))
    if options.dev, let pid = options.appPid { exitWith(pid) }
    exitOnTerminate()
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    let delegate = AppDelegate(options: options)
    app.delegate = delegate
    app.run()
    leave(reason: "app run loop ended")
}

private let leavingLock = NSLock()
private var isLeaving = false

private func claimLeaving() -> Bool {
    leavingLock.lock()
    defer { leavingLock.unlock() }
    guard !isLeaving else { return false }
    isLeaving = true
    return true
}

private func leave(reason: String) -> Never {
    if claimLeaving() {
        NotchLog.write("exiting: \(reason)")
        CrashReports.stop()
    }
    exit(0)
}

/// Ends this helper when the dev app that started it ends.
private func exitWith(_ pid: pid_t) {
    guard kill(pid, 0) == 0 else { leave(reason: "app pid \(pid) already gone") }
    let source = DispatchSource.makeProcessSource(identifier: pid, eventMask: .exit, queue: .main)
    source.setEventHandler { leave(reason: "app pid \(pid) exited") }
    source.resume()
    appWatch = source
}

private var appWatch: DispatchSourceProcess?

/// The core and a newer helper end this one with SIGTERM, which a long-running
/// helper was seen to survive, so it ends here whatever else hears it.
private func exitOnTerminate() {
    signal(SIGTERM, SIG_IGN)
    let source = DispatchSource.makeSignalSource(signal: SIGTERM, queue: .global())
    source.setEventHandler { leave(reason: "received SIGTERM") }
    source.resume()
    terminateWatch = source
}

private var terminateWatch: DispatchSourceSignal?

final class AppDelegate: NSObject, NSApplicationDelegate {
    private let store: NotchStore
    private var panels: Panels?

    init(options: Options) {
        Theme.registerFonts(in: nil)
        store = NotchStore(options: options)
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        panels = Panels(store: store)
        store.connect()
    }

    func applicationWillTerminate(_ notification: Notification) {
        if claimLeaving() {
            NotchLog.write("exiting: applicationWillTerminate")
            CrashReports.stop()
        }
    }
}
