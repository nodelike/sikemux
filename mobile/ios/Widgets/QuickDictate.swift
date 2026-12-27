import AppIntents
import SwiftUI
import WidgetKit

/// Opens Sikemux listening, from the Lock Screen or the Home Screen.
struct QuickDictateWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: GlanceStore.dictateWidget, provider: StillTimeline()) { _ in
            QuickDictateView()
                .containerBackground(palette.sunken, for: .widget)
                .widgetURL(GlanceStore.link("dictate?source=widget"))
        }
        .configurationDisplayName("Dictate")
        .description("Speak a draft for a project's @Chief.")
        .supportedFamilies([.accessoryCircular, .accessoryInline, .systemSmall])
    }
}

private struct QuickDictateView: View {
    @Environment(\.widgetFamily) private var family

    var body: some View {
        switch family {
        case .accessoryInline:
            Label("Dictate to @Chief", systemImage: "mic.fill")
        case .accessoryCircular:
            ZStack {
                AccessoryWidgetBackground()
                Image(systemName: "mic.fill").font(.system(size: 24, weight: .medium)).widgetAccentable()
            }
            .accessibilityElement()
            .accessibilityLabel("Dictate to @Chief")
        default:
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 6) {
                    BrandMark(size: 12)
                    Text("Dictate").font(Theme.ui(11.5)).foregroundStyle(palette.tertiary)
                }
                Spacer(minLength: 0)
                Image(systemName: "mic.fill")
                    .font(.system(size: 22, weight: .medium))
                    .foregroundStyle(palette.ground)
                    .frame(width: 52, height: 52)
                    .background(Circle().fill(palette.ink))
                    .widgetAccentable()
                Spacer(minLength: 0)
                Text("Speak to @Chief").font(Theme.ui(14, .medium)).foregroundStyle(palette.ink)
                Text("Review before you send").font(Theme.ui(11.5)).foregroundStyle(palette.tertiary)
            }
            .lineLimit(1)
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .combine)
        }
    }
}

/// The same for the Action Button, the Lock Screen's corners and Control Center.
@available(iOS 18.0, *)
struct QuickDictateControl: ControlWidget {
    var body: some ControlWidgetConfiguration {
        StaticControlConfiguration(kind: GlanceStore.dictateControl) {
            ControlWidgetButton(action: DictateToChiefIntent()) {
                Label("Dictate", systemImage: "mic.fill")
            }
        }
        .displayName("Dictate")
        .description("Speak a draft for a project's @Chief.")
    }
}

/// The microphone beside a host's agents: dictates to a project on that host.
struct DictateLink: View {
    let host: String

    var body: some View {
        if let link = GlanceStore.link("dictate?core=\(host)&source=live_activity") {
            Link(destination: link) {
                Image(systemName: "mic.fill")
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(palette.ink)
                    .frame(width: 28, height: 28)
                    .background(Circle().fill(palette.ink.opacity(0.12)))
                    .padding(8)
                    .contentShape(Rectangle())
                    .padding(-8)
            }
            .accessibilityLabel("Dictate to @Chief")
        }
    }
}

private struct StillTimeline: TimelineProvider {
    struct Entry: TimelineEntry { let date: Date }

    func placeholder(in context: Context) -> Entry { Entry(date: .now) }
    func getSnapshot(in context: Context, completion: @escaping (Entry) -> Void) { completion(Entry(date: .now)) }
    func getTimeline(in context: Context, completion: @escaping (Timeline<Entry>) -> Void) {
        completion(Timeline(entries: [Entry(date: .now)], policy: .never))
    }
}
