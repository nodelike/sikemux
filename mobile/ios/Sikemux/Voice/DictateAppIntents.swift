import AppIntents

/// Exposes zero-friction Back Tap, Action Button, Siri, and AirPods voice shortcuts.
struct SikemuxAppShortcuts: AppShortcutsProvider {
    static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: DictateToChiefIntent(),
            phrases: [
                "Dictate to \(.applicationName)",
                "Dictate to Chief in \(.applicationName)",
                "Voice note in \(.applicationName)",
            ],
            shortTitle: "Dictate to @Chief",
            systemImageName: "mic.fill"
        )
    }
}
