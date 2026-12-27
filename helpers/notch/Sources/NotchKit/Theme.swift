import AppKit
import CoreText
import Observation
import os
import SwiftUI

/// The app's colours and type. The island wears the person's theme through `worn`.
enum Theme {
    static let worn = Worn()

    static var ink: Color { worn.colours.ink }
    static var inkDim: Color { worn.colours.inkDim }
    static var inkFaint: Color { worn.colours.inkFaint }
    static var accent: Color { worn.colours.accent }
    static var accentSoft: Color { worn.colours.accent.opacity(0.13) }
    static var accentLine: Color { worn.colours.accent.opacity(0.32) }
    static var onAccent: Color { worn.colours.onAccent }
    static var live: Color { worn.colours.live }
    static var warn: Color { worn.colours.warn }
    static var command: Color { worn.colours.command }
    static var danger: Color { worn.colours.danger }
    static var treeSpine: Color { worn.colours.treeSpine }

    static let raised = Color.white.opacity(0.06)
    static let hover = Color.white.opacity(0.07)
    static let hairline = Color.white.opacity(0.09)
    /// The row the person chose, as a selected capsule is filled.
    static let chosen = Color.white.opacity(0.12)
    static let codeBlockGround = Color.black.opacity(0.35)
    /// Reading text a step quieter than the ink, as a card's context reads.
    static var inkSoft: Color { ink.opacity(0.78) }

    static var yolo: LinearGradient {
        LinearGradient(colors: [accent, command, danger, warn, live, accent], startPoint: .leading, endPoint: .trailing)
    }

    private struct ItalicKey: Hashable {
        let name: String
        let size: CGFloat
    }

    private struct FontState {
        var registered = false
        var regular = false
        var medium = false
        var semibold = false
        var italicFonts: [ItalicKey: Font] = [:]
    }

    private static let fontState = OSAllocatedUnfairLock(initialState: FontState())

    /// Loads Figtree from `directory`, or else from the helper app's own resources;
    /// without either the island falls back to the system face.
    static func registerFonts(in directory: String?) {
        let dir: String? = fontState.withLock { state in
            guard !state.registered,
                  let directory = directory ?? Bundle.main.resourceURL?.appendingPathComponent("Fonts").path
            else { return nil }
            state.registered = true
            return directory
        }
        guard let directory = dir else { return }

        var loaded: Set<String> = []
        let names = (try? FileManager.default.contentsOfDirectory(atPath: directory)) ?? []
        for name in names where name.hasSuffix(".ttf") {
            let url = URL(fileURLWithPath: directory).appendingPathComponent(name)
            var error: Unmanaged<CFError>?
            let ok = CTFontManagerRegisterFontsForURL(url as CFURL, .process, &error)
            let alreadyRegistered = (error?.takeRetainedValue() as Error?)
                .map { ($0 as NSError).code == CTFontManagerError.alreadyRegistered.rawValue } ?? false
            guard ok || alreadyRegistered,
                  let descriptors = CTFontManagerCreateFontDescriptorsFromURL(url as CFURL) as? [CTFontDescriptor]
            else { continue }
            for descriptor in descriptors {
                if let postScript = CTFontDescriptorCopyAttribute(descriptor, kCTFontNameAttribute) as? String {
                    loaded.insert(postScript)
                }
            }
        }
        let loadedRegular = loaded.contains("Figtree-Regular")
        let loadedMedium = loaded.contains("Figtree-Medium")
        let loadedSemibold = loaded.contains("Figtree-SemiBold")
        fontState.withLock { state in
            if loadedRegular { state.regular = true }
            if loadedMedium { state.medium = true }
            if loadedSemibold { state.semibold = true }
        }
    }

    private static func uiFontSlot(_ weight: Font.Weight) -> (name: String, loaded: Bool) {
        switch weight {
        case .semibold, .bold, .heavy, .black:
            return ("Figtree-SemiBold", fontState.withLock(\.semibold))
        case .medium:
            return ("Figtree-Medium", fontState.withLock(\.medium))
        default:
            return ("Figtree-Regular", fontState.withLock(\.regular))
        }
    }

    static func ui(_ size: CGFloat, _ weight: Font.Weight = .regular) -> Font {
        let slot = uiFontSlot(weight)
        if slot.loaded {
            return .custom(slot.name, fixedSize: size)
        }
        return .system(size: size, weight: weight)
    }

    static func uiItalic(_ size: CGFloat, _ weight: Font.Weight = .regular) -> Font {
        let slot = uiFontSlot(weight)
        guard slot.loaded else {
            return .system(size: size, weight: weight).italic()
        }
        let key = ItalicKey(name: slot.name, size: size)
        if let cached = fontState.withLock({ $0.italicFonts[key] }) {
            return cached
        }

        let font: Font
        if let base = NSFont(name: slot.name, size: size) {
            // Bundled Figtree has no italic faces; NSFont's matrix encodes size in m11/m22.
            let oblique = AffineTransform(m11: size, m12: 0, m21: size * 0.2, m22: size, tX: 0, tY: 0)
            if let slanted = NSFont(descriptor: base.fontDescriptor.withMatrix(oblique), size: 0) {
                font = Font(slanted)
            } else {
                font = .system(size: size, weight: weight).italic()
            }
        } else {
            font = .system(size: size, weight: weight).italic()
        }
        fontState.withLock { $0.italicFonts[key] = font }
        return font
    }

    static func mono(_ size: CGFloat, _ weight: Font.Weight = .regular) -> Font {
        .system(size: size, weight: weight, design: .monospaced)
    }
}

extension Color {
    /// The relative luminance of a `#rrggbb` colour, as WCAG measures contrast; none for any other.
    static func luminance(hex: String) -> Double? {
        let text = hex.hasPrefix("#") ? String(hex.dropFirst()) : hex
        guard text.count == 6, let value = UInt64(text, radix: 16) else { return nil }
        func linear(_ channel: UInt64) -> Double {
            let c = Double(channel & 0xff) / 255
            return c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * linear(value >> 16) + 0.7152 * linear(value >> 8) + 0.0722 * linear(value)
    }

    init(hex: String) {
        var text = hex.trimmingCharacters(in: .whitespaces)
        if text.hasPrefix("#") { text.removeFirst() }
        if text.count == 3 { text = text.map { "\($0)\($0)" }.joined() }
        let value = UInt64(text, radix: 16) ?? 0
        self.init(
            .sRGB,
            red: Double((value >> 16) & 0xff) / 255,
            green: Double((value >> 8) & 0xff) / 255,
            blue: Double(value & 0xff) / 255,
            opacity: 1
        )
    }
}

struct Colours: Equatable {
    var ink, inkDim, inkFaint, accent, onAccent, live, warn, command, danger: Color
    /// The lines that hang an agent's row under its lead's.
    var treeSpine = Color(hex: "#634c94")

    /// The person's palette, each colour where it reads on the island's black and Sikemux's own
    /// where it does not. The inks go together, so a light theme's greys never swap their order.
    init(palette: [String: String]) {
        let own = Colours.own
        func reads(_ name: String) -> Color? {
            guard let css = palette[name], let luminance = Color.luminance(hex: css),
                  (luminance + 0.05) / 0.05 >= 4.5
            else { return nil }
            return Color(hex: css)
        }
        let inks = reads("ink").flatMap { ink in
            palette["inkDim"].map { (ink, Color(hex: $0), Color(hex: palette["inkFaint"] ?? $0)) }
        }
        (ink, inkDim, inkFaint) = inks ?? (own.ink, own.inkDim, own.inkFaint)
        let accent = reads("accent")
        self.accent = accent ?? own.accent
        onAccent = accent.flatMap { _ in palette["onAccent"].map { Color(hex: $0) } } ?? own.onAccent
        live = reads("live") ?? own.live
        warn = reads("warn") ?? own.warn
        command = reads("cmd") ?? own.command
        danger = reads("danger") ?? own.danger
        treeSpine = palette["treeSpine"].map { Color(hex: $0) } ?? own.treeSpine
    }

    init(ink: Color, inkDim: Color, inkFaint: Color, accent: Color, onAccent: Color, live: Color, warn: Color, command: Color, danger: Color) {
        (self.ink, self.inkDim, self.inkFaint, self.accent, self.onAccent) = (ink, inkDim, inkFaint, accent, onAccent)
        (self.live, self.warn, self.command, self.danger) = (live, warn, command, danger)
    }
}

/// The colours the island draws with, which views follow as the person's theme changes.
@Observable
final class Worn {
    var colours = Colours.own

    func wear(_ palette: [String: String]) {
        let colours = Colours(palette: palette)
        if colours != self.colours { self.colours = colours }
    }
}
