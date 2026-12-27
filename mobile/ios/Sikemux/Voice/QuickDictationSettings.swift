import SwiftUI

/// Where quick dictation goes by default, and the ways to start it without opening the app.
struct QuickDictationSettings: View {
    @Environment(\.palette) private var palette
    @State private var pinned = DictationTargetPrefs.pinnedProject()
    @State private var choosing = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            InsetSectionLabel("Quick dictation")
            InsetCard { defaultProject }
            if choosing {
                DictateProjectList(chosen: chosen, none: String(localized: "Last used project")) { next in
                    pinned = next.map {
                        PinnedDictationProject(core: $0.core, projectId: $0.projectId, projectName: $0.projectName)
                    }
                    DictationTargetPrefs.setPinnedProject(pinned)
                    choosing = false
                }
                .padding(.top, 8)
            }
            InsetSectionLabel("Start from anywhere")
            InsetCard {
                ForEach(Array(Self.tips.enumerated()), id: \.offset) { index, tip in
                    if index > 0 { InsetDivider(inset: 14) }
                    VStack(alignment: .leading, spacing: 3) {
                        Text(tip.name).font(Theme.ui(14)).foregroundStyle(palette.ink)
                        Text(tip.how).font(Theme.ui(12.5)).foregroundStyle(palette.tertiary).lineSpacing(1.5)
                    }
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 11)
                    .accessibilityElement(children: .combine)
                }
            }
            if Lock.shared.on {
                Text(faceIDNote)
                    .font(Theme.ui(12))
                    .foregroundStyle(palette.tertiary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, 4)
                    .padding(.top, 10)
            }
        }
    }

    private var defaultProject: some View {
        Button {
            Haptics.select()
            choosing.toggle()
        } label: {
            HStack(spacing: 10) {
                Text("Default project").font(Theme.ui(14)).foregroundStyle(palette.ink).fixedSize()
                Spacer(minLength: 8)
                Text(pinned.map { $0.projectName ?? $0.projectId } ?? String(localized: "Last used"))
                    .font(Theme.ui(13)).foregroundStyle(palette.tertiary).lineLimit(1)
                IconView(icon: Icons.chevron, size: 13)
                    .foregroundStyle(palette.tertiary)
                    .rotationEffect(.degrees(choosing ? -90 : 90))
            }
            .padding(.horizontal, 14)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(ActiveFill(radius: 0))
    }

    private var chosen: ResolvedDictationTarget? {
        guard let pinned else { return nil }
        return DictationPlumbing.projects().first { $0.core == pinned.core && $0.projectId == pinned.projectId }?
            .resolved(as: .pinnedDefault)
            ?? ResolvedDictationTarget(
                core: pinned.core, hostName: "", projectId: pinned.projectId, projectName: pinned.projectName ?? "",
                chiefAgentId: nil, spaceId: nil, isSpaceHome: false, source: .pinnedDefault)
    }

    private var faceIDNote: String {
        if #available(iOS 18.0, *) {
            return String(
                localized:
                    "Lock Sikemux can ask for Face ID a second time when you start from a locked phone. To be asked once, turn it off and use iOS's own lock: hold the Sikemux icon, then Require Face ID."
            )
        }
        return String(
            localized:
                "Lock Sikemux can ask for Face ID a second time when you start from a locked phone. Turn it off to be asked once."
        )
    }

    private struct Tip {
        let name: String
        let how: String
    }

    private static var tips: [Tip] {
        var action = String(localized: "In iOS Settings, Action Button, choose Shortcut, then Dictate to @Chief.")
        var lockScreen = String(localized: "Hold the Lock Screen, tap Customize, then add the Dictate widget.")
        if #available(iOS 18.0, *) {
            action = String(localized: "In iOS Settings, Action Button, choose Controls, then Dictate.")
            lockScreen = String(
                localized: "Hold the Lock Screen, tap Customize, then put Dictate in a corner or under the clock.")
        }
        return [
            Tip(name: String(localized: "Action Button"), how: action),
            Tip(name: String(localized: "Lock Screen"), how: lockScreen),
            Tip(
                name: String(localized: "Back Tap"),
                how: String(
                    localized:
                        "Add Dictate to @Chief in the Shortcuts app. Then in iOS Settings, Accessibility, Touch, Back Tap, choose it."
                )),
            Tip(name: String(localized: "Siri"), how: String(localized: "Say “Dictate to Sikemux”.")),
        ]
    }
}
