import Foundation
import Sentry

/// Sends the helper's crashes, hangs and sessions to Sentry. Only builds the release workflow
/// publishes carry its address in their Info.plist, and they send only while the person shares
/// usage data, has been shown that choice, and `DO_NOT_TRACK` is unset. Paths are sent with the
/// home folder written `~`.
/// The SDK starts its own sessions when an app becomes active, which this accessory never does,
/// so each run starts and ends its session here.
enum CrashReports {
    static func start() {
        let info = Bundle.main.infoDictionary ?? [:]
        guard let dsn = info["SikemuxSentryDSN"] as? String, !dsn.isEmpty else { return }
        guard allowed() else { return forget() }
        let version = info["CFBundleShortVersionString"] as? String ?? "0"
        SentrySDK.start { options in
            options.dsn = dsn
            options.cacheDirectoryPath = waiting.path
            options.urlSession = OnlyWhileShared.session()
            options.releaseName = "sikemux@\(version)"
            options.environment = info["SikemuxSentryEnvironment"] as? String ?? "dev"
            options.sendDefaultPii = false
            options.maxBreadcrumbs = 50
            options.enableAutoSessionTracking = false
            options.enableMemoryIntrospection = false
            options.beforeSend = { event in
                guard allowed() else { return nil }
                event.serverName = nil
                let user = event.user ?? User()
                user.ipAddress = "0.0.0.0"
                event.user = user
                event.tags = (event.tags ?? [:]).merging(
                    ["process": "notch", "channel": version.contains("-nightly.") ? "nightly" : "stable"]
                ) { kept, _ in kept }
                return withoutHome(withoutRegisters(event))
            }
        }
        SentrySDK.startSession()
    }

    /// Ends this run's session as one that exited well, and sends what is waiting.
    static func stop() {
        guard SentrySDK.isEnabled else { return }
        guard allowed() else { return forget() }
        SentrySDK.endSession()
        SentrySDK.flush(timeout: 2)
    }

    private static var hangPauses = 0

    /// Pauses Sentry's AppHang watchdog around main-thread AppKit calls that block on macOS XPC
    /// services, resuming on the next main run-loop turn after the watchdog's ping drains.
    static func withoutAppHangTracking<T>(_ body: () -> T) -> T {
        dispatchPrecondition(condition: .onQueue(.main))
        let pause = SentrySDK.isEnabled
        if pause {
            if hangPauses == 0 { AppHangControl.type.pause() }
            hangPauses += 1
        }
        defer {
            if pause {
                DispatchQueue.main.async {
                    hangPauses -= 1
                    if hangPauses == 0, SentrySDK.isEnabled { AppHangControl.type.resume() }
                }
            }
        }
        return body()
    }

    /// Where reports wait to be sent, the helper's own so it can drop them.
    private static let waiting = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
        .appendingPathComponent("com.nodelike.sikemux/notch-crash-reports")

    fileprivate static func forget() {
        try? FileManager.default.removeItem(at: waiting)
    }

    fileprivate static func allowed() -> Bool {
        let environment = ProcessInfo.processInfo.environment
        let optedOut = ["DO_NOT_TRACK", "CI"].contains { name in
            let value = (environment[name] ?? "").trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            return !["", "0", "false", "no", "off"].contains(value)
        }
        let preferences = FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Application Support/com.nodelike.sikemux/preferences.json")
        guard !optedOut,
              let data = try? Data(contentsOf: preferences),
              let saved = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
        else { return false }
        return (saved["shareUsageData"] as? Bool ?? true) && (saved["onboardingComplete"] as? Bool ?? false)
    }

    /// What the registers held may be the person's own text.
    private static func withoutRegisters(_ event: Sentry.Event) -> Sentry.Event {
        for exception in event.exceptions ?? [] { exception.stacktrace?.registers = [:] }
        for thread in event.threads ?? [] { thread.stacktrace?.registers = [:] }
        return event
    }

    private static func withoutHome(_ event: Sentry.Event) -> Sentry.Event {
        let home = NSHomeDirectory()
        guard home.count > 1 else { return event }
        let tilde = { (text: String?) in text?.replacingOccurrences(of: home, with: "~") }
        event.debugMeta?.forEach { image in image.codeFile = tilde(image.codeFile) }
        event.exceptions?.forEach { exception in exception.value = tilde(exception.value) ?? "" }
        event.breadcrumbs?.forEach { breadcrumb in breadcrumb.message = tilde(breadcrumb.message) }
        event.message = event.message.map { SentryMessage(formatted: tilde($0.formatted) ?? "") }
        return event
    }
}

/// Refuses each request the SDK makes once sharing is off, since the SDK sends what it queued
/// earlier without asking anyone, and drops what waits.
private final class OnlyWhileShared: URLProtocol {
    static func session() -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [OnlyWhileShared.self] + (configuration.protocolClasses ?? [])
        return URLSession(configuration: configuration)
    }

    override class func canInit(with request: URLRequest) -> Bool { !CrashReports.allowed() }

    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        CrashReports.forget()
        client?.urlProtocol(self, didFailWithError: URLError(.cancelled))
    }

    override func stopLoading() {}
}

private protocol AppHangControlling {
    static func pause()
    static func resume()
}

private enum AppHangControl: AppHangControlling {
    static let type: AppHangControlling.Type = AppHangControl.self

    @available(*, deprecated)
    static func pause() { SentrySDK.pauseAppHangTracking() }

    @available(*, deprecated)
    static func resume() { SentrySDK.resumeAppHangTracking() }
}
