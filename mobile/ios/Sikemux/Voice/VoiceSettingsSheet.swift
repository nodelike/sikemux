import SwiftUI

/// Entry row inside `AccountSheet` (Preferences) that opens the shared Voice settings sheet.
struct VoiceSettingsRow: View {
    @Environment(\.palette) private var palette
    private let store = VoiceStore.shared
    @State private var open = false

    var body: some View {
        InsetActionRow(
            icon: Icons.phone,
            title: "Voice"
        ) {
            Haptics.select()
            open = true
        } end: {
            HStack(spacing: 6) {
                Text(store.config.dictationProvider.label)
                    .font(Theme.ui(12.5))
                    .foregroundStyle(palette.tertiary)
                    .lineLimit(1)
                IconView(icon: Icons.chevron, size: 14)
                    .foregroundStyle(palette.tertiary)
            }
        }
        .sheet(shown: $open, tall: true) {
            VoiceSettingsSheet()
        }
    }
}

/// Shared Voice settings sheet synced defensively with Core `voiceConfigGet` / `voiceConfigSet`.
struct VoiceSettingsSheet: View {
    @Environment(\.palette) private var palette
    private let store = VoiceStore.shared

    var body: some View {
        let cfg = store.config
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Voice")
                    .font(Theme.ui(18, .semibold))
                    .foregroundStyle(palette.ink)
                Text("One voice setup for dictation and live calls across your hosts and phone.")
                    .font(Theme.ui(13))
                    .foregroundStyle(palette.tertiary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .padding(.horizontal, 2)
            .padding(.bottom, 12)

            InsetSectionLabel("Engine", first: true)
            InsetCard {
                ForEach(Array(DictationProvider.choices.enumerated()), id: \.element.id) { idx, provider in
                    if idx > 0 { InsetDivider() }
                    Button {
                        Haptics.select()
                        store.updateConfig { $0.dictationProvider = provider }
                    } label: {
                        HStack(spacing: 10) {
                            Text(provider.label)
                                .font(Theme.ui(14))
                                .foregroundStyle(palette.ink)
                            Spacer()
                            if cfg.dictationProvider == provider {
                                IconView(icon: Icons.check, size: 14)
                                    .foregroundStyle(palette.accent)
                            }
                        }
                        .padding(.horizontal, 14)
                        .frame(minHeight: 44)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(ActiveFill(radius: 0))
                }
            }

            InsetSectionLabel("Speaking voice")
            InsetCard {
                HStack(spacing: 6) {
                    ForEach(VoiceTone.choices) { tone in
                        let selected = cfg.speakingVoice == tone
                        Button {
                            Haptics.select()
                            store.updateConfig { $0.speakingVoice = tone }
                        } label: {
                            Text(tone.label)
                                .font(Theme.ui(13, selected ? .semibold : .regular))
                                .foregroundStyle(selected ? palette.ink : palette.tertiary)
                                .frame(maxWidth: .infinity)
                                .frame(height: 34)
                                .background(
                                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                                        .fill(selected ? palette.raised : Color.clear)
                                )
                                .overlay(
                                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                                        .strokeBorder(selected ? palette.borderStrong : Color.clear, lineWidth: 1)
                                )
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(6)
            }

            InsetSectionLabel("Defaults")
            InsetCard {
                HStack(spacing: 10) {
                    Text("Default agent")
                        .font(Theme.ui(14))
                        .foregroundStyle(palette.ink)
                    Spacer()
                    Text(cfg.defaultAgent)
                        .font(Theme.mono(13))
                        .foregroundStyle(palette.accent)
                }
                .padding(.horizontal, 14)
                .frame(minHeight: 44)
                InsetDivider()
                SwitchRow(
                    icon: Icons.check,
                    title: "Clean up dictation",
                    isOn: Binding(
                        get: { store.config.polishEnabled },
                        set: { value in store.updateConfig { $0.polishEnabled = value } }
                    )
                ) {
                    Text("Remove filler words and match your team's names and files.")
                        .font(Theme.ui(12))
                        .foregroundStyle(palette.tertiary)
                }
                InsetDivider()
                SwitchRow(
                    icon: Icons.eye,
                    title: "Live captions",
                    isOn: Binding(
                        get: { store.config.liveCaptions },
                        set: { value in store.updateConfig { $0.liveCaptions = value } }
                    )
                )
                InsetDivider()
                SwitchRow(
                    icon: Icons.message,
                    title: "Save calls to chat",
                    isOn: Binding(
                        get: { store.config.saveCallsToChat },
                        set: { value in store.updateConfig { $0.saveCallsToChat = value } }
                    )
                )
            }

            if !cfg.syncedWithCore {
                Text("Saved on this phone. Syncs automatically when connected to an updated host.")
                    .font(Theme.ui(12))
                    .foregroundStyle(palette.tertiary)
                    .padding(.horizontal, 4)
                    .padding(.top, 10)
            }

            QuickDictationSettings()
        }
        .padding(.bottom, 16)
    }
}
